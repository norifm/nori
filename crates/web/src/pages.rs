//! What the page asks to read, as the core's reads, and their answers as JSON for it to draw.

use nori_core::browse::{AlbumSort, LibraryFilter, ScopeSummary};
use nori_core::cache_policy::{Page, Read};
use nori_core::client::{Client, Starrable};
use nori_core::{Album, Artist, Core, Song};
use serde::Deserialize;
use serde_json::{json, Value};
use wasm_bindgen::JsValue;

use crate::{error, net_error};

/// A page's read, as the page names it.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Ask {
    /// `sort` as the server calls it (`newest`, `alphabeticalByName`, ...); with `favorites` the starred
    /// albums only, all in one answer. A non-empty `filter` queries the offline index (`Core::albums_filtered`).
    Albums {
        sort: String,
        #[serde(default)]
        reversed: bool,
        size: i32,
        offset: i32,
        #[serde(default)]
        favorites: bool,
        #[serde(default)]
        filter: LibraryFilter,
    },
    Album {
        id: String,
        #[serde(default)]
        source: Option<String>,
    },
    /// The artists, in order `sort`; with `scope`, a genre's or a decade's page's (`Core::artists_in`).
    Artists {
        #[serde(default)]
        sort: Option<String>,
        #[serde(default)]
        reversed: bool,
        #[serde(default)]
        scope: Option<LibraryFilter>,
    },
    Artist {
        id: String,
        #[serde(default)]
        source: Option<String>,
    },
    /// An artist page's about part (`pages::ArtistAbout`), asked beside its page.
    ArtistAbout {
        id: String,
        #[serde(default)]
        source: Option<String>,
    },
    Playlists {
        #[serde(default)]
        sort: Option<String>,
        #[serde(default)]
        reversed: bool,
    },
    Playlist {
        id: String,
        #[serde(default)]
        source: Option<String>,
        #[serde(default)]
        mixed: bool,
    },
    Genres {
        #[serde(default)]
        sort: Option<String>,
        #[serde(default)]
        reversed: bool,
    },
    /// A genre's page ([`scope_page`]): its songs too where it lists them alone, or once `songs` asks for them.
    Genre {
        name: String,
        #[serde(default)]
        songs: bool,
    },
    /// What an empty search offers to browse: the biggest genres and the decades, from the offline index.
    Browse,
    /// Every decade with songs, in `sort` (`browse::decade_sorts`, by name; by decade if none), the newest first
    /// or the oldest while `reversed`. An empty search's decades (`Browse`) keep the index's order.
    Decades {
        #[serde(default)]
        sort: Option<String>,
        #[serde(default)]
        reversed: bool,
    },
    /// A decade's page, by its first year, as a genre's.
    Decade {
        start: u32,
        #[serde(default)]
        songs: bool,
    },
    /// The radio stations.
    Stations,
    /// The top-level music folders.
    Folders,
    /// One folder's subfolders and songs, by id, in the source it comes from.
    Folder {
        id: String,
        #[serde(default)]
        source: Option<String>,
    },
    /// A folder read ahead for the tree's arrows, as [`Ask::Folder`] answers it (`Client::folder_ahead`).
    FolderAhead {
        id: String,
        #[serde(default)]
        source: Option<String>,
    },
    /// The songs list in order `sort` (a `browse::song_sorts` name), turned around when `reversed`, only the
    /// favorites with `favorites`, narrowed by `filter`, a page from `offset` (`Client::songs_listed_filtered`);
    /// with `scope`, locked to a genre's or a decade's page's (`browse::scoped`).
    Songs {
        sort: String,
        #[serde(default)]
        reversed: bool,
        #[serde(default)]
        favorites: bool,
        #[serde(default)]
        filter: LibraryFilter,
        #[serde(default)]
        offset: u32,
        #[serde(default)]
        scope: Option<LibraryFilter>,
    },
    /// What this browser played, newest first, a page from `after` (none: the newest).
    History { after: Option<HistoryPlace> },
    Starred,
    /// The Library's All page (`Client::library_overview`): a shelf per section, in order `sort` (a
    /// `LibrarySort` name), turned around when `reversed`, shuffled by `seed` (one per opening of the page).
    Library {
        #[serde(default)]
        sort: Option<String>,
        #[serde(default)]
        reversed: bool,
        #[serde(default)]
        seed: u64,
    },
}

/// A place in the history (`browse::HistoryAfter`), as the page keeps it.
#[derive(Deserialize, serde::Serialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPlace {
    started_ms: i64,
    row: i64,
}

fn album_sort(name: &str) -> Result<AlbumSort, String> {
    AlbumSort::of_name(name).ok_or(format!("no album order {name}"))
}

impl Ask {
    fn read(self) -> Result<Read, String> {
        Ok(match self {
            Ask::Album { id, .. } => Read::AlbumById { id },
            Ask::Artists { .. } => Read::ArtistIndex,
            Ask::Artist { id, .. } => Read::ArtistById { id },
            Ask::ArtistAbout { id, .. } => Read::ArtistAbout { id },
            Ask::Playlists { .. } => Read::PlaylistList,
            Ask::Playlist { id, .. } => Read::PlaylistById { id },
            Ask::Genres { .. } => Read::GenreList,
            Ask::Stations => Read::RadioList,
            Ask::Folders => Read::FolderIndex,
            Ask::Folder { id, .. } => Read::FolderById { id },
            Ask::Albums { .. } | Ask::FolderAhead { .. } | Ask::Genre { .. } | Ask::Songs { .. } | Ask::History { .. } | Ask::Browse | Ask::Decades { .. } | Ask::Decade { .. } | Ask::Library { .. } => return Err("read by the core, not the cache".into()),
            Ask::Starred => Read::StarredItems,
        })
    }
}

/// What one song of an import's list became, as the page keeps it.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Pick {
    Looking,
    Found { song: Box<nori_core::Song> },
    Missing,
    LeftOut,
}

fn picked(picks: Vec<Pick>) -> Vec<nori_core::m3u::ImportPick> {
    use nori_core::m3u::ImportPick;
    picks
        .into_iter()
        .map(|p| match p {
            Pick::Looking => ImportPick::Looking,
            Pick::Found { song } => ImportPick::Found { song: *song },
            Pick::Missing => ImportPick::Missing,
            Pick::LeftOut => ImportPick::LeftOut,
        })
        .collect()
}

/// A change to the library, as the page names it.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Change {
    /// Each song by its id and source; kept where `Client::new_playlist_in` says.
    CreatePlaylist { name: String, songs: Vec<nori_core::Song> },
    /// A playlist of what `picks` chose for `list`, following `link` if it came from one
    /// (`Client::playlist_import_create`).
    ImportPlaylist { name: String, link: Option<String>, list: nori_core::m3u::ImportList, picks: Vec<Pick> },
    /// The songs a sync of `playlist` asked about (`asked`) answered with `picks` (`Client::playlist_import_answer`).
    ImportAnswer { playlist: nori_core::Playlist, asked: Vec<nori_core::imported::ImportAsk>, picks: Vec<Pick> },
    /// Each playlist as a page read it, which says where it is kept: its source, or nori's own (`mixed`).
    AddToPlaylist { playlist: nori_core::Playlist, songs: Vec<nori_core::Song> },
    /// Row `index` of the playlist's songs (`song_ids`, as shown) moved or taken out.
    #[serde(rename_all = "camelCase")]
    EditPlaylist { playlist: nori_core::Playlist, song_ids: Vec<String>, index: u32, edit: nori_core::menus::PlaylistEdit },
    /// Row `from` dragged to `to`.
    #[serde(rename_all = "camelCase")]
    MovePlaylistSong { playlist: nori_core::Playlist, song_ids: Vec<String>, from: u32, to: u32 },
    DeletePlaylist { playlist: nori_core::Playlist },
    /// A radio station kept on the server (`Client::station_create`).
    CreateStation { name: String, url: String },
    /// A station by its id, off the server of `source`.
    DeleteStation {
        id: String,
        #[serde(default)]
        source: Option<String>,
    },
    /// A heart on a song, album or artist (`what`), or off.
    Star {
        what: String,
        id: String,
        #[serde(default)]
        source: Option<String>,
        on: bool,
    },
}

/// The page's hearts need no word when the marks move: it reads its pages again.
struct Unshown;

impl nori_core::library::StarsShown for Unshown {
    fn moved(&self) {}
}

/// What a seal is on (`song`, `album`, `artist`, a saved `playlist`), as the page names it.
fn starrable(what: &str) -> Result<Starrable, JsValue> {
    match what {
        "song" => Ok(Starrable::Song),
        "album" => Ok(Starrable::Album),
        "artist" => Ok(Starrable::Artist),
        "playlist" => Ok(Starrable::Playlist),
        _ => Err(error(format!("no heart for {what}"))),
    }
}

/// An item a list shows a seal on, as the page asks for it: its id and source, and the record its read
/// gave beside the seal.
#[derive(Deserialize)]
struct SealOf {
    id: String,
    source: Option<String>,
    record: bool,
}

/// The seals of `items` (JSON, `[{ id, source, record }]`) of `what` as the core has them now
/// (`Core::seals`): `[bool]`, in their order.
pub fn seals(client: &Client, what: &str, items: &str) -> Result<String, JsValue> {
    let kind = starrable(what)?;
    let items: Vec<SealOf> = serde_json::from_str(items).map_err(error)?;
    let asks = items.into_iter().map(|i| nori_core::stars::SealAsk { key: nori_core::ItemKey { source: i.source, id: i.id }, record: i.record }).collect();
    Ok(json!(client.core().seals(kind, asks)).to_string())
}

/// Makes `change` where its item is kept; a server's kept for later when offline.
pub async fn change(client: &std::sync::Arc<Client>, change: Change) -> Result<(), JsValue> {
    use nori_core::sources::{PlaylistChange, PlaylistChanged};
    let (playlist, change) = match change {
        Change::CreatePlaylist { name, songs } => return client.clone().playlist_create(name, songs).await.map_err(net_error),
        Change::ImportPlaylist { name, link, list, picks } => return client.clone().playlist_import_create(name, link, list, picked(picks)).await.map_err(net_error),
        Change::ImportAnswer { playlist, asked, picks } => return client.clone().playlist_import_answer(playlist, asked, picked(picks)).await.map_err(net_error),
        Change::AddToPlaylist { playlist, songs } => (playlist, PlaylistChange::Add { songs }),
        Change::EditPlaylist { playlist, song_ids, index, edit } => (playlist, PlaylistChange::Edit { songs: song_ids, index, edit }),
        Change::MovePlaylistSong { playlist, song_ids, from, to } => (playlist, PlaylistChange::Move { songs: song_ids, from, to }),
        Change::DeletePlaylist { playlist } => (playlist, PlaylistChange::Delete),
        Change::CreateStation { name, url } => {
            return client.clone().station_create(name, url).await.map_err(net_error)
        }
        Change::DeleteStation { id, source } => {
            return client.clone().station_delete(nori_core::RadioStation { id, source, ..Default::default() }).await.map_err(net_error)
        }
        Change::Star { what, id, source, on } => return client.clone().star_in(source, starrable(&what)?, id, on, std::sync::Arc::new(Unshown)).await.map_err(net_error),
    };
    match client.clone().playlist_change(playlist, change).await.map_err(net_error)? {
        PlaylistChanged::Done { .. } => Ok(()),
        PlaylistChanged::Refused { why } => Err(error(format!("{why:?}"))),
    }
}

/// Items of each kind as the page lists them.
fn found(client: &Client, v: nori_core::SearchResult) -> Value {
    let playlists = playlists(client, &v.playlists);
    let mut found = page(client, Page::Found { v });
    found["playlists"] = playlists;
    found
}

/// Home's feed for the page: `{ shelves, places }`, `shelves` each its `title` and items (`found`) and
/// `places` the order they show in among the library's rows, `["row" | "feed", at]`.
struct HomeFeed {
    client: std::sync::Arc<Client>,
    rows: usize,
    shown: nori_tasks::OneThread<js_sys::Function>,
}

impl HomeFeed {
    fn json(&self, feed: Vec<nori_core::FeedShelf>) -> String {
        use nori_core::home::HomePlace;
        let places = nori_core::home::home_places(vec![None; self.rows], feed.clone());
        let places: Vec<Value> = places.into_iter().map(|p| match p {
            HomePlace::Row { at } => json!(["row", at]),
            HomePlace::Feed { at } => json!(["feed", at]),
        }).collect();
        let shelf = |f: nori_core::FeedShelf| {
            let mut v = found(&self.client, nori_core::SearchResult { artists: f.artists, albums: f.albums, songs: f.songs, playlists: f.playlists });
            v["title"] = json!(f.title);
            v
        };
        json!({ "shelves": feed.into_iter().map(shelf).collect::<Vec<_>>(), "places": places }).to_string()
    }
}

impl nori_core::sources::FeedShown for HomeFeed {
    fn show(&self, feed: Vec<nori_core::FeedShelf>) {
        let _ = self.shown.call1(&JsValue::NULL, &JsValue::from_str(&self.json(feed)));
    }
}

/// Home's feed among the profile's rows ([`HomeFeed`]): as kept on `shown`, then as it changes, then
/// the last of it.
pub async fn home_feed(client: &std::sync::Arc<Client>, shown: js_sys::Function) -> Result<String, JsValue> {
    use nori_core::sources::FeedShown;
    let kept = || Ok::<_, JsValue>(client.home_feed_kept().map_err(net_error)?.unwrap_or_default());
    let page = std::sync::Arc::new(HomeFeed { client: client.clone(), rows: client.home_rows().len(), shown: nori_tasks::OneThread(shown) });
    // With something kept, the core gives it first.
    if kept()?.is_empty() {
        page.show(Vec::new());
    }
    client.clone().home_feed_showing(page.clone()).await.map_err(net_error)?;
    Ok(page.json(kept()?))
}

/// The box and results page share one answer, layout, preview and set of controls.
pub fn search_view(client: &Client, view: nori_core::search::SearchView) -> String {
    use nori_core::search::SearchShown;
    let state = match &view.answer {
        SearchShown::Blank => "blank",
        SearchShown::Asking { .. } => "asking",
        SearchShown::Failed { .. } => "failed",
        SearchShown::Found { .. } => "found",
        SearchShown::NothingFound => "nothing",
    };
    let fallback = match &view.answer {
        SearchShown::Failed { fallback, .. } => Some(fallback.reason.clone().unwrap_or_default()),
        _ => None,
    };
    let group = |g: nori_core::search::SearchGroup| {
        let preview = nori_core::search::group_preview(&g.result);
        let mut v = found(client, g.result);
        v["preview"] = json!(preview);
        v["plugin"] = json!(g.plugin);
        v["title"] = json!(g.title);
        v
    };
    let groups: Vec<Value> = view.groups.into_iter().map(group).collect();
    let mut v = found(client, view.answer.into_result().unwrap_or_default());
    if let Value::Object(m) = &mut v {
        m.insert("groups".into(), json!(groups));
        m.insert("preview".into(), json!(nori_core::search::search_preview(&view.layout)));
        m.insert("state".into(), json!(state));
        m.insert("query".into(), json!(view.query));
        m.insert("layout".into(), json!(view.layout));
        m.insert("kinds".into(), json!(view.kinds));
        m.insert("kind".into(), json!(view.kind));
        m.insert("moreToLoad".into(), json!(view.more_to_load));
        m.insert("loadingMore".into(), json!(view.loading_more));
        m.insert("libraryOnly".into(), json!(view.library_only));
        m.insert("libraryOffered".into(), json!(view.library_offered));
        m.insert("fallback".into(), json!(fallback));
    }
    v.to_string()
}

/// Reads what `ask` (JSON) names: the stored copy, then the server's if it differs; the last as JSON. An
/// album list's answer says where its `next` page starts, or null.
pub async fn read(client: &std::sync::Arc<Client>, ask: &str) -> Result<String, JsValue> {
    let ask = serde_json::from_str::<Ask>(ask).map_err(error)?;
    Ok(read_value(client, ask, &mut |_| {}).await?.to_string())
}

/// [`read`], telling `shown` each page as it comes, as its JSON: what is kept of it at once, a long
/// playlist's first pages, then the server's. Empty when the last one told is the answer.
pub async fn read_showing(client: &std::sync::Arc<Client>, ask: &str, shown: impl FnMut(String)) -> Result<String, JsValue> {
    let ask = serde_json::from_str::<Ask>(ask).map_err(error)?;
    showing(shown, async |each| read_value(client, ask, each).await).await
}

/// The JSON of the value `read` ends with, each it shows before told to `shown`; empty when it is the last
/// one told.
async fn showing(mut shown: impl FnMut(String), read: impl AsyncFnOnce(&mut dyn FnMut(&Value)) -> Result<Value, JsValue>) -> Result<String, JsValue> {
    let mut last = String::new();
    let answer = read(&mut |v: &Value| {
        let json = v.to_string();
        if json != last {
            shown(json.clone());
            last = json;
        }
    })
    .await?
    .to_string();
    Ok(if answer == last { String::new() } else { answer })
}

/// Playlist `id`'s page: its last answer's JSON, its first pages told to `shown` as they come.
async fn playlist_page(client: &std::sync::Arc<Client>, id: String, source: Option<String>, mixed: bool, shown: &mut dyn FnMut(&Value)) -> Result<Value, JsValue> {
    let at = if mixed { nori_core::sources::PlaylistAt::Device } else { nori_core::sources::PlaylistAt::Source { source } };
    let mut last = Value::Null;
    // A queue action can reach the worker after it has opened a different profile.
    let profile = client.core().session.settings.prefs(|p| p.active_server_id.clone());
    client.clone().read_each_playlist(id, at, |p| {
        let mut v = page(client, p);
        v["profile"] = json!(profile);
        last = told(shown, v);
    }).await.map_err(net_error)?;
    Ok(last)
}

/// `v`, told to `shown`.
fn told(shown: &mut dyn FnMut(&Value), v: Value) -> Value {
    shown(&v);
    v
}

/// Albums asked per page of the album grid, as the desktop's (`nori_host::pages::ALBUM_PAGE`, not in
/// `core.wasm`).
const GRID_PAGE: i32 = 500;

/// A page of the album grid from `offset` in `sort`'s order (with `favorites`, the starred albums whole):
/// its JSON, and where the page after it starts (`browse::next_album_page`).
pub async fn album_page(client: &std::sync::Arc<Client>, sort: String, reversed: bool, favorites: bool, offset: u32, filter: LibraryFilter, shown: &mut dyn FnMut(&Value)) -> Result<(Value, Option<u32>), JsValue> {
    let mut v = read_value(client, Ask::Albums { sort, reversed, size: GRID_PAGE, offset: offset as i32, favorites, filter }, shown).await?;
    let next = v.as_object_mut().and_then(|m| m.remove("next")).and_then(|n| n.as_u64()).map(|n| n as u32);
    Ok((v, next))
}

/// The decades with indexed songs, newest first: `[{ start, songCount }]`.
fn decades(core: &nori_core::Core) -> Result<Vec<Value>, JsValue> {
    Ok(decade_values(&core.browse_decades().map_err(|e| net_error(e.into()))?))
}

fn decade_values(v: &[nori_core::browse::Decade]) -> Vec<Value> {
    v.iter().map(|d| json!({ "start": d.start, "songCount": d.song_count })).collect()
}

/// Genre tiles as the page draws them: `[{ name, songCount, cover }]`.
fn genre_tiles(core: &Core, v: &[nori_core::browse::GenreTile]) -> Vec<Value> {
    v.iter().map(|g| json!({ "name": g.name, "songCount": g.song_count, "cover": g.cover_art.as_deref().map(|c| cover(core, c, 300)) })).collect()
}

/// Page `offset` of a Home row's full view (`browse::home_row_page`: the first the shelf's own read, then
/// pages after it): `{ albums | playlists | songs, more }`, null past its end. A row of songs reads the
/// offline index, as the desktop's.
async fn home_row_value(client: &Client, row: nori_core::settings::HomeRow, offset: u32, shown: &mut dyn FnMut(&Value)) -> Result<Value, JsValue> {
    use nori_core::browse::{home_row_more, home_row_page, shelf_albums_read, HomeShelf};
    let Some(shelf) = home_row_page(row, offset) else { return Ok(Value::Null) };
    let read = match &shelf {
        HomeShelf::Albums { sort, size, follows_stars } => shelf_albums_read(*sort, *size, *follows_stars, offset),
        HomeShelf::Playlists { .. } => Read::PlaylistList,
        HomeShelf::Songs { sort, descending, limit } => {
            let core = client.core();
            let v = core.browse_songs(sort.clone(), *descending, false, 0, 0, offset, *limit).map_err(|e| net_error(e.into()))?;
            let more = home_row_more(shelf.clone(), v.len() as u32);
            return Ok(json!({ "songs": songs(core, &v), "more": more }));
        }
    };
    let (mut last, mut count) = (Value::Null, 0);
    client
        .read_each(read, |p| {
            let got = match (p, &shelf) {
                (Page::Albums { v }, _) => {
                    count = v.len();
                    Page::Albums { v }
                }
                (Page::Playlists { v }, HomeShelf::Playlists { take }) => Page::Playlists { v: client.core().home_playlists(v, *take) },
                _ => return,
            };
            // Without `more`: the pages after start from the last answer.
            last = told(shown, page(client, got));
        })
        .await
        .map_err(net_error)?;
    if let Value::Object(m) = &mut last {
        m.insert("more".into(), json!(home_row_more(shelf, count as u32)));
    }
    Ok(last)
}

/// [`home_row_value`] as JSON, what is kept of it told to `shown` first ([`read_showing`]).
pub async fn home_row_page(client: &Client, row: nori_core::settings::HomeRow, offset: u32, shown: impl FnMut(String)) -> Result<String, JsValue> {
    showing(shown, async |each| home_row_value(client, row, offset, each).await).await
}

/// What `ask` names, each page it shows told to `shown` as it comes, and the last.
async fn read_value(client: &std::sync::Arc<Client>, ask: Ask, shown: &mut dyn FnMut(&Value)) -> Result<Value, JsValue> {
    let core = client.core();
    match ask {
        Ask::Albums { sort, reversed, size, offset, favorites, filter } => {
            let sort = album_sort(&sort).map_err(error)?;
            let order = nori_core::browse::AlbumOrder { sort, reversed };
            let whole = favorites && filter.is_empty();
            let (mut last, mut count) = (Value::Null, 0);
            client
                .read_album_grid(order, favorites, filter, offset as u32, size as u32, |p| {
                    let Page::Albums { v } = p else { return };
                    count = v.len() as u32;
                    // Without `next`: the pages after start from the last answer.
                    last = told(shown, page(client, Page::Albums { v }));
                })
                .await
                .map_err(net_error)?;
            let next = nori_core::browse::next_album_page(sort, whole, offset as u32, size as u32, count);
            if let Value::Object(m) = &mut last {
                m.insert("next".into(), json!(next));
            }
            return Ok(last);
        }
        Ask::Genre { name, songs } => {
            let (summary, listed) = scope_summary(core, nori_core::browse::genre_scope(name.clone()), songs)?;
            let v = if listed { client.genre_songs(name.clone()).await.map_err(net_error)? } else { Vec::new() };
            return Ok(scope_page(core, &v, nori_core::browse::genre_scope(name), summary));
        }
        Ask::Decade { start, songs } => {
            let (summary, listed) = scope_summary(core, nori_core::browse::decade_scope(start), songs)?;
            let v = if listed { core.decade_songs(start).map_err(|e| net_error(e.into()))? } else { Vec::new() };
            return Ok(scope_page(core, &v, nori_core::browse::decade_scope(start), summary));
        }
        Ask::Songs { sort, reversed, favorites, filter, offset, scope } => {
            let Some(scope) = scope else {
                let p = client.songs_listed_filtered(sort, reversed, favorites, filter, offset).await.map_err(net_error)?;
                return Ok(json!({ "songs": songs(core, &p.songs), "exhausted": p.exhausted }));
            };
            // A genre's or a decade's page lists all its songs, as it did before it had views, so Find and Play
            // reach every one: read at once from the index, and without one its pages read on to the last.
            let filter = nori_core::browse::scoped(scope, filter);
            if core.rules().indexed && offset == 0 {
                let all = core.songs_filtered_whole(&sort, reversed, favorites, &filter).map_err(|e| net_error(e.into()))?;
                return Ok(json!({ "songs": songs(core, &all), "exhausted": true }));
            }
            let (mut all, mut offset) = (Vec::new(), offset);
            loop {
                let p = client.songs_listed_filtered(sort.clone(), reversed, favorites, filter.clone(), offset).await.map_err(net_error)?;
                if !p.exhausted && nori_core::browse::song_page_repeats(&all, &p.songs) {
                    break;
                }
                all.extend(p.songs);
                if p.exhausted {
                    break;
                }
                offset += nori_core::browse::SONG_PAGE;
            }
            return Ok(json!({ "songs": songs(core, &all), "exhausted": true }));
        }
        Ask::History { after } => {
            let after = after.map(|a| nori_core::browse::HistoryAfter { started_ms: a.started_ms, row: a.row });
            let p = core.history_page(after).map_err(|e| net_error(e.into()))?;
            let next = p.next.map(|n| HistoryPlace { started_ms: n.started_ms, row: n.row });
            let played = p.entries.iter().map(|e| {
                let mut row = song(core, &e.song);
                row["startedMs"] = e.started_ms.into();
                row
            }).collect::<Vec<_>>();
            return Ok(json!({ "songs": played, "next": next }));
        }
        Ask::Browse => {
            let tiles = core.genre_tiles(nori_core::browse::search_genres_shown()).map_err(|e| net_error(e.into()))?;
            return Ok(json!({ "genres": genre_tiles(core, &tiles), "decades": decades(core)? }));
        }
        Ask::Decades { sort, reversed } => {
            use nori_core::browse::{sort_decades, DecadeSort};
            let sort = sort.as_deref().and_then(DecadeSort::of_name).unwrap_or(DecadeSort::Decade);
            let all = core.browse_decades().map_err(|e| net_error(e.into()))?;
            return Ok(json!({ "decades": decade_values(&sort_decades(all, sort, reversed)) }));
        }
        Ask::Folders => {
            let mut last = Value::Null;
            client
                .read_each(Read::FolderIndex, |p| {
                    let Page::Artists { v: mut folders } = p else { return };
                    nori_core::pages::order_folders(&mut folders, false);
                    let folders: Vec<Value> = folders.iter().map(folder).collect();
                    last = told(shown, json!({ "folders": folders }));
                })
                .await
                .map_err(net_error)?;
            return Ok(last);
        }
        Ask::Folder { id, source } => {
            let mut last = Value::Null;
            client.clone().read_each_in(source, Read::FolderById { id }, |p| last = told(shown, page(client, p))).await.map_err(net_error)?;
            return Ok(last);
        }
        Ask::FolderAhead { id, source } => {
            let dir = client.clone().folder_ahead(source, id).await.map_err(net_error)?;
            return Ok(dir.map_or(Value::Null, |v| page(client, Page::DirectoryPage { v })));
        }
        Ask::Genres { sort, reversed } => {
            let sort = sort.as_deref().and_then(nori_core::browse::GenreSort::of_name).unwrap_or(nori_core::browse::GenreSort::Songs);
            let mut last = Value::Null;
            client
                .read_each(Read::GenreList, |p| {
                    let Page::Genres { v } = p else { return };
                    let ordered = nori_core::browse::sort_genre_tiles(core.genres_listed(v), sort, reversed);
                    last = told(shown, json!({ "genres": genre_tiles(core, &ordered) }));
                })
                .await
                .map_err(net_error)?;
            return Ok(last);
        }
        Ask::Artists { sort, reversed, scope } => {
            let sort = sort.as_deref().and_then(nori_core::browse::ArtistSort::of_name).unwrap_or(nori_core::browse::ArtistSort::ByName);
            let ordered = |v| core.artists_in_order(v, sort, reversed).map(|v| page(client, Page::Artists { v })).map_err(|e| error(e.to_string()));
            if let Some(scope) = scope {
                return ordered(core.artists_in(scope).map_err(|e| error(e.to_string()))?);
            }
            let mut last = Ok(Value::Null);
            client
                .read_each(Read::ArtistIndex, |p| {
                    let Page::Artists { v } = p else { return };
                    last = ordered(v).map(|v| told(shown, v));
                })
                .await
                .map_err(net_error)?;
            return last;
        }
        Ask::Playlists { sort, reversed } => {
            let sort = sort.as_deref().and_then(nori_core::browse::PlaylistSort::of_name).unwrap_or(nori_core::browse::PlaylistSort::ByName);
            let mut last = Ok(Value::Null);
            client
                .read_each(Read::PlaylistList, |p| {
                    let Page::Playlists { v } = p else { return };
                    let ordered = core.playlists_in_order(v, sort, reversed).map_err(|e| error(e.to_string()));
                    last = ordered.map(|v| told(shown, page(client, Page::Playlists { v })));
                })
                .await
                .map_err(net_error)?;
            return last;
        }
        Ask::Album { id, source } => {
            let mut last = Value::Null;
            client.clone().read_each_in(source, Read::AlbumById { id }, |p| last = told(shown, page(client, p))).await.map_err(net_error)?;
            return Ok(last);
        }
        Ask::Artist { id, source } => {
            let mut last = Value::Null;
            client.clone().read_each_artist(source, id, |p| last = told(shown, page(client, p))).await.map_err(net_error)?;
            return Ok(last);
        }
        Ask::ArtistAbout { id, source } => {
            let mut last = Value::Null;
            client.clone().read_each_in(source, Read::ArtistAbout { id }, |p| last = told(shown, page(client, p))).await.map_err(net_error)?;
            return Ok(last);
        }
        Ask::Playlist { id, source, mixed } => return playlist_page(client, id, source, mixed, shown).await,
        Ask::Library { sort, reversed, seed } => return library_page(client, sort, reversed, seed, shown).await,
        _ => {}
    }
    let mut last = Value::Null;
    client.read_each(ask.read().map_err(error)?, |p| last = told(shown, page(client, p))).await.map_err(net_error)?;
    Ok(last)
}

/// The season's paper the mix cards are dyed on: light, dark, and whether the dark is worn.
pub struct Papers {
    pub light: nori_look::theme::Palette,
    pub dark: nori_look::theme::Palette,
    pub dark_theme: bool,
}

fn hex(c: u32) -> String {
    format!("#{:06x}", c & 0xFF_FFFF)
}

/// Home's "For you", as the desktop's: the mixes' tiles (the core's `mix_cards`), each with its name (the
/// core's `MixName`), its covers' addresses and its card's paper and ink (`mix_card_colours`). `warm`: the
/// server's starred songs and this period's draws are brought up to date first; otherwise the stored
/// favourites are handed over, so it answers at once. Empty where the profile has no mixes.
pub async fn mixes(client: &Client, warm: bool, taste: bool, papers: &Papers) -> String {
    use nori_core::mixes::board::mix_card_colours;
    // A network that does not answer leaves the tiles as they were drawn last.
    if warm {
        let _ = client.mix_hand_favourites().await;
        client.mix_warm_all().await;
    } else {
        let _ = client.mix_favourites_stored();
    }
    let core = client.core();
    let tiles: Vec<Value> = core
        .mix_cards(taste)
        .into_iter()
        .map(|t| {
            let card = mix_card_colours(t.id.clone(), papers.light, papers.dark, papers.dark_theme);
            json!({
                "id": t.id, "name": format!("{:?}", t.name), "favourites": t.favourites,
                "covers": t.covers.iter().map(|c| cover(core, c, 300)).collect::<Vec<_>>(),
                "page": hex(card.page), "ink": hex(card.ink), "accent": hex(card.accent),
            })
        })
        .collect();
    Value::from(tiles).to_string()
}

/// Mix `id`'s page: its name, covers, songs as they play and their length; null for an id no mix has. As it
/// is stored it goes to `shown`, while the server is asked; empty at the end, as the last one shown stands.
pub async fn mix(client: &Client, id: String, mut shown: impl FnMut(&str)) -> Result<String, JsValue> {
    client.mix_each(id.clone(), || shown(&mix_now(client, id.clone()))).await.map_err(net_error)?;
    Ok(String::new())
}

fn mix_now(client: &Client, id: String) -> String {
    use nori_core::mixes::board::MixLookup;
    let core = client.core();
    match core.mix_page(id) {
        MixLookup::Ready { sheet } => json!({
            "id": sheet.id, "name": format!("{:?}", sheet.name), "favourites": sheet.favourites, "refreshable": sheet.refreshable, "seconds": sheet.seconds,
            "covers": sheet.covers.iter().map(|c| cover(core, c, 300)).collect::<Vec<_>>(), "songs": songs(core, &sheet.songs),
        }),
        MixLookup::NotDrawn | MixLookup::Unknown => Value::Null,
    }
    .to_string()
}

/// A cover's address for `px` square; empty for a source the profile does not have.
pub fn cover(core: &Core, id: &str, px: u32) -> String {
    let address = core.cover_address(id.to_string(), nori_core::covers::cover_rendition(px)).unwrap_or_default();
    // A station's tile has no address a browser could ask.
    nori_core::radio::station_tile_data(&address).unwrap_or(address)
}

/// `item` as JSON with its cover's address, its heart as this session marked it (`starred_in`), and beside it
/// its record's (`record`), which a list asks [`seals`] with once the marks moved.
fn with_cover<T: serde::Serialize>(core: &Core, item: &T, art: Option<&String>, source: Option<&str>, heart: (Starrable, &str, bool)) -> Value {
    let mut v = serde_json::to_value(item).unwrap_or(Value::Null);
    if let Value::Object(m) = &mut v {
        if let Some(art) = art {
            m.insert("cover".into(), Value::String(cover(core, art, 300)));
        }
        m.insert("starred".into(), Value::Bool(core.starred_in(source.map(String::from), heart.0, heart.1, heart.2)));
        m.insert("record".into(), Value::Bool(heart.2));
    }
    v
}

fn album(core: &Core, a: &Album) -> Value {
    let mut v = with_cover(core, a, a.cover_art.as_ref(), a.source.as_deref(), (Starrable::Album, &a.id, a.starred));
    v["remote"] = Value::Bool(a.is_provider());
    // Its card's line, which the record is not sent with: the artist and the year, the year alone on the artist's page.
    v["subtitle"] = json!(a.subtitle);
    v
}

fn artist(core: &Core, a: &Artist) -> Value {
    let mut v = with_cover(core, a, a.cover_art.as_ref(), a.source.as_deref(), (Starrable::Artist, &a.id, a.starred));
    v["remote"] = Value::Bool(a.is_provider());
    v
}

fn albums(core: &Core, v: &[Album]) -> Value {
    v.iter().map(|a| album(core, a)).collect()
}

/// A folder of the tree, with whether it holds folders and how many items, where its listing says (null:
/// only reading it tells).
fn folder(f: &Artist) -> Value {
    json!({ "id": f.id, "name": f.name, "source": f.source, "holdsFolders": f.holds_folders(), "items": f.folder_items() })
}

fn artists(core: &Core, v: &[Artist]) -> Value {
    v.iter().map(|a| artist(core, a)).collect()
}

/// A song as the web draws it; `key` tells it apart in the queue and the player ([`nori_core::ItemKey::text`]).
pub fn song(core: &Core, s: &Song) -> Value {
    let mut v = with_cover(core, s, s.cover_art.as_ref(), s.source.as_deref(), (Starrable::Song, &s.id, s.starred));
    v["key"] = Value::String(nori_core::Keyed::key(s).text().into_owned());
    if nori_core::is_radio(&s.id) {
        v["station"] = Value::Bool(true);
    }
    if !nori_core::song_starrable(&s.id) {
        v["unsealed"] = Value::Bool(true);
    }
    v
}

fn songs(core: &Core, v: &[Song]) -> Value {
    v.iter().map(|s| song(core, s)).collect()
}

/// Keep card attribution separate from the text a playlist page may show before its own read.
fn playlists(client: &Client, rows: &[nori_core::Playlist]) -> Value {
    let show = !rows.is_empty() && client.core().session.settings.in_effect(|p| p.playlist_notes);
    rows.iter().map(|p| {
        let mut row = playlist(client, p);
        if show {
            if let Some(note) = nori_core::pages::playlist_header_note(p, show) {
                row["headerNote"] = Value::String(note);
            }
        }
        row
    }).collect()
}

/// Playlist `p`, with whether the profile may change it, signed in to its source as that source's account
/// (`Client::playlist_editable_in`).
pub(crate) fn playlist(client: &Client, p: &nori_core::Playlist) -> Value {
    let core = client.core();
    let mut v = serde_json::to_value(p).unwrap_or(Value::Null);
    if let Value::Object(m) = &mut v {
        if let Some(art) = p.cover_art.as_ref() {
            m.insert("cover".into(), Value::String(cover(core, art, 300)));
        }
        m.insert("editable".into(), Value::Bool(client.playlist_editable_in(p, &core.user_of(&p.source).unwrap_or_default())));
        m.insert("shared".into(), Value::Bool(core.playlist_is_shared(p)));
        m.insert("remote".into(), Value::Bool(nori_core::is_provider_id(&p.id)));
        // As [`with_cover`]'s, without what the core knows itself: a heart kept on this device, or marked this session.
        let record = p.starred == Some(true) && !core.starred_in(p.source.clone(), Starrable::Playlist, &p.id, false);
        m.insert("record".into(), Value::Bool(record));
    }
    v
}

/// A genre's or a decade's page: its songs `v`, the filter it locks on the Library's lists (`scope`), and
/// what it holds in the offline index (`Core::scope_summary`; null without one, the songs then shown alone):
/// how many albums, artists and songs, and its picture, its tile's mosaic on the All page.
fn scope_page(core: &Core, v: &[Song], scope: LibraryFilter, summary: Option<ScopeSummary>) -> Value {
    let summary = summary.map(|s| json!({ "albums": s.albums, "artists": s.artists, "songs": s.songs, "seconds": s.seconds, "covers": s.covers.iter().map(|c| cover(core, c, 300)).collect::<Vec<_>>() }));
    json!({ "songs": songs(core, v), "scope": scope, "summary": summary })
}

/// What `scope` holds, and whether its page needs its songs: `asked` for, or because it has no other lists
/// (`browse::songs_views`). The lists read their own, and a big genre's songs take seconds to hand over.
fn scope_summary(core: &Core, scope: LibraryFilter, asked: bool) -> Result<(Option<ScopeSummary>, bool), JsValue> {
    let summary = core.scope_summary(scope).map_err(|e| error(e.to_string()))?;
    let listed = asked || summary.as_ref().is_none_or(|s| nori_core::browse::songs_views(s).is_empty());
    Ok((summary, listed))
}

/// How many of `v` show until Show all is pressed.
fn few(v: &[Song]) -> u32 {
    nori_core::browse::songs_shown(v.len() as u32, false)
}

/// A page as the web draws it.
fn page(client: &Client, mut p: Page) -> Value {
    if let Page::DirectoryPage { v } = &mut p {
        nori_core::pages::order_folders(&mut v.folders, false);
    }
    let core = client.core();
    match p {
        Page::Albums { v } => json!({ "albums": albums(core, &v) }),
        Page::Artists { v } => json!({ "artists": artists(core, &v) }),
        Page::AlbumPage { v } => json!({
            "album": album(core, &v.album), "songs": songs(core, &v.songs), "seconds": v.seconds,
            "discs": v.discs.iter().map(|d| json!({ "disc": d.disc, "headed": d.headed, "title": d.title, "songs": d.songs, "lines": d.lines })).collect::<Value>(),
            "quality": v.songs.first().and_then(|s| nori_core::numbers::quality(&s.suffix, s.bit_depth, s.sampling_rate, s.bit_rate)),
        }),
        Page::ArtistPage { v } => json!({
            "artist": artist(core, &v.artist), "albums": albums(core, &v.albums), "songs": songs(core, &v.songs), "few": few(&v.songs),
            // The picture across the page's head, at the full size.
            "picture": v.artist.cover_art.as_ref().map(|art| cover(core, art, 800)),
            "groups": v.groups.iter().map(|g| json!({ "kind": format!("{:?}", g.kind), "albums": g.albums })).collect::<Value>(),
            // How many songs the releases hold; null when one does not say.
            "releaseSongs": v.release_songs,
            "filling": v.filling,
        }),
        Page::Songs { v } => json!({ "songs": songs(core, &v) }),
        Page::Playlists { v } => json!({ "playlists": playlists(client, &v) }),
        Page::PlaylistPage { v } => {
            let note = if core.session.settings.in_effect(|p| p.playlist_notes) {
                nori_core::pages::playlist_description(v.playlist.comment.clone(), true)
            } else {
                None
            };
            json!({
                "playlist": playlist(client, &v.playlist), "m3u": nori_core::m3u::local_playlist_id(v.playlist.id.clone()), "note": note,
                "songs": songs(core, &v.songs), "seconds": v.seconds, "total": v.total, "filling": v.filling, "imported": v.imported,
            })
        }
        Page::StarredPage { v } => json!({ "artists": artists(core, &v.artists), "albums": albums(core, &v.albums), "songs": songs(core, &v.songs), "playlists": playlists(client, &v.playlists) }),
        Page::Genres { v } => json!({ "genres": v }),
        Page::Stations { v } => {
            json!({ "stations": v.iter().map(|s| json!({ "id": s.id, "source": s.source, "name": s.name, "song": song(core, &s.song()) })).collect::<Vec<_>>() })
        }
        Page::DirectoryPage { v } => json!({
            "id": v.id,
            "name": v.name,
            "items": v.item_count(),
            "folders": v.folders.iter().map(folder).collect::<Value>(),
            "songs": songs(core, &v.songs),
        }),
        Page::Found { v } => json!({ "artists": artists(core, &v.artists), "albums": albums(core, &v.albums), "songs": songs(core, &v.songs), "few": few(&v.songs) }),
        Page::About { v } => {
            let a = nori_core::pages::ArtistAbout::of(v);
            json!({ "biography": a.biography, "lastFm": a.last_fm, "musicbrainz": a.musicbrainz, "similar": artists(core, &a.similar) })
        }
        _ => Value::Null,
    }
}

/// The All page: a shelf per Library section the profile offers, each the head of that section in `sort`'s
/// order (`Core::library_overview`), of the source's pages it takes (`Core::library_overview_reads`), each
/// read as its own page reads it, and the offline index (`Client::library_overview`, which gives playlists
/// the mosaics of the songs this browser keeps): `[{ section, kind, items, covers }]`, `section` the
/// `LibrarySection` its title opens, `items` as that section's page sends them, `covers` each item's mosaic
/// in the items' order as a mix's covers' addresses (empty where its own picture stands). A read that fails
/// counts as none, unless no shelf is left.
async fn library_page(client: &std::sync::Arc<Client>, sort: Option<String>, reversed: bool, seed: u64, shown: &mut dyn FnMut(&Value)) -> Result<Value, JsValue> {
    use nori_core::browse::LibrarySort;
    let sort = sort.as_deref().and_then(LibrarySort::of_name).unwrap_or(LibrarySort::Favorite);
    let reads = client.core().library_overview_reads(sort, reversed, seed);
    // Each read's page, once it showed one or ended without: the page waits for them all, so no shelf
    // comes in above another, and is made again as one changes.
    let came: std::cell::RefCell<Vec<Option<Option<Page>>>> = std::cell::RefCell::new(vec![None; reads.len()]);
    let shelves = || -> Option<Result<Value, JsValue>> {
        let pages: Vec<Page> = came.borrow().iter().cloned().collect::<Option<Vec<_>>>()?.into_iter().flatten().collect();
        Some(library_shelves(client, pages, sort, reversed, seed))
    };
    let shown = std::cell::RefCell::new(shown);
    let failures = futures_util::future::join_all(reads.into_iter().enumerate().map(|(at, read)| {
        let (came, shelves, shown) = (&came, &shelves, &shown);
        async move {
            let ended = client
                .read_each(read, |p| {
                    came.borrow_mut()[at] = Some(Some(p));
                    if let Some(Ok(v)) = shelves() {
                        (shown.borrow_mut())(&v);
                    }
                })
                .await;
            came.borrow_mut()[at].get_or_insert(None);
            ended.err()
        }
    }))
    .await;
    let v = shelves().unwrap_or(Ok(Value::Null))?;
    if let (true, Some(e)) = (v.as_array().is_none_or(Vec::is_empty), failures.into_iter().flatten().next()) {
        return Err(net_error(e));
    }
    Ok(v)
}

/// The All page's shelves of `pages` ([`library_page`]).
fn library_shelves(client: &std::sync::Arc<Client>, pages: Vec<Page>, sort: nori_core::browse::LibrarySort, reversed: bool, seed: u64) -> Result<Value, JsValue> {
    use nori_core::overview::LibraryShelfItems;
    let core = client.core();
    let shelves = client.clone().library_overview(pages, sort, reversed, seed).map_err(|e| error(e.to_string()))?;
    let shelves: Vec<Value> = shelves
        .iter()
        .map(|s| {
            let (kind, items) = match &s.items {
                LibraryShelfItems::Playlists { v } => ("playlists", playlists(client, v)),
                LibraryShelfItems::Albums { v } => ("albums", albums(core, v)),
                LibraryShelfItems::Artists { v } => ("artists", artists(core, v)),
                LibraryShelfItems::Songs { v } => ("songs", songs(core, v)),
                LibraryShelfItems::Genres { v } => ("genres", Value::from(genre_tiles(core, v))),
                LibraryShelfItems::Decades { v } => ("decades", Value::from(decade_values(v))),
            };
            let covers: Vec<Vec<String>> = s.covers.iter().map(|m| m.iter().map(|c| cover(core, c, 300)).collect()).collect();
            json!({ "section": format!("{:?}", s.section), "kind": kind, "items": items, "covers": covers })
        })
        .collect();
    Ok(Value::from(shelves))
}

/// A name the page knows each listening stats choice by.
fn named<T: Copy + std::fmt::Debug, const N: usize>(all: [T; N], name: &str) -> Option<T> {
    all.into_iter().find(|x| format!("{x:?}") == name)
}

/// The listening stats' choices, as the page offers them: how far back and whose plays, in order, and the
/// period they open on.
pub fn stats_choices() -> Value {
    use nori_core::browse::{StatsPeriod, StatsSource};
    let names = |v: Vec<String>| Value::from(v);
    json!({
        "periods": names(StatsPeriod::ALL.iter().map(|p| format!("{p:?}")).collect()),
        "sources": names(StatsSource::ALL.iter().map(|s| format!("{s:?}")).collect()),
        "opened": format!("{:?}", StatsPeriod::OPENED),
    })
}

/// The listening stats of `source`'s plays in `period` (names from [`stats_choices`]), the server's charted
/// at `tz_offset_ms`; with `sync`, the server account's new plays are asked for first, and how that went
/// comes as `server`.
pub async fn stats(client: &Client, period: &str, source: &str, sync: bool, tz_offset_ms: i32) -> Result<Value, String> {
    use nori_core::browse::{StatsPeriod, StatsSource};
    let period = named(StatsPeriod::ALL, period).ok_or("no such period")?;
    let source = named(StatsSource::ALL, source).ok_or("no such source")?;
    let core = client.core();
    let p = client.listening_stats(period, source, tz_offset_ms, sync).await.map_err(|e| e.to_string())?;
    let server = p.server.map(|s| format!("{s:?}"));
    let art = |c: &Option<String>| c.as_deref().map(|c| cover(core, c, 96));
    let entries = |v: &[nori_core::TopEntry]| v.iter().map(|e| json!({ "id": e.id, "source": e.source, "name": e.name, "plays": e.plays, "listenedMs": e.listened_ms, "cover": art(&e.cover_art) })).collect::<Vec<_>>();
    let st = &p.stats;
    Ok(json!({
        "source": format!("{:?}", p.source),
        "server": server,
        "dated": p.dated,
        "plays": st.plays,
        "listenedMs": st.listened_ms,
        "tiles": p.tiles.iter().map(|t| json!({ "kind": format!("{:?}", t.kind), "value": t.value })).collect::<Vec<_>>(),
        "hours": p.hours,
        "busiestHour": p.busiest_hour,
        "busiestWeekday": p.busiest_weekday,
        "songs": st.top_songs.iter().map(|t| json!({ "song": song(core, &t.song), "plays": t.plays })).collect::<Vec<_>>(),
        "artists": entries(&st.top_artists),
        "albums": entries(&st.top_albums),
        "genres": entries(&st.top_genres),
    }))
}
