//! What plugins add to the open profile's own screens: their shelves on Home and their groups in Search.
//!
//! A plugin answers with items, of which only the kind and the id count: each is looked up in what nori
//! already holds for the profile (its offline index, the playlists kept), and one that is not there is
//! dropped. So no plugin has a cover fetched from an address of its choosing or a provider's track nobody
//! asked for (`ext-`, whose stream is a download on the server) put on screen, and what shows has the
//! library's own names, stars and ratings. Nothing is asked of a server for it.
//!
//! Home's shelves are kept as those ids, so a start shows them at once, as the library is now.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;

use futures_util::future::{select, BoxFuture, Either};
use futures_util::FutureExt;
pub use nori_model::companions::{Companions, Kind, Named, SearchEntry, ShelfEntry};
use nori_time::Duration;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::cache_policy::{Page, Read, BROWSE};
use crate::client::Client;
use crate::db::{self, items, ItemKind};
use crate::search::SearchGroup;
use crate::{Album, Artist, Core, FeedShelf, Playlist, SearchResult, Song};

/// One plugin's group for a search, still to be asked for: None when its call failed or took too long.
pub(crate) type GroupAsk = BoxFuture<'static, Option<SearchGroup>>;

/// The most items a shelf or a group shows.
const SHOWN: usize = 50;
/// The most items of one answer that are looked up: a plugin that knows more than the library gives some
/// that are not in it.
const LOOKED_UP: usize = 200;
/// How long Home waits for the plugins' shelves, all of them together. What was kept stays then.
const SHELVES_WAIT: Duration = Duration::from_secs(15);
/// How long a search waits for the plugins' groups.
const GROUPS_WAIT: Duration = Duration::from_secs(10);
/// The shelves as last answered, a JSON list of [`KeptShelf`].
pub(crate) const KEPT: &str = "plugin_shelves";

/// The shelves answered this session, by plugin and shelf: when, and at which [`Companions::home_rev`].
pub(crate) type ShelvesAnswered = HashMap<(String, String), (i64, u64)>;

/// An item as it is asked for: all that is taken of what a plugin gives.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct Item {
    kind: Kind,
    id: String,
    /// The member it was found in; None for the profile's own, and for one not looked up yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct KeptShelf {
    plugin: String,
    shelf: String,
    items: Vec<Item>,
}

/// An item as the library has it.
#[derive(Clone)]
enum Held {
    Song(Box<Song>),
    Album(Album),
    Artist(Artist),
    Playlist(Playlist),
}

/// The items `answer` names, each once, in its order.
fn named(answer: Vec<(Kind, String)>) -> Vec<Item> {
    let mut seen = HashSet::new();
    answer
        .into_iter()
        .map(|(kind, id)| Item { kind, id, source: None })
        .filter(|i| !crate::is_provider_id(&i.id) && seen.insert(i.clone()))
        .take(LOOKED_UP)
        .collect()
}

/// The index's rows of `kind` among `ids`, in no order.
fn rows<T>(c: &Connection, kind: ItemKind, columns: &str, ids: &[&str], read: fn(&rusqlite::Row, usize) -> rusqlite::Result<T>) -> rusqlite::Result<Vec<T>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = serde_json::Value::from(ids).to_string();
    let sql = format!("SELECT {columns} FROM json_each(?1) p CROSS JOIN items i ON i.server=sid() AND i.kind=?2 AND i.id=p.value WHERE coalesce(i.is_external, 0)=0");
    let mut st = c.prepare_cached(&sql)?;
    let found = st.query_map(params![ids, kind], |r| read(r, 0))?;
    db::decoded(found, "a plugin's items")
}

/// `call`'s answer, unless `over` comes first: the call is given up then.
async fn before<T>(over: impl Future<Output = ()> + Unpin, call: impl Future<Output = Option<T>>) -> Option<T> {
    match select(std::pin::pin!(call), over).await {
        Either::Left((answer, _)) => answer,
        Either::Right(_) => None,
    }
}

fn kept_shelves(c: &Connection) -> Vec<KeptShelf> {
    let kept = db::kv_get(c, KEPT).ok().flatten();
    // Unreadable, they are asked for again.
    kept.and_then(|v| serde_json::from_str(&v).inspect_err(|e| crate::alog::info(&format!("the plugins' shelves kept could not be read: {e}"))).ok()).unwrap_or_default()
}

impl Core {
    /// Those of `asked` this source holds. A group's own core holds nori's playlists alone, and a
    /// source that keeps no index only rows its pages showed, which are not its library.
    fn holding(&self, asked: &[&Item]) -> crate::Result<SearchResult> {
        let ids = |kind| asked.iter().filter(|i| i.kind == kind).map(|i| i.id.as_str()).collect::<Vec<_>>();
        let mut held = SearchResult::default();
        if self.rules().indexed && !self.is_group() {
            self.read_index(|c| {
                held.songs = rows(c, ItemKind::Song, items::SONG, &ids(Kind::Song), items::song)?;
                held.albums = rows(c, ItemKind::Album, items::ALBUM, &ids(Kind::Album), items::album)?;
                held.artists = rows(c, ItemKind::Artist, items::ARTIST, &ids(Kind::Artist), items::artist)?;
                Ok(())
            })?;
        }
        let playlists = ids(Kind::Playlist);
        if !playlists.is_empty() {
            held.playlists = self.cached_playlists_own().into_iter().filter(|p| playlists.contains(&p.id.as_str())).collect();
        }
        held.songs.iter_mut().for_each(|s| s.user_rating = self.rating(&s.id, s.user_rating));
        Ok(held)
    }

    /// Keeps `items` as the shelf `entry` names, or no shelf for none. The shelves of plugins no longer
    /// `installed` go.
    fn keep_shelf(&self, entry: &ShelfEntry, items: Vec<Item>, installed: &[String]) {
        let c = self.db.lock();
        let mut kept = kept_shelves(&c);
        let at = kept.iter().position(|k| k.plugin == entry.plugin && k.shelf == entry.id);
        match at {
            None if items.is_empty() => return,
            None => kept.push(KeptShelf { plugin: entry.plugin.clone(), shelf: entry.id.clone(), items }),
            Some(at) if items.is_empty() => _ = kept.remove(at),
            Some(at) if kept[at].items == items => return,
            Some(at) => kept[at].items = items,
        }
        kept.retain(|k| installed.contains(&k.plugin));
        let stored = serde_json::to_string(&kept).map_err(|e| e.to_string()).and_then(|v| db::kv_put(&c, KEPT, &v).map_err(|e| e.to_string()));
        if let Err(e) = stored {
            crate::alog::info(&format!("a plugin's shelf could not be kept: {e}"));
        }
    }

    /// The app's language, as a tag: the settings', else the system's.
    fn language(&self) -> String {
        let system = self.kinds.read().system_locale();
        self.session.settings.in_effect(|p| p.language).resolve(&system).to_string()
    }
}

impl Client {
    /// The plugins, where they add to this profile's screens: not for a jam's guest, whose library is
    /// its host's, nor in offline mode.
    fn companions(&self) -> Option<Arc<dyn Companions>> {
        if self.core.rules().asks || self.core.lan_jam.read().is_some() || self.offline_mode() {
            return None;
        }
        self.core.kinds.read().companions()
    }

    /// Moves each time what plugins put on Home does ([`Companions::home_rev`]): a client builds Home again then.
    pub fn home_rev(&self) -> u64 {
        self.core.kinds.read().companions().map_or(0, |p| p.home_rev())
    }

    /// Whether a plugin that may call the Subsonic API (`subsonic`) or not has something to work with:
    /// a Subsonic account, the profile's own or a member's.
    fn plugin_at_home(&self, subsonic: bool) -> bool {
        !subsonic || self.core.provider().subsonic_api() || self.core.others().iter().any(|(_, c)| c.core.provider().subsonic_api())
    }

    /// The shelves plugins put on this profile's Home, from their manifests; None where there are none.
    fn shelf_entries(&self) -> Option<(Arc<dyn Companions>, Vec<ShelfEntry>)> {
        let plugins = self.companions()?;
        let mut entries = plugins.shelf_entries(&self.core.language());
        entries.retain(|e| self.plugin_at_home(e.subsonic));
        (!entries.is_empty()).then_some((plugins, entries))
    }

    /// Those of `asked` that are the profile's, in their order, as they are now, and what each is found
    /// by. A group's members are searched in their order; an item says the one it was found in.
    fn held_items(&self, asked: Vec<Item>) -> (Vec<Item>, SearchResult) {
        let others = self.core.others();
        let lanes = std::iter::once((None, self)).chain(others.iter().map(|(id, c)| (Some(id.as_str()), &**c)));
        let mut found: Vec<Option<Held>> = vec![None; asked.len()];
        for (source, c) in lanes {
            let here = |i: &Item| i.source.is_none() || i.source.as_deref() == source;
            let left: Vec<&Item> = asked.iter().zip(&found).filter(|(i, f)| f.is_none() && here(i)).map(|(i, _)| i).collect();
            if left.is_empty() {
                continue;
            }
            let held = c.core.holding(&left).unwrap_or_else(|e| {
                crate::alog::info(&format!("a plugin's items could not be looked up: {e}"));
                SearchResult::default()
            });
            // With this session's stars, as any page.
            let read = Read::Search { query: String::new(), songs: 0, albums: 0, artists: 0 };
            let Page::Found { v } = crate::sources::stamped_in(c.overlaid(&read, Page::Found { v: held }), source) else { continue };
            let songs = v.songs.into_iter().map(|s| ((Kind::Song, s.id.clone()), Held::Song(Box::new(s))));
            let albums = v.albums.into_iter().map(|a| ((Kind::Album, a.id.clone()), Held::Album(a)));
            let artists = v.artists.into_iter().map(|a| ((Kind::Artist, a.id.clone()), Held::Artist(a)));
            let playlists = v.playlists.into_iter().map(|p| ((Kind::Playlist, p.id.clone()), Held::Playlist(p)));
            let mut held: HashMap<_, _> = songs.chain(albums).chain(artists).chain(playlists).collect();
            for (i, f) in asked.iter().zip(&mut found).filter(|(i, f)| f.is_none() && here(i)) {
                *f = held.remove(&(i.kind, i.id.clone()));
            }
        }
        let (mut shown, mut result) = (Vec::new(), SearchResult::default());
        for (item, f) in asked.into_iter().zip(found).filter_map(|(i, f)| Some((i, f?))).take(SHOWN) {
            let source = match &f {
                Held::Song(s) => s.source.clone(),
                Held::Album(a) => a.source.clone(),
                Held::Artist(a) => a.source.clone(),
                Held::Playlist(p) => p.source.clone(),
            };
            shown.push(Item { source, ..item });
            match f {
                Held::Song(s) => result.songs.push(*s),
                Held::Album(a) => result.albums.push(a),
                Held::Artist(a) => result.artists.push(a),
                Held::Playlist(p) => result.playlists.push(p),
            }
        }
        (shown, result)
    }

    /// The plugins' shelves on Home as last answered, in the plugins' order, of those that put one there
    /// now: nothing is asked.
    pub fn plugin_shelves_kept(&self) -> Vec<FeedShelf> {
        let Some((_, entries)) = self.shelf_entries() else { return Vec::new() };
        let mut kept = kept_shelves(&self.core.db.lock());
        let shelf = |e: ShelfEntry| {
            let at = kept.iter().position(|k| k.plugin == e.plugin && k.shelf == e.id)?;
            let (shown, r) = self.held_items(kept.swap_remove(at).items);
            (!shown.is_empty()).then_some(FeedShelf { title: e.title, songs: r.songs, albums: r.albums, playlists: r.playlists, artists: r.artists, plugin: Some(e.plugin) })
        };
        entries.into_iter().filter_map(shelf).collect()
    }

    /// The plugins' shelves asked anew, one future each, together with whatever else Home reads. As one is
    /// over, [`Client::home_feed_kept`] has what it answered: show it wherever it is not what shows. A shelf
    /// whose call fails, or is not over in time, stays as kept. None is asked again within the window Home's
    /// other shelves have, unless a refresh dropped it ([`Client::drop_cached`]) or what plugins put on Home
    /// changed; nor any without a network, where a plugin may take its failed requests for nothing to show.
    /// Dropped, a future gives its call up.
    pub fn plugin_shelf_asks(self: &Arc<Self>) -> Vec<BoxFuture<'static, ()>> {
        self.shelf_asks(SHELVES_WAIT)
    }

    fn shelf_asks(self: &Arc<Self>, wait: Duration) -> Vec<BoxFuture<'static, ()>> {
        if self.offline() {
            return Vec::new();
        }
        let Some((plugins, mut entries)) = self.shelf_entries() else { return Vec::new() };
        let (rev, now) = (plugins.home_rev(), db::now_ms());
        {
            let answered = self.core.shelves_answered.lock();
            entries.retain(|e| !answered.get(&(e.plugin.clone(), e.id.clone())).is_some_and(|(at, of)| *of == rev && (0..BROWSE).contains(&(now - at))));
        }
        // One timer for them all, started when the first waits.
        let over = crate::sources::after(wait).boxed().shared();
        let ask = |entry: ShelfEntry| {
            let (client, plugins, over) = (self.clone(), plugins.clone(), over.clone());
            async move {
                let Some(answer) = before(over, plugins.shelf(&entry.plugin, &entry.id)).await else { return };
                if client.companions().is_none() {
                    return;
                }
                let empty = answer.is_empty();
                let (items, _) = client.held_items(named(answer));
                // Items none of which is here may only be ahead of the index, which a first sync still fills:
                // they are asked for again the next time.
                let answered = empty || !items.is_empty();
                client.core.keep_shelf(&entry, items, &plugins.installed());
                // Kept first: a read that finds it answered has it.
                if answered {
                    client.core.shelves_answered.lock().insert((entry.plugin, entry.id), (db::now_ms(), rev));
                }
            }
            .boxed()
        };
        entries.into_iter().map(ask).collect()
    }

    /// The plugins with a group in this profile's Search.
    pub(crate) fn search_plugins(&self) -> Vec<String> {
        self.search_entries().map(|(_, entries)| entries.into_iter().map(|e| e.plugin).collect()).unwrap_or_default()
    }

    fn search_entries(&self) -> Option<(Arc<dyn Companions>, Vec<SearchEntry>)> {
        let plugins = self.companions()?;
        let mut entries = plugins.search_entries(&self.core.language());
        entries.retain(|e| self.plugin_at_home(e.subsonic));
        Some((plugins, entries))
    }

    /// The groups plugins have for `query`; none is asked before it is waited for, and dropped it is given up.
    pub(crate) fn plugin_groups(self: &Arc<Self>, query: &str) -> Vec<GroupAsk> {
        self.group_asks(query, GROUPS_WAIT)
    }

    fn group_asks(self: &Arc<Self>, query: &str, wait: Duration) -> Vec<GroupAsk> {
        let Some((plugins, entries)) = self.search_entries() else { return Vec::new() };
        let over = crate::sources::after(wait).boxed().shared();
        let ask = |entry: SearchEntry| {
            let (client, plugins, over, query) = (self.clone(), plugins.clone(), over.clone(), query.to_string());
            async move {
                let answer = before(over, plugins.search(&entry.plugin, &query)).await?;
                client.companions()?;
                Some(SearchGroup { plugin: entry.plugin, title: entry.name, result: client.held_items(named(answer)).1 })
            }
            .boxed()
        };
        entries.into_iter().map(ask).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{channel, Receiver};

    use nori_plugins::testing::{fixture, Quiet, FIXTURE};
    use nori_plugins::Plugins;

    use super::*;
    use crate::client::tests::{client, Fake};
    use crate::client::NetProfile;
    use crate::home::HomePlace;
    use crate::providers::Kinds;
    use crate::search::{SearchSession, SearchShown, SearchView};
    use crate::settings::{HomeRow, SavedServer, ServerKind};
    use crate::sources::tests::saved_group;
    use nori_tasks::block_on;

    /// The test plugin with its shelves and its search, and a Polish title for the first.
    fn companion(dir: &std::path::Path) -> Arc<Plugins> {
        let package = fixture("companion");
        std::fs::write(package.join("strings/pl.toml"), "fresh = \"Nowe\"\nname = \"Próba\"\n").unwrap();
        let plugins = nori_plugins::open(dir.join("plugins"), crate::settings_store::Settings::new(), Arc::new(Quiet));
        plugins.install(&package).unwrap();
        plugins
    }

    /// `c`'s profile is the one open, with `plugins`.
    fn open(c: &Arc<Client>, plugins: &Arc<Plugins>) {
        let kinds = Kinds::with_plugins(plugins.clone());
        kinds.set_system_locale("en-US".into());
        c.core.use_kinds(kinds.clone());
        kinds.open_client(c.clone());
    }

    fn song(id: &str, title: &str) -> Song {
        Song { id: id.into(), title: title.into(), artist: "Fay".into(), cover_art: Some(format!("cover-{id}")), duration: 61, ..Default::default() }
    }

    fn index(c: &Client, songs: &[Song]) {
        let album = Album { id: "al".into(), name: "Library album".into(), ..Default::default() };
        let artist = Artist { id: "ar".into(), name: "Library artist".into(), ..Default::default() };
        db::index(&mut c.core.db.lock(), &[artist], &[album], songs).unwrap();
    }

    fn keep_playlists(c: &Client, wire: &Fake, playlists: &str) {
        wire.route("getPlaylists", &format!(r#"{{"subsonic-response":{{"status":"ok","playlists":{{"playlist":[{playlists}]}}}}}}"#));
        block_on(c.read_each(Read::PlaylistList, |_| {})).unwrap();
    }

    /// The profile of a Subsonic account with what the test plugin's shelves and searches name, and the plugin.
    fn library(name: &str) -> (nori_testdir::TempDir, Arc<Client>, Arc<Fake>, Arc<Plugins>) {
        let dir = nori_testdir::TempDir::new(name);
        let plugins = companion(dir.path());
        let (c, wire) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        index(&c, &[song("test-two", "Two"), song("test-one", "One")]);
        open(&c, &plugins);
        (dir, c, wire, plugins)
    }

    fn found(ids: &[&str]) -> Vec<(Kind, String)> {
        ids.iter().map(|id| (Kind::Song, id.to_string())).collect()
    }

    fn ids(songs: &[Song]) -> Vec<&str> {
        songs.iter().map(|s| s.id.as_str()).collect()
    }

    fn titles(shelves: &[FeedShelf]) -> Vec<&str> {
        shelves.iter().map(|s| s.title.as_str()).collect()
    }

    /// Asks every shelf that is due: how many were, and whether Home has others by then.
    fn ask(c: &Arc<Client>) -> (usize, bool) {
        let before = c.plugin_shelves_kept();
        let asks = c.plugin_shelf_asks();
        let asked = asks.len();
        block_on(futures_util::future::join_all(asks));
        (asked, c.plugin_shelves_kept() != before)
    }

    /// Of what a plugin gives only the kind and id count: what the library lacks and a provider's items are
    /// left out, and what shows is the library's own record.
    #[test]
    fn only_what_the_library_holds_shows_as_the_library_has_it() {
        let (c, wire) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        // A provider's track an older version let in is no more the library's than one it never saw.
        index(&c, &[Song { user_rating: 4, ..song("a", "A") }, song("b", "B"), song("ext-p-1", "Provider")]);
        c.core.stars.lock().insert(crate::Starrable::Song, "b".into(), true);
        let mut given = found(&["b", "unknown", "ext-p-1", "https://evil.example/x.jpg", "a", "b"]);
        // An id of another kind is another item.
        given.push((Kind::Album, "a".into()));
        let (items, shown) = c.held_items(named(given));
        assert_eq!(ids(&shown.songs), ["b", "a"], "in the plugin's order, each once");
        assert_eq!(items.len(), 2);
        assert!(shown.albums.is_empty());
        let a = &shown.songs[1];
        assert_eq!((a.title.as_str(), a.cover_art.as_deref(), a.user_rating), ("A", Some("cover-a"), 4));
        assert_eq!((shown.songs[0].starred, a.starred), (true, false), "with this session's stars");
        assert!(wire.asked().is_empty(), "nothing is asked of the server");

        let many: Vec<String> = (0..300).map(|i| format!("m{i}")).collect();
        index(&c, &many.iter().map(|id| song(id, id)).collect::<Vec<_>>());
        let (_, shown) = c.held_items(named(found(&many.iter().map(String::as_str).collect::<Vec<_>>())));
        assert_eq!((shown.songs.len(), shown.songs[49].id.as_str()), (SHOWN, "m49"));
    }

    /// In a group an item is its first member's that has it, and says so, or it would not play.
    #[test]
    fn a_groups_items_say_the_member_they_play_from() {
        let (_dir, g, a, b) = saved_group();
        let member = |id: &str| g.core.source(id).unwrap();
        index(&member("a"), &[song("both", "A's"), song("in-a", "A")]);
        index(&member("b"), &[song("both", "B's"), song("in-b", "B")]);
        keep_playlists(&member("a"), &a, r#"{"id":"pl-a","name":"P"}"#);
        keep_playlists(&member("b"), &b, r#"{"id":"pl-b","name":"P"}"#);
        g.core.mixed_playlist_create("Mixed".into(), Vec::new()).unwrap();
        let mixed = g.core.mixed_playlists().unwrap()[0].id.clone();
        let mut given = found(&["in-b", "both", "in-a", "nowhere"]);
        given.extend(["pl-b", mixed.as_str()].map(|id| (Kind::Playlist, id.to_string())));
        let (items, shown) = g.held_items(named(given));
        let from: Vec<_> = shown.songs.iter().map(|s| (s.id.as_str(), s.source.as_deref())).collect();
        assert_eq!(from, [("in-b", Some("b")), ("both", Some("a")), ("in-a", Some("a"))]);
        assert_eq!(shown.songs[1].title, "A's");
        assert_eq!(crate::ItemKey::from_text(shown.songs[0].cover_art.as_deref().unwrap()).source.as_deref(), Some("b"), "its cover too");
        assert!(shown.songs.iter().all(|s| g.in_source(&s.source).is_ok()));
        assert_eq!(shown.playlists.iter().map(|p| (p.source.as_deref(), p.mixed)).collect::<Vec<_>>(), [(Some("b"), false), (None, true)]);

        // Kept, each stays its member's; a member that keeps no index has only rows its pages showed.
        let (again, _) = g.held_items(items.clone());
        assert_eq!(again, items);
        let rules = member("a").core.rules();
        member("a").core.set_rules(crate::browse::ProfileRules { indexed: false, ..rules });
        let (_, shown) = g.held_items(named(found(&["both", "in-a"])));
        assert_eq!(shown.songs.iter().map(|s| (s.id.as_str(), s.source.as_deref())).collect::<Vec<_>>(), [("both", Some("b"))]);
    }

    /// A library's Home keeps its rows and gains the plugin's shelves, which the next start shows at once, as
    /// the library is by then.
    #[test]
    fn home_shows_the_shelves_kept_as_the_library_is_now() {
        let dir = nori_testdir::TempDir::new("companions-restart");
        let plugins = companion(dir.path());
        let path = dir.join("nori.db").display().to_string();
        let start = || {
            let core = Core::new(path.clone(), "s".into(), Default::default()).unwrap();
            core.configure(crate::ServerConfig { url: "http://s".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
            let wire = Arc::new(Fake::default());
            let c = Client::new(core, wire.clone(), Default::default());
            c.set_profile(NetProfile { url: "http://s".into(), ..Default::default() });
            open(&c, &plugins);
            (c, wire)
        };
        let home = |c: &Client| c.home_kept(vec![HomeRow::Newest, HomeRow::TopSongs], false).unwrap();
        let (c, wire) = start();
        index(&c, &[song("test-one", "One"), song("test-two", "Two")]);
        keep_playlists(&c, &wire, r#"{"id":"pl","name":"Library playlist"}"#);
        assert_eq!(home(&c).feed, None, "nothing kept, and none asked");
        assert_eq!(ask(&c), (3, true));
        assert_eq!(titles(&c.home_feed_kept().unwrap().unwrap()), ["Fresh picks"], "the empty and the broken one have none");
        let shelf = home(&c).feed.unwrap().remove(0);
        assert_eq!(ids(&shelf.songs), ["test-one", "test-two"]);
        assert_eq!((shelf.albums[0].name.as_str(), shelf.artists[0].name.as_str(), shelf.playlists[0].name.as_str()), ("Library album", "Library artist", "Library playlist"));
        assert_eq!(shelf.plugin.as_deref(), Some(FIXTURE));
        drop(c);

        let (c, wire) = start();
        index(&c, &[song("test-one", "Renamed")]);
        c.core.db.lock().execute("DELETE FROM items WHERE id='test-two'", []).unwrap();
        c.core.kinds.read().set_system_locale("pl_PL.UTF-8".into());
        let kept = home(&c);
        assert!(c.library_home() && kept.shelves.len() == 2, "its own rows, all of them");
        assert_eq!(kept.places, [HomePlace::Row { at: 0 }, HomePlace::Feed { at: 0 }, HomePlace::Row { at: 1 }]);
        let feed = kept.feed.unwrap();
        assert_eq!(titles(&feed), ["Nowe"], "titled in the app's language");
        assert_eq!(feed[0].songs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Renamed"]);
        assert!(wire.asked().is_empty());
    }

    /// A call that fails keeps the shelf, an empty answer takes it away, and one that answered is not asked
    /// again until Home's own window passed or it is refreshed.
    #[test]
    fn a_failed_shelf_stays_and_an_empty_one_goes() {
        let (_dir, c, wire, plugins) = library("companions-failed");
        let installed = [FIXTURE.to_string()];
        for entry in plugins.shelf_entries("en") {
            let (items, _) = c.held_items(named(found(&["test-two"])));
            c.core.keep_shelf(&entry, items, &installed);
        }
        assert_eq!(titles(&c.plugin_shelves_kept()), ["Fresh picks", "empty", "broken"]);
        assert_eq!(ask(&c), (3, true));
        assert_eq!(titles(&c.plugin_shelves_kept()), ["Fresh picks", "broken"]);
        assert_eq!(ids(&c.plugin_shelves_kept()[0].songs), ["test-one", "test-two"]);

        assert_eq!(ask(&c), (1, false), "the one that failed alone");
        c.drop_cached(crate::browse::home_refresh_drops()).unwrap();
        assert_eq!(ask(&c), (3, false));
        assert!(plugins.set(FIXTURE.into(), "gain".into(), nori_plugins::Value::Level(1.0)), "a row of its own set");
        assert_eq!(ask(&c), (3, false));

        // Without a network none is asked, and what is kept shows.
        c.drop_cached(crate::browse::home_refresh_drops()).unwrap();
        *wire.offline.lock() = true;
        assert_eq!((ask(&c), c.plugin_shelves_kept().len()), ((0, false), 2));
        *wire.offline.lock() = false;
        assert_eq!(ask(&c), (3, false));
        // Another account's library has the same ids for other things, and shelves of its own.
        c.core.serves("another account").unwrap();
        index(&c, &[song("test-one", "Another")]);
        assert!(c.plugin_shelves_kept().is_empty());
        assert_eq!(ask(&c), (3, true), "asked at once");
    }

    /// A shelf asked for before the first sync filled the index shows as soon as Home is read after it.
    #[test]
    fn a_shelf_ahead_of_the_index_is_asked_for_again() {
        let dir = nori_testdir::TempDir::new("companions-first-sync");
        let plugins = companion(dir.path());
        let (c, _) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        open(&c, &plugins);
        assert_eq!(ask(&c), (3, false));
        index(&c, &[song("test-one", "One")]);
        assert_eq!(ask(&c), (2, true), "not the empty one, which had an answer");
        assert_eq!(titles(&c.plugin_shelves_kept()), ["Fresh picks"]);
    }

    /// A shelf asked for while the first sync runs has only what is indexed by then, and the rest once it is over.
    #[test]
    fn a_shelf_asked_during_a_sync_is_whole_after_it() {
        let dir = nori_testdir::TempDir::new("companions-mid-sync");
        let plugins = companion(dir.path());
        let (c, wire) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        open(&c, &plugins);
        index(&c, &[song("test-one", "One")]);
        assert_eq!(ask(&c), (3, true));
        assert_eq!(ids(&c.plugin_shelves_kept()[0].songs), ["test-one"]);
        wire.route("search3", r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"test-one","title":"One"},{"id":"test-two","title":"Two"}]}}}"#);
        block_on(c.sync_library()).unwrap();
        ask(&c);
        assert_eq!(ids(&c.plugin_shelves_kept()[0].songs), ["test-one", "test-two"]);
    }

    #[test]
    fn a_plugin_turned_off_leaves_home_at_once() {
        let (_dir, c, _, plugins) = library("companions-off");
        ask(&c);
        assert_eq!(titles(&c.plugin_shelves_kept()), ["Fresh picks"]);
        plugins.turn(FIXTURE.into(), false);
        assert!(c.plugin_shelves_kept().is_empty() && c.home_feed_kept().unwrap().is_none());
        assert!(c.plugin_shelf_asks().is_empty() && c.plugin_groups("a").is_empty());
        plugins.turn(FIXTURE.into(), true);
        assert_eq!(titles(&c.plugin_shelves_kept()), ["Fresh picks"], "and is back as it was");
        plugins.uninstall(FIXTURE.into());
        assert!(c.plugin_shelves_kept().is_empty());
    }

    /// Offline mode, a jam's guest, and a profile without the Subsonic server the plugin works with: no plugin
    /// is asked, and nothing of it shows.
    #[test]
    fn plugins_add_nothing_where_they_have_no_part() {
        let (_dir, c, _, plugins) = library("companions-no-part");
        ask(&c);
        let none = |c: &Arc<Client>| c.plugin_shelves_kept().is_empty() && c.plugin_shelf_asks().is_empty() && c.plugin_groups("a").is_empty();
        assert!(!none(&c));
        c.core.session.settings.open("").unwrap();
        let offline = |on| c.core.session.settings.put(crate::settings::StoredPrefs { offline_mode: on, ..Default::default() });
        offline(true);
        assert!(none(&c), "offline mode");
        offline(false);
        assert!(!none(&c));
        c.core.set_rules(crate::browse::profile_rules(true));
        assert!(none(&c), "a jam's guest");

        // A group has the plugin once a member has a Subsonic server.
        let (g, _) = client(NetProfile::default());
        g.core.configure_profile(SavedServer { id: "g".into(), kind: ServerKind::Group, ..Default::default() }).unwrap();
        open(&g, &plugins);
        g.core.source_added("yt".into(), crate::providers::fake::source(String::new(), "yt")).unwrap();
        assert!(g.plugin_shelf_asks().is_empty() && g.plugin_groups("a").is_empty(), "no Subsonic server");
        let (nd, _) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        g.core.source_added("nd".into(), nd).unwrap();
        assert_eq!((g.plugin_shelf_asks().len(), g.plugin_groups("a").len()), (3, 1));
    }

    /// What the test plugin's search for "web" asks the web for. It asks for other pages as it starts.
    const SEARCHES: &str = "allowed.example/search";

    /// The plugin's calls wait for the web until [`Fake::release`]: its search for "web" is under way, and
    /// what it is asked after waits behind that.
    fn busy(c: &Arc<Client>, wire: &Fake) -> std::thread::JoinHandle<Option<SearchGroup>> {
        *wire.held_route.lock() = Some(SEARCHES.into());
        wire.route("allowed.example", "{}");
        let group = c.plugin_groups("web").remove(0);
        let asked = std::thread::spawn(move || block_on(group));
        while !wire.asked().iter().any(|u| u.contains(SEARCHES)) {
            std::thread::yield_now();
        }
        asked
    }

    /// The sources' news never waits for a plugin, whose shelf comes when it does.
    #[test]
    fn a_slow_plugin_holds_back_no_sources_feed() {
        let dir = nori_testdir::TempDir::new("companions-slow-shelf");
        let plugins = companion(dir.path());
        let (g, wire) = client(NetProfile::default());
        g.core.configure_profile(SavedServer { id: "g".into(), kind: ServerKind::Group, ..Default::default() }).unwrap();
        let (nd, _) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        index(&nd, &[song("test-one", "One")]);
        g.core.source_added("yt".into(), crate::providers::fake::source(String::new(), "yt")).unwrap();
        g.core.source_added("nd".into(), nd).unwrap();
        open(&g, &plugins);
        let search = busy(&g, &wire);
        assert_eq!(titles(&block_on(g.clone().home_feed_refreshed()).unwrap().unwrap()), ["feed 1"]);
        block_on(futures_util::future::join_all(g.shelf_asks(Duration::from_millis(20))));
        assert!(g.plugin_shelves_kept().is_empty(), "over in time");

        struct Shown(parking_lot::Mutex<std::sync::mpsc::Sender<Vec<FeedShelf>>>);
        impl crate::sources::FeedShown for Shown {
            fn show(&self, feed: Vec<FeedShelf>) {
                let _ = self.0.lock().send(feed);
            }
        }
        g.drop_cached(crate::browse::home_refresh_drops()).unwrap();
        // Home open twice: whichever of them keeps the plugin's shelf, both show it.
        let homes = [(); 2].map(|()| {
            let (tx, shown) = channel();
            let g = g.clone();
            (std::thread::spawn(move || block_on(g.home_feed_showing(Arc::new(Shown(parking_lot::Mutex::new(tx)))))), shown)
        });
        let next = |shown: &Receiver<Vec<FeedShelf>>| shown.recv_timeout(nori_testdir::STUCK).unwrap().into_iter().map(|s| s.title).collect::<Vec<_>>();
        for (_, shown) in &homes {
            // The one opened after the other's answer was kept starts with it.
            let mut news = next(shown);
            if news == ["feed 1"] {
                news = next(shown);
            }
            assert_eq!(news, ["feed 1", "feed 2"], "before the plugin");
        }
        wire.release();
        for (asked, shown) in homes {
            assert_eq!(next(&shown), ["feed 1", "feed 2", "Fresh picks"]);
            asked.join().unwrap().unwrap();
        }
        search.join().unwrap();
        let (tx, shown) = channel();
        block_on(g.clone().home_feed_showing(Arc::new(Shown(parking_lot::Mutex::new(tx))))).unwrap();
        assert_eq!(next(&shown), ["feed 1", "feed 2", "Fresh picks"], "what was kept meanwhile comes first");
        assert_eq!(g.home_feed_kept().unwrap().unwrap()[2].songs[0].source.as_deref(), Some("nd"));
    }

    const ANSWER: &str = r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"s","title":"web","isDir":false}]}}}"#;

    /// `s` asked for `query` on a thread of its own as a client does, a failure worded "down": the views as they
    /// come, the one returned last.
    fn asks(s: &Arc<SearchSession>, c: &Arc<Client>, query: &str) -> Receiver<Option<SearchView>> {
        let (tx, seen) = channel();
        let (s, c, query) = (s.clone(), c.clone(), query.to_string());
        std::thread::spawn(move || {
            let end = block_on(s.answer(c, query, |_| "down".into(), |v| tx.send(Some(v)).unwrap()));
            let _ = tx.send(end);
        });
        seen
    }

    fn next(seen: &Receiver<Option<SearchView>>) -> SearchView {
        seen.recv_timeout(nori_testdir::STUCK).unwrap().unwrap()
    }

    fn group_songs(v: &SearchView) -> Vec<Vec<&str>> {
        v.groups.iter().map(|g| ids(&g.result.songs)).collect()
    }

    /// The library with what the plugin's search for each of `queries` names.
    fn searched(name: &str, queries: &[&str]) -> (nori_testdir::TempDir, Arc<Client>, Arc<Fake>, Arc<Plugins>) {
        let (dir, c, wire, plugins) = library(name);
        let songs: Vec<Song> = queries.iter().flat_map(|q| ["a", "b"].map(|n| song(&format!("test-{q} {n}"), n))).collect();
        index(&c, &songs);
        wire.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{}}}"#);
        wire.route("allowed.example", "{}");
        (dir, c, wire, plugins)
    }

    /// The server's answer shows while a plugin is still at work, and the plugin's group joins it. Asked again,
    /// the group is as the plugin finds it now, or gone.
    #[test]
    fn the_servers_answer_shows_before_a_slow_plugins_group() {
        let (_dir, c, wire, plugins) = searched("companions-search-slow", &["web"]);
        wire.route("search3", ANSWER);
        *wire.held_route.lock() = Some(SEARCHES.into());
        let s = SearchSession::new();
        s.typed("web".into());
        let seen = asks(&s, &c, "web");
        let v = loop {
            // A first part of the answer may come before it.
            let v = next(&seen);
            if matches!(v.answer, SearchShown::Found { .. }) {
                break v;
            }
        };
        assert_eq!((ids(&v.answer.result().unwrap().songs), v.groups.len()), (vec!["s"], 0));
        wire.release();
        let v = next(&seen);
        assert_eq!(group_songs(&v), [["test-web b", "test-web a"]], "in the plugin's order");
        assert_eq!((v.groups[0].plugin.as_str(), v.groups[0].title.as_str()), (FIXTURE, "Test"));
        assert!(matches!(v.answer, SearchShown::Found { .. }));
        assert!(seen.recv().is_err(), "each shown once");

        c.core.db.lock().execute("DELETE FROM items WHERE id='test-web b'", []).unwrap();
        let again = || block_on(s.ask(c.clone(), "web".into())).unwrap().unwrap();
        assert_eq!(group_songs(&again()), [["test-web a"]]);
        c.core.db.lock().execute("DELETE FROM items WHERE id='test-web a'", []).unwrap();
        assert!(again().groups.is_empty(), "an empty answer takes it away");
        index(&c, &[song("test-web a", "a")]);
        assert_eq!(again().groups.len(), 1);
        assert!(s.plugins_changed(c.clone()).is_none(), "it still has a part in Search");
        plugins.turn(FIXTURE.into(), false);
        assert!(s.plugins_changed(c.clone()).unwrap().groups.is_empty(), "off, its group goes at once");
        assert!(again().groups.is_empty(), "and it has none");
    }

    #[test]
    fn typing_on_gives_the_plugins_search_up() {
        let (_dir, c, wire, _plugins) = searched("companions-search-typed-over", &["web", "blue"]);
        wire.route("search3", ANSWER);
        *wire.held_route.lock() = Some(SEARCHES.into());
        let s = SearchSession::new();
        s.typed("web".into());
        let seen = asks(&s, &c, "web");
        while !wire.asked().iter().any(|u| u.contains(SEARCHES)) {
            std::thread::yield_now();
        }
        s.typed("blue".into());
        let end = std::iter::from_fn(|| Some(seen.recv_timeout(nori_testdir::STUCK).unwrap())).find(Option::is_none);
        assert!(end.is_some(), "over, though the plugin's request never answered");
        // It answers the next at once: its request was dropped with the search.
        let v = block_on(s.ask(c.clone(), "blue".into())).unwrap().unwrap();
        assert_eq!(group_songs(&v), [["test-blue b", "test-blue a"]]);
        assert!(s.typed("other".into()).groups.is_empty(), "another query starts without them");
    }

    /// A server that fails says so at once, and what the plugins find still shows.
    #[test]
    fn a_failed_answer_shows_at_once_and_leaves_the_plugins_be() {
        let (_dir, c, wire, _plugins) = searched("companions-search-failed", &["web", "none"]);
        *wire.held_route.lock() = Some(SEARCHES.into());
        let s = SearchSession::new();
        s.typed("web".into());
        let seen = asks(&s, &c, "web");
        let v = next(&seen);
        assert!(matches!(&v.answer, SearchShown::Failed { fallback, .. } if fallback.reason.as_deref() == Some("down")), "{:?}", v.answer);
        assert!(v.groups.is_empty());
        wire.release();
        let v = next(&seen);
        assert!(matches!(&v.answer, SearchShown::Failed { fallback, .. } if fallback.reason.as_deref() == Some("down")));
        assert_eq!(group_songs(&v), [["test-web b", "test-web a"]]);
        // Asked again and failing again, they stay until their plugin answers.
        *wire.held_route.lock() = Some(SEARCHES.into());
        let seen = asks(&s, &c, "web");
        assert_eq!(next(&seen).groups.len(), 1);
        wire.release();
        assert_eq!(next(&seen).groups.len(), 1);
    }

    /// A plugin that takes too long is not waited for, and one that adds nothing to Search costs it nothing.
    #[test]
    fn a_search_waits_so_long_and_only_for_a_plugin_that_has_a_part_in_it() {
        let (_dir, c, wire, plugins) = searched("companions-search-wait", &["web"]);
        let search = busy(&c, &wire);
        let group = c.group_asks("blue", Duration::from_millis(20)).remove(0);
        assert!(block_on(group).is_none());
        wire.release();
        assert!(search.join().unwrap().is_some());

        plugins.uninstall(FIXTURE.into());
        plugins.install(&fixture("second")).unwrap();
        wire.route("search3", ANSWER);
        let s = SearchSession::new();
        s.typed("web".into());
        let seen = asks(&s, &c, "web");
        assert!(matches!(next(&seen).answer, SearchShown::Found { .. }));
        assert!(seen.recv().is_err(), "one view, as without plugins");
    }
}
