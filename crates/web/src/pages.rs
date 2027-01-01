//! What the page asks to read, as the core's reads, and the records it draws.

use nori_core::browse::{AlbumSort, LibraryFilter, ScopeSummary};
use nori_core::cache_policy::{Page, Read};
use nori_core::client::{Client, Starrable};
use nori_core::{Album, Artist, Core, Song};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use wasm_bindgen::JsValue;

use crate::{error, net_error, packed, send_bytes};

/// A page's read, as the page names it.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Ask {
    /// `sort` as the server calls it (`newest`, `alphabeticalByName`, ...); with `favorites` the starred
    /// albums only, all in one answer. A non-empty `filter` queries the offline index (`Core::albums_filtered`).
    Albums(Grid),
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

/// The seals of `items` (`[{ id, source, record }]`) of `what` as the core has them now
/// (`Core::seals`): `[bool]`, in their order.
pub fn seals(client: &Client, what: &str, items: &[u8]) -> Result<Vec<u8>, JsValue> {
    let kind = starrable(what)?;
    let items: Vec<SealOf> = nori_pack::from_slice(items).map_err(error)?;
    let asks = items.into_iter().map(|i| nori_core::stars::SealAsk { key: nori_core::ItemKey { source: i.source, id: i.id }, record: i.record }).collect();
    Ok(client.core().seals(kind, asks).into_iter().map(u8::from).collect())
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
    let core = client.core();
    let mut found = json!({ "few": few(&v.songs) });
    found["artists"] = artists(core, &v.artists);
    found["albums"] = albums(core, &v.albums);
    found["songs"] = songs(core, &v.songs);
    found["playlists"] = playlists(client, &v.playlists);
    found
}

/// Home's feed for the page: `{ shelves, places }`, `shelves` each its `title` and items (`found`) and
/// `places` the order they show in among the library's rows, `["row" | "feed", at]`.
pub async fn home_feed(client: &std::sync::Arc<Client>, shown: js_sys::Function) -> Result<Vec<u8>, JsValue> {
    use nori_core::home::HomePlace;
    let rows = vec![None; client.home_rows().len()];
    let core = client.core();
    client.clone().home_feed_each(|feed| {
        let places = nori_core::home::home_woven(&rows, feed).into_iter().map(|p| match p {
            HomePlace::Row { at } => ("row", at),
            HomePlace::Feed { at } => ("feed", at),
        }).collect::<Vec<_>>();
        #[derive(Serialize)]
        struct Shelf<'a> {
            title: &'a str,
            few: u32,
            songs: Rows<'a>,
            artists: Value,
            albums: Value,
            playlists: Value,
        }
        #[derive(Serialize)]
        struct Feed<'a> {
            places: Vec<(&'static str, u32)>,
            shelves: Vec<Shelf<'a>>,
        }
        let shelves = feed.iter().map(|f| Shelf {
            title: &f.title, few: few(&f.songs), songs: Rows(core, &f.songs),
            artists: artists(core, &f.artists), albums: albums(core, &f.albums), playlists: playlists(client, &f.playlists),
        }).collect();
        send_bytes(&shown, &packed(&Feed { places, shelves }));
    }).await.map_err(net_error)?;
    Ok(Vec::new())
}

/// The box and results page share one answer, layout, preview and set of controls.
pub fn search_view(client: &Client, view: nori_core::search::SearchView) -> Vec<u8> {
    use nori_core::search::SearchShown;
    let state = match &view.answer {
        SearchShown::Blank => "blank",
        SearchShown::Asking { .. } => "asking",
        SearchShown::Failed { .. } => "failed",
        SearchShown::Found { .. } => "found",
        SearchShown::NothingFound => "nothing",
    };
    let fallback = match &view.answer {
        SearchShown::Failed { error, .. } => Some(error.as_ref().map(ToString::to_string).unwrap_or_default()),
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
    let mut v = found(client, view.answer.into_result().unwrap_or_default());
    v["groups"] = view.groups.into_iter().map(group).collect();
    v["preview"] = json!(nori_core::search::search_preview(&view.layout));
    v["state"] = state.into();
    v["query"] = view.query.into();
    v["layout"] = json!(view.layout);
    v["kinds"] = json!(view.kinds);
    v["kind"] = json!(view.kind);
    v["moreToLoad"] = json!(view.more_to_load);
    v["loadingMore"] = json!(view.loading_more);
    v["libraryOnly"] = view.library_only.into();
    v["libraryOffered"] = view.library_offered.into();
    v["fallback"] = fallback.into();
    packed(&v)
}

/// Forward distinct partial pages. An empty answer tells the browser to keep the last one.
pub async fn read(client: &std::sync::Arc<Client>, ask: &[u8], shown: Option<&js_sys::Function>) -> Result<Vec<u8>, JsValue> {
    let ask = nori_pack::from_slice(ask).map_err(error)?;
    let mut last = Vec::new();
    let answer = read_page(client, ask, &mut |bytes| {
        if bytes != last {
            if let Some(show) = shown {
                crate::send_bytes(show, &bytes);
            }
            last = bytes;
        }
    }).await?;
    Ok(match answer {
        Some(bytes) if bytes != last => bytes,
        _ if last.is_empty() => packed(&()),
        _ if shown.is_some() => Vec::new(),
        _ => last,
    })
}

/// Albums asked per page of the album grid, as the desktop's.
const GRID_PAGE: u32 = 500;

pub async fn album_page(client: &Client, sort: String, reversed: bool, favorites: bool, offset: u32, filter: LibraryFilter, shown: &mut dyn FnMut(&Value)) -> Result<(Value, Option<u32>), JsValue> {
    let grid = Grid { sort, reversed, favorites, size: GRID_PAGE, offset, filter };
    grid.read(client, shown).await
}

#[derive(Deserialize)]
struct Grid {
    sort: String,
    #[serde(default)]
    reversed: bool,
    #[serde(default)]
    favorites: bool,
    size: u32,
    offset: u32,
    #[serde(default)]
    filter: LibraryFilter,
}

impl Grid {
    async fn read(self, client: &Client, shown: &mut dyn FnMut(&Value)) -> Result<(Value, Option<u32>), JsValue> {
        let sort = AlbumSort::of_name(&self.sort).ok_or_else(|| error(format!("no album order {}", self.sort)))?;
        let order = nori_core::browse::AlbumOrder { sort, reversed: self.reversed };
        let whole = self.favorites && self.filter.is_empty();
        let (mut last, mut count) = (Value::Null, 0);
        client
            .read_album_grid(order, self.favorites, self.filter, self.offset, self.size, |p| {
                let Page::Albums { v } = p else { return };
                count = v.len() as u32;
                last["albums"] = albums(client.core(), &v);
                shown(&last);
            })
            .await
            .map_err(net_error)?;
        let next = nori_core::browse::next_album_page(sort, whole, self.offset, self.size, count);
        Ok((last, next))
    }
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

/// A shelf on Home, or the full row from `offset`. Only the continuation flag follows the last page.
pub async fn home_row_page(client: &Client, row: nori_core::settings::HomeRow, offset: Option<u32>, mut shown: impl FnMut(&[u8])) -> Result<Option<bool>, JsValue> {
    use nori_core::home::{HomeRowRead, ShelfItems};
    let mut last = Vec::new();
    let mut more = None;
    let mode = if offset.is_some() { HomeRowRead::Online } else { HomeRowRead::Shelf };
    client
        .read_home_row(row, offset.unwrap_or_default(), mode, |items, next| {
            let bytes = match items {
                ShelfItems::Albums { v } => packed(&field("albums", albums(client.core(), &v))),
                ShelfItems::Playlists { v } => packed(&field("playlists", playlists(client, &v))),
                ShelfItems::Songs { v } => with_songs(client.core(), &v, json!({})),
            };
            if bytes != last {
                shown(&bytes);
                last = bytes;
            }
            more = Some(next.is_some());
        })
        .await
        .map_err(net_error)?;
    Ok(more)
}

/// None means the last streamed page is also the answer.
async fn read_page(client: &std::sync::Arc<Client>, ask: Ask, show: &mut dyn FnMut(Vec<u8>)) -> Result<Option<Vec<u8>>, JsValue> {
    let core = client.core();
    let mut each = |p| show(page(client, p));
    match ask {
        Ask::Albums(grid) => {
            let (mut v, next) = grid.read(client, &mut |v| show(packed(v))).await?;
            if !v.is_null() {
                v["next"] = next.into();
            }
            return Ok(Some(packed(&v)));
        }
        Ask::Genre { name, songs } => {
            let (summary, listed) = scope_summary(core, nori_core::browse::genre_scope(name.clone()), songs)?;
            let v = if listed { client.genre_songs(name.clone()).await.map_err(net_error)? } else { Vec::new() };
            return Ok(Some(scope_page(core, &v, nori_core::browse::genre_scope(name), summary)));
        }
        Ask::Decade { start, songs } => {
            let (summary, listed) = scope_summary(core, nori_core::browse::decade_scope(start), songs)?;
            let v = if listed { core.decade_songs(start).map_err(|e| net_error(e.into()))? } else { Vec::new() };
            return Ok(Some(scope_page(core, &v, nori_core::browse::decade_scope(start), summary)));
        }
        Ask::Songs { sort, reversed, favorites, filter, offset, scope } => {
            let Some(scope) = scope else {
                let p = client.songs_listed_filtered(sort, reversed, favorites, filter, offset).await.map_err(net_error)?;
                return Ok(Some(with_songs(core, &p.songs, json!({ "exhausted": p.exhausted }))));
            };
            // A genre's or a decade's page lists all its songs, as it did before it had views, so Find and Play
            // reach every one: read at once from the index, and without one its pages read on to the last.
            let filter = nori_core::browse::scoped(scope, filter);
            if core.rules().indexed && offset == 0 {
                let all = core.songs_filtered_whole(&sort, reversed, favorites, &filter).map_err(|e| net_error(e.into()))?;
                return Ok(Some(with_songs(core, &all, json!({ "exhausted": true }))));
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
            return Ok(Some(with_songs(core, &all, json!({ "exhausted": true }))));
        }
        Ask::History { after } => {
            let after = after.map(|a| nori_core::browse::HistoryAfter { started_ms: a.started_ms, row: a.row });
            let p = core.history_page(after).map_err(|e| net_error(e.into()))?;
            let next = p.next.map(|n| HistoryPlace { started_ms: n.started_ms, row: n.row });
            let played: Vec<_> = p.entries.iter().map(|e| PlayedRow { song: SongRow(core, &e.song), started_ms: e.started_ms }).collect();
            return Ok(Some(sheet(json!({ "next": next }), played)));
        }
        Ask::Browse => {
            let tiles = core.genre_tiles(nori_core::browse::search_genres_shown()).map_err(|e| net_error(e.into()))?;
            return Ok(Some(packed(&json!({ "genres": genre_tiles(core, &tiles), "decades": decades(core)? }))));
        }
        Ask::Decades { sort, reversed } => {
            use nori_core::browse::{sort_decades, DecadeSort};
            let sort = sort.as_deref().and_then(DecadeSort::of_name).unwrap_or(DecadeSort::Decade);
            let all = core.browse_decades().map_err(|e| net_error(e.into()))?;
            return Ok(Some(packed(&json!({ "decades": decade_values(&sort_decades(all, sort, reversed)) }))));
        }
        Ask::Folders => client.read_each(Read::FolderIndex, |p| {
            if let Page::Artists { v: mut folders } = p {
                nori_core::pages::order_folders(&mut folders, false);
                show(packed(&field("folders", folders.iter().map(folder).collect())));
            }
        }).await,
        Ask::Folder { id, source } => client.clone().read_each_in(source, Read::FolderById { id }, each).await,
        Ask::FolderAhead { id, source } => {
            let dir = client.clone().folder_ahead(source, id).await.map_err(net_error)?;
            return Ok(dir.map(|v| page(client, Page::DirectoryPage { v })));
        }
        Ask::Genres { sort, reversed } => {
            let sort = sort.as_deref().and_then(nori_core::browse::GenreSort::of_name).unwrap_or(nori_core::browse::GenreSort::Songs);
            client.read_each(Read::GenreList, |p| {
                if let Page::Genres { v } = p {
                    let ordered = nori_core::browse::sort_genre_tiles(core.genres_listed(v), sort, reversed);
                    show(packed(&field("genres", Value::Array(genre_tiles(core, &ordered)))));
                }
            }).await
        }
        Ask::Artists { sort, reversed, scope } => {
            let sort = sort.as_deref().and_then(nori_core::browse::ArtistSort::of_name).unwrap_or(nori_core::browse::ArtistSort::ByName);
            let ordered = |v| core.artists_in_order(v, sort, reversed).map(|v| Page::Artists { v }).map_err(|e| error(e.to_string()));
            if let Some(scope) = scope {
                let artists = core.artists_in(scope).map_err(|e| error(e.to_string()))?;
                return Ok(Some(page(client, ordered(artists)?)));
            }
            let mut result = Ok(());
            client.read_each(Read::ArtistIndex, |p| {
                if let Page::Artists { v } = p {
                    result = ordered(v).map(&mut each);
                }
            }).await.map_err(net_error)?;
            result?;
            Ok(())
        }
        Ask::Playlists { sort, reversed } => {
            let sort = sort.as_deref().and_then(nori_core::browse::PlaylistSort::of_name).unwrap_or(nori_core::browse::PlaylistSort::ByName);
            let mut result = Ok(());
            client.read_each(Read::PlaylistList, |p| {
                if let Page::Playlists { v } = p {
                    result = core.playlists_in_order(v, sort, reversed).map(|v| each(Page::Playlists { v }));
                }
            }).await.map_err(net_error)?;
            result.map_err(|e| error(e.to_string()))?;
            Ok(())
        }
        Ask::Album { id, source } => client.clone().read_each_in(source, Read::AlbumById { id }, each).await,
        Ask::Artist { id, source } => client.clone().read_each_artist(source, id, each).await,
        Ask::ArtistAbout { id, source } => client.clone().read_each_in(source, Read::ArtistAbout { id }, each).await,
        Ask::Playlist { id, source, mixed } => {
            use nori_core::sources::PlaylistAt;
            let at = if mixed { PlaylistAt::Device } else { PlaylistAt::Source { source } };
            // A queue action can reach the worker after it has opened a different profile.
            let profile = core.session.settings.prefs(|p| p.active_server_id.clone());
            client.clone().read_each_playlist(id, at, |p| {
                let Page::PlaylistPage { v } = p else { return };
                let notes = core.session.settings.in_effect(|p| p.playlist_notes);
                show(with_songs(core, &v.songs, json!({
                    "playlist": playlist(client, &v.playlist), "m3u": nori_core::m3u::local_playlist_id(v.playlist.id),
                    "note": nori_core::pages::playlist_description(v.playlist.comment, notes), "profile": profile,
                    "seconds": v.seconds, "total": v.total, "filling": v.filling, "imported": v.imported,
                })));
            }).await
        }
        Ask::Library { sort, reversed, seed } => {
            let v = library_page(client, sort, reversed, seed, &mut |v| show(packed(v))).await?;
            return Ok(Some(packed(&v)));
        }
        Ask::Stations => client.read_each(Read::RadioList, each).await,
        Ask::Starred => client.read_each(Read::StarredItems, each).await,
    }.map_err(net_error)?;
    Ok(None)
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
pub async fn mixes(client: &Client, warm: bool, taste: bool, papers: &Papers) -> Vec<u8> {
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
    packed(&tiles)
}

/// Mix `id`'s page: its name, covers, songs as they play and their length; null for an id no mix has. As it
/// is stored it goes to `shown`, while the server is asked; empty at the end, as the last one shown stands.
pub async fn mix(client: &Client, id: String, mut shown: impl FnMut(&[u8])) -> Result<Vec<u8>, JsValue> {
    client.mix_each(id.clone(), || shown(&mix_now(client, id.clone()))).await.map_err(net_error)?;
    Ok(Vec::new())
}

fn mix_now(client: &Client, id: String) -> Vec<u8> {
    use nori_core::mixes::board::MixLookup;
    let core = client.core();
    match core.mix_page(id) {
        MixLookup::Ready { sheet } => with_songs(core, &sheet.songs, json!({
            "id": sheet.id, "name": format!("{:?}", sheet.name), "favourites": sheet.favourites, "refreshable": sheet.refreshable, "seconds": sheet.seconds,
            "covers": sheet.covers.iter().map(|c| cover(core, c, 300)).collect::<Vec<_>>(),
        })),
        MixLookup::NotDrawn | MixLookup::Unknown => packed(&()),
    }
}

/// A cover's address for `px` square; empty for a source the profile does not have.
pub fn cover(core: &Core, id: &str, px: u32) -> String {
    let address = core.cover_address_for(id, nori_core::covers::cover_rendition(px)).unwrap_or_default();
    // A station's tile has no address a browser could ask.
    nori_core::radio::station_tile_data(&address).unwrap_or(address)
}

/// `item` as MessagePack with its cover's address, its heart as this session marked it (`starred_in`), and beside it
/// its record's (`record`), which a list asks [`seals`] with once the marks moved.
fn with_cover<T: serde::Serialize>(core: &Core, item: &T, art: Option<&String>, source: Option<&str>, heart: (Starrable, &str, bool)) -> Value {
    let mut v = serde_json::to_value(item).unwrap_or(Value::Null);
    if let Value::Object(m) = &mut v {
        if let Some(art) = art {
            m.insert("cover".into(), Value::String(cover(core, art, 300)));
        }
        m.insert("starred".into(), Value::Bool(core.starred_from(source, heart.0, heart.1, heart.2)));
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

/// Write straight into the page or queue. Keep the listed star beside the live one.
pub struct SongRow<'a>(pub &'a Core, pub &'a Song);

impl Serialize for SongRow<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Row<'a> {
            #[serde(flatten)]
            song: &'a Song,
            key: std::borrow::Cow<'a, str>,
            record: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            cover: Option<String>,
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            station: bool,
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            unsealed: bool,
        }

        let Self(core, s) = *self;
        let mut song = std::borrow::Cow::Borrowed(s);
        let starred = core.starred_from(s.source.as_deref(), Starrable::Song, &s.id, s.starred);
        if starred != s.starred {
            song.to_mut().starred = starred;
        }
        Row {
            song: &song,
            key: nori_core::ItemKey::text_for(&s.id, s.source.as_deref()),
            record: s.starred,
            cover: s.cover_art.as_deref().map(|art| cover(core, art, 300)),
            station: nori_core::is_radio(&s.id),
            unsealed: !nori_core::song_starrable(&s.id),
        }.serialize(serializer)
    }
}

/// A song of the history, with when it was played.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlayedRow<'a> {
    #[serde(flatten)]
    song: SongRow<'a>,
    started_ms: i64,
}

pub fn song(core: &Core, s: &Song) -> Value {
    serde_json::to_value(SongRow(core, s)).expect("song row")
}

fn songs(core: &Core, v: &[Song]) -> Value {
    v.iter().map(|s| song(core, s)).collect()
}

/// Keep card attribution separate from the text a playlist page may show before its own read.
fn playlists(client: &Client, rows: &[nori_core::Playlist]) -> Value {
    let show = client.core().session.settings.in_effect(|p| p.playlist_notes);
    rows.iter().map(|p| {
        let mut row = playlist(client, p);
        if let Some(note) = nori_core::pages::playlist_header_note(p, show) {
            row["headerNote"] = Value::String(note);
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
        let record = p.starred == Some(true) && !core.starred_from(p.source.as_deref(), Starrable::Playlist, &p.id, false);
        m.insert("record".into(), Value::Bool(record));
    }
    v
}

/// A genre's or a decade's page: its songs `v`, the filter it locks on the Library's lists (`scope`), and
/// what it holds in the offline index (`Core::scope_summary`; null without one, the songs then shown alone):
/// how many albums, artists and songs, and its picture, its tile's mosaic on the All page.
fn scope_page(core: &Core, v: &[Song], scope: LibraryFilter, summary: Option<ScopeSummary>) -> Vec<u8> {
    let summary = summary.map(|s| json!({ "albums": s.albums, "artists": s.artists, "songs": s.songs, "seconds": s.seconds, "covers": s.covers.iter().map(|c| cover(core, c, 300)).collect::<Vec<_>>() }));
    with_songs(core, v, json!({ "scope": scope, "summary": summary }))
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

/// Move already rendered rows into a page. Putting a Value inside json! copies its entire tree.
fn field(name: &str, rows: Value) -> Value {
    let mut page = Value::Null;
    page[name] = rows;
    page
}

/// Songs as [`SongRow`]s.
pub struct Rows<'a>(pub &'a Core, pub &'a [Song]);
impl Serialize for Rows<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.1.iter().map(|s| SongRow(self.0, s)))
    }
}

/// Stream even a whole playlist into the final buffer, one row at a time.
fn with_songs(core: &Core, songs: &[Song], details: Value) -> Vec<u8> {
    sheet(details, Rows(core, songs))
}

fn sheet(details: Value, songs: impl Serialize) -> Vec<u8> {
    #[derive(Serialize)]
    struct Sheet<S> {
        #[serde(flatten)]
        details: Value,
        songs: S,
    }
    packed(&Sheet { details, songs })
}

/// A page as the web draws it.
fn page(client: &Client, p: Page) -> Vec<u8> {
    let core = client.core();
    packed(&match p {
        Page::Artists { v } => field("artists", artists(core, &v)),
        Page::AlbumPage { v } => return with_songs(core, &v.songs, json!({
            "album": album(core, &v.album), "seconds": v.seconds,
            "discs": v.discs.iter().map(|d| json!({ "disc": d.disc, "headed": d.headed, "title": d.title, "songs": d.songs, "lines": d.lines })).collect::<Value>(),
            "quality": v.songs.first().and_then(|s| nori_core::numbers::quality(&s.suffix, s.bit_depth, s.sampling_rate, s.bit_rate)),
        })),
        Page::ArtistPage { v } => {
            let mut details = json!({
                "artist": artist(core, &v.artist), "few": few(&v.songs),
                "picture": v.artist.cover_art.as_ref().map(|art| cover(core, art, 800)),
                "groups": v.groups.iter().map(|g| json!({ "kind": format!("{:?}", g.kind), "albums": g.albums })).collect::<Value>(),
                "releaseSongs": v.release_songs, "filling": v.filling,
            });
            details["albums"] = albums(core, &v.albums);
            return with_songs(core, &v.songs, details);
        }
        Page::Playlists { v } => field("playlists", playlists(client, &v)),
        Page::StarredPage { v } => {
            let mut details = field("artists", artists(core, &v.artists));
            details["albums"] = albums(core, &v.albums);
            details["playlists"] = playlists(client, &v.playlists);
            return with_songs(core, &v.songs, details);
        }
        Page::Stations { v } => field("stations", v.iter().map(|s| json!({ "id": s.id, "source": s.source, "name": s.name, "song": SongRow(core, &s.song()) })).collect()),
        Page::DirectoryPage { mut v } => {
            nori_core::pages::order_folders(&mut v.folders, false);
            let mut details = json!({ "id": v.id, "name": v.name, "items": v.item_count() });
            details["folders"] = v.folders.iter().map(folder).collect();
            return with_songs(core, &v.songs, details);
        }
        Page::About { v } => {
            let a = nori_core::pages::ArtistAbout::of(v);
            let mut about = json!({ "biography": a.biography, "lastFm": a.last_fm, "musicbrainz": a.musicbrainz });
            about["similar"] = artists(core, &a.similar);
            about
        }
        _ => Value::Null,
    })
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
            let mut shelf = json!({ "section": format!("{:?}", s.section), "kind": kind, "covers": covers });
            shelf["items"] = items;
            shelf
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
    json!({
        "periods": crate::names(StatsPeriod::ALL),
        "sources": crate::names(StatsSource::ALL),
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
        "songs": st.top_songs.iter().map(|t| json!({ "song": SongRow(core, &t.song), "plays": t.plays })).collect::<Vec<_>>(),
        "artists": entries(&st.top_artists),
        "albums": entries(&st.top_albums),
        "genres": entries(&st.top_genres),
    }))
}
