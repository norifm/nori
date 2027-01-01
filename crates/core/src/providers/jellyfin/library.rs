//! Music libraries, server playlists and song metadata from Jellyfin.

mod query;
mod records;
mod sync;

use std::collections::BTreeMap;
use nori_jellyfin::{Item, Items};
use futures_util::future::try_join4;
use super::{segment, Jellyfin};
use crate::browse::AlbumSort;
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::providers::Answer;
use crate::search::SearchKind;
use crate::transport::NetError;
use crate::{AlbumDetail, ArtistDetail, ArtistInfo, Directory, Genre, MusicFolder, Playlist, PlaylistDetail, SearchResult, Song, Starred};
use crate::order::Arrange;
use query::Query;
use records::{album, artist, playlist, song};

fn invalid(reason: &str) -> NetError {
    NetError::Parse { reason: reason.into() }
}

/// Playlists have no table in the offline index. Keep their lists and
/// ordered entries in the same disk cache the core reads after a restart.
/// Favorites and lyrics are also available there without contacting the server.
fn stored(data: impl serde::Serialize) -> NetResult<Option<Answer>> {
    Ok(Some(Answer::Raw(crate::db::pack(&data)?)))
}

/// What [`stored`] kept. Earlier betas kept JSON, which starts unlike any packed list or record.
fn unstored<T: serde::de::DeserializeOwned>(raw: &[u8]) -> NetResult<T> {
    if matches!(raw.first(), Some(b'[' | b'{')) {
        return serde_json::from_slice(raw).map_err(|e| invalid(&e.to_string()));
    }
    nori_pack::from_slice(raw).map_err(|e| invalid(&e.to_string()))
}

pub(super) fn parse(read: &Read, raw: &[u8]) -> NetResult<Page> {
    Ok(match read {
        Read::PlaylistList => Page::Playlists { v: unstored(raw)? },
        Read::PlaylistById { id } => {
            let (playlist, songs): (Playlist, Vec<Song>) = unstored(raw)?;
            if playlist.id != *id {
                return Err(invalid("unexpected playlist"));
            }
            Page::PlaylistPage { v: PlaylistDetail::new(playlist, songs) }
        }
        Read::LyricsBySong { .. } => Page::LyricsPage { v: unstored(raw)? },
        Read::StarredItems => {
            let (artists, albums, songs, playlists) = unstored(raw)?;
            Page::StarredPage { v: Starred::new(artists, albums, songs).with_playlists(playlists) }
        }
        _ => return Err(invalid("unexpected Jellyfin page")),
    })
}

fn album_list(kind: AlbumSort, genre: Option<String>) -> Query {
    use AlbumSort::*;
    let q = Query::albums();
    let q = match kind {
        Newest => q.order("DateCreated", true),
        Recent => q.order("DatePlayed", true),
        Frequent => q.order("PlayCount", true),
        Random => q.order("Random", false),
        ByName | ByGenre => q,
        ByArtist | ArtistRows => q.order("AlbumArtist", false),
        ByYear => q.order("ProductionYear", true),
        NewReleases => q.order("PremiereDate", true).with("maxPremiereDate", nori_library::smart::iso_from_ms(crate::db::now_ms())),
        Starred => q.with("isFavorite", "true"),
    };
    if let Some(genre) = genre { q.with("genres", genre) } else { q }
}

fn genres(items: Vec<Item>) -> Vec<Genre> {
    let mut genres = BTreeMap::<String, Genre>::new();
    for i in items {
        let n = genres.entry(i.name.clone()).or_insert_with(|| Genre { name: i.name, ..Default::default() });
        n.album_count = n.album_count.saturating_add(i.album_count.unwrap_or_default());
        n.song_count = n.song_count.saturating_add(i.song_count.unwrap_or_default());
    }
    let mut genres: Vec<_> = genres.into_values().collect();
    genres.arrange_by_key(|g| std::cmp::Reverse(g.song_count));
    genres
}

/// Similar and InstantMix don't take a parent. Once the listener picks
/// specific libraries, only suggest items in their completed index.
fn suggestions(client: &Client, kind: crate::db::ItemKind, items: Vec<Item>) -> NetResult<Vec<Item>> {
    if client.profile.read().music_folder_ids.is_empty() {
        return Ok(items);
    }
    if !client.index_current() {
        return Ok(Vec::new());
    }
    let db = client.core.db.lock();
    let mut query = db.prepare_cached("SELECT 1 FROM items WHERE server=sid() AND kind=?1 AND id=?2")?;
    let mut available = Vec::new();
    for item in items {
        if query.exists(rusqlite::params![kind, item.id])? {
            available.push(item);
        }
    }
    Ok(available)
}

impl Jellyfin {
    async fn item(&self, client: &Client, id: &str) -> NetResult<Item> {
        let item: Item = self.get(client, &format!("Items/{}", segment(id)), &[("userId", self.user_id()?)]).await?;
        if item.id != id {
            return Err(invalid("unexpected Jellyfin item"));
        }
        Ok(item)
    }

    async fn music(&self, client: &Client, query: Query, offset: i32, count: i32) -> NetResult<Vec<Item>> {
        if count <= 0 {
            return Ok(Vec::new());
        }
        let folders = self.selected(client, false).await?;
        self.list(client, query, folders.iter().map(|f| Some(f.id.as_str())), offset, count).await
    }

    async fn playlists(&self, client: &Client, query: Query, offset: i32, count: i32) -> NetResult<Vec<Playlist>> {
        let items = self.list(client, query, std::iter::once(None), offset, count).await?;
        Ok(items.into_iter().map(playlist).collect())
    }

    pub(super) async fn recent_tracks(&self, client: &Client) -> NetResult<Option<Vec<Song>>> {
        // Jellyfin gives the last play per track. A lifetime PlayCount can't
        // tell us how many repeats belong in this recent snapshot.
        let query = Query::songs().with("isPlayed", "true").order("DatePlayed", true);
        Ok(Some(self.music(client, query, 0, 100).await?.into_iter().map(song).collect()))
    }

    pub(super) async fn playlist_items(&self, client: &Client, id: &str) -> NetResult<Vec<Item>> {
        self.unscoped(client, Query::entries(&format!("Playlists/{}/Items", segment(id)))).await
    }

    async fn album_songs(&self, client: &Client, id: &str) -> NetResult<Vec<Song>> {
        let query = Query::songs().with("parentId", id).order("ParentIndexNumber,IndexNumber,SortName", false);
        Ok(self.unscoped(client, query).await?.into_iter().map(song).collect())
    }

    async fn search(&self, client: &Client, query: &str, offset: i32, counts: [i32; 4]) -> NetResult<Page> {
        let find = |q: Query| q.with("searchTerm", query);
        let [songs, albums, artists, playlists] = counts;
        let (songs, albums, artists, playlists) = try_join4(
            self.music(client, find(Query::songs()), offset, songs),
            self.music(client, find(Query::albums()), offset, albums),
            self.music(client, find(Query::artists()), offset, artists),
            self.playlists(client, find(Query::playlists()), offset, playlists),
        ).await?;
        Ok(Page::Found { v: SearchResult {
            songs: songs.into_iter().map(song).collect(),
            albums: albums.into_iter().map(album).collect(),
            artists: artists.into_iter().map(artist).collect(),
            playlists,
        } })
    }

    pub(super) async fn library_read(&self, client: &Client, read: Read) -> NetResult<Option<Answer>> {
        let page = match read {
            Read::MusicFolders => Page::Folders { v: self.music_folders(client, true).await? },
            Read::FolderIndex => {
                let v = self.selected(client, false).await?.into_iter().map(|f| crate::Artist { name: f.name, id: f.id, ..Default::default() }).collect();
                Page::Artists { v }
            }
            Read::FolderById { id } => {
                let name = self.item(client, &id).await?.name;
                let mut v = Directory { id, name, ..Default::default() };
                for i in self.unscoped(client, Query::children(&v.id)).await? {
                    if i.kind == "Audio" {
                        v.songs.push(song(i));
                    } else if i.is_folder == Some(true) {
                        v.folders.push(crate::Artist { album_count: None, ..artist(i) });
                    }
                }
                Page::DirectoryPage { v }
            }
            Read::ArtistIndex => Page::Artists { v: self.music(client, Query::artists(), 0, i32::MAX).await?.into_iter().map(artist).collect() },
            Read::ArtistById { id } => {
                let artist = artist(self.item(client, &id).await?);
                let q = Query::albums().with("artistIds", id).order("PremiereDate", true);
                let albums = self.music(client, q, 0, i32::MAX).await?.into_iter().map(album).collect();
                Page::ArtistPage { v: ArtistDetail::new(artist, albums, Vec::new()) }
            }
            Read::ArtistAbout { ref id } | Read::SimilarArtists { ref id } => {
                let mut v = ArtistInfo::default();
                if matches!(read, Read::ArtistAbout { .. }) {
                    let i = self.item(client, id).await?;
                    v.biography = i.overview;
                    v.music_brainz_id = i.provider_ids.and_then(|ids| ids.music_brainz_artist);
                }
                let params = [("userId", self.user_id()?), ("limit", "100".into()), ("fields", query::ARTIST.into())];
                let items: Items = self.get(client, &format!("Artists/{}/Similar", segment(id)), &params).await?;
                let artists = suggestions(client, crate::db::ItemKind::Artist, items.items)?;
                v.similar = artists.into_iter().filter(|i| i.kind == "MusicArtist" && i.id != *id).map(artist).collect();
                Page::About { v }
            }
            Read::TopSongs { id, name } => {
                let q = Query::songs().order("PlayCount", true);
                let q = if let Some(id) = id { q.with("artistIds", id) } else { q.with("artists", name) };
                Page::Songs { v: self.music(client, q, 0, 20).await?.into_iter().map(song).collect() }
            }
            Read::AlbumList { kind, genre, size, offset } => {
                let v = self.music(client, album_list(kind, genre), offset, size).await?.into_iter().map(album).collect();
                Page::Albums { v }
            }
            Read::AlbumsByYear { from, to, size, offset } => {
                let mut q = Query::albums().order("ProductionYear", from > to);
                if from > 0 && to > 0 {
                    q = q.with("minPremiereDate", format!("{:04}-01-01", from.min(to))).with("maxPremiereDate", format!("{:04}-12-31", from.max(to)));
                }
                Page::Albums { v: self.music(client, q, offset, size).await?.into_iter().map(album).collect() }
            }
            Read::FavouriteAlbums { .. } | Read::StarredAlbums => {
                let count = if let Read::FavouriteAlbums { size } = read { size } else { i32::MAX };
                let q = album_list(AlbumSort::Starred, None);
                Page::Albums { v: self.music(client, q, 0, count).await?.into_iter().map(album).collect() }
            }
            Read::AlbumById { id } => {
                let mut album = album(self.item(client, &id).await?);
                let songs = self.album_songs(client, &id).await?;
                album.song_count = songs.len() as u32;
                Page::AlbumPage { v: AlbumDetail::new(album, songs, Vec::new()) }
            }
            Read::AlbumSongs { id } => Page::Songs { v: self.album_songs(client, &id).await? },
            Read::SongById { id } => {
                let item = self.item(client, &id).await?;
                Page::OneSong { v: (item.kind == "Audio").then(|| song(item)) }
            }
            Read::SongPage { offset, count } => {
                let songs = self.music(client, Query::songs(), offset, count).await?.into_iter().map(song).collect();
                Page::Found { v: SearchResult { songs, ..Default::default() } }
            }
            Read::RandomSongs { size, genre } => {
                let q = Query::songs().order("Random", false);
                let q = if let Some(g) = genre { q.with("genres", g) } else { q };
                Page::Songs { v: self.music(client, q, 0, size).await?.into_iter().map(song).collect() }
            }
            Read::SongsByGenre { genre, count, offset } => {
                let v = self.music(client, Query::songs().with("genres", genre), offset, count).await?.into_iter().map(song).collect();
                Page::Songs { v }
            }
            Read::SimilarSongs { id, count } | Read::SimilarToArtist { id, count } => {
                let params = [("userId", self.user_id()?), ("limit", count.max(0).saturating_add(1).to_string()), ("fields", query::AUDIO.into())];
                let items: Items = self.get(client, &format!("Items/{}/InstantMix", segment(&id)), &params).await?;
                let songs = suggestions(client, crate::db::ItemKind::Song, items.items)?;
                let v = songs.into_iter().filter(|i| i.kind == "Audio" && i.id != id).take(count.max(0) as usize).map(song).collect();
                Page::Songs { v }
            }
            Read::GenreList => Page::Genres { v: genres(self.music(client, Query::genres(), 0, i32::MAX).await?) },
            Read::Search { query, songs, albums, artists } => self.search(client, &query, 0, [songs, albums, artists, albums]).await?,
            Read::SearchMore { query, kind, offset, count } => {
                let counts = match kind {
                    SearchKind::Songs => [count, 0, 0, 0],
                    SearchKind::Albums => [0, count, 0, 0],
                    SearchKind::Artists => [0, 0, count, 0],
                    SearchKind::Playlists => [0, 0, 0, count],
                };
                self.search(client, &query, offset, counts).await?
            }
            Read::StarredItems => {
                let favorites = |q: Query| self.music(client, q.with("isFavorite", "true"), 0, i32::MAX);
                let (artists, albums, songs, playlists) = try_join4(
                    favorites(Query::artists()), favorites(Query::albums()), favorites(Query::songs()),
                    self.playlists(client, Query::playlists().with("isFavorite", "true"), 0, i32::MAX),
                ).await?;
                // Jellyfin 10.11 can return stale UserData on the artists it just filtered by favorite.
                let artists: Vec<_> = artists.into_iter().map(|i| crate::Artist { starred: true, ..artist(i) }).collect();
                let albums: Vec<_> = albums.into_iter().map(album).collect();
                let songs: Vec<_> = songs.into_iter().map(song).collect();
                return stored((artists, albums, songs, playlists));
            }
            Read::PlaylistList => return stored(self.playlists(client, Query::playlists(), 0, i32::MAX).await?),
            Read::PlaylistById { ref id } | Read::PlaylistSongs { ref id } => {
                let items = self.playlist_items(client, id).await?;
                let mixed = items.iter().any(|i| i.kind != "Audio");
                let songs: Vec<_> = items.into_iter().filter(|i| i.kind == "Audio").map(song).collect();
                if matches!(read, Read::PlaylistById { .. }) {
                    let mut list = playlist(self.item(client, id).await?);
                    if mixed {
                        list.read_only = Some(true);
                    }
                    list.song_count = Some(songs.len() as u32);
                    list.duration = songs.iter().fold(0u32, |t, s| t.saturating_add(s.duration));
                    return stored((list, songs));
                }
                Page::Songs { v: songs }
            }
            Read::LyricsBySong { song_id } => {
                let path = format!("Audio/{}/Lyrics", segment(&song_id));
                return stored(match self.get(client, &path, &[]).await {
                    Ok(dto) => records::lyrics(dto),
                    Err(NetError::Http { status: 404 }) => crate::Lyrics::default(),
                    Err(e) => return Err(e),
                });
            }
            Read::Ping | Read::NowPlaying { .. } | Read::PullQueue | Read::RadioList | Read::ShareLink { .. }
            | Read::HomeFeed | Read::OverviewFavorites { .. } | Read::OverviewArtists { .. } => return Ok(None),
        };
        Ok(Some(Answer::Page(Box::new(page))))
    }
}

#[cfg(test)]
mod tests;
