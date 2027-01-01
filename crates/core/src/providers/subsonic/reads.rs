//! Each read as a Subsonic request, and the page its answer makes.

use super::wire;
use crate::browse::AlbumSort;
use crate::cache_policy::{this_year, Page, Read};
use crate::client::{Client, NetResult};

/// An endpoint and its parameters.
type Request = (&'static str, Vec<(String, String)>);

/// The request `read` makes; None for a read a server has no answer for.
pub(super) fn request(read: &Read) -> Option<Request> {
    let id = |id: &str| vec![("id".into(), id.to_string())];
    let by_year = |from: i32, to: i32, size: i32, offset: i32| {
        let p = vec![("type".into(), "byYear".into()), ("fromYear".into(), from.to_string()), ("toYear".into(), to.to_string()), ("size".into(), size.to_string()), ("offset".into(), offset.to_string())];
        ("getAlbumList2", p)
    };
    Some(match read {
        Read::AlbumList { kind: AlbumSort::ByYear | AlbumSort::NewReleases, size, offset, .. } => by_year(this_year(), 0, *size, *offset),
        Read::AlbumList { kind, size, offset, genre } => {
            let mut p = vec![("type".into(), kind.api().into()), ("size".into(), size.to_string()), ("offset".into(), offset.to_string())];
            if let Some(g) = genre {
                p.push(("genre".into(), g.clone()));
            }
            ("getAlbumList2", p)
        }
        Read::AlbumsByYear { from, to, size, offset } => by_year(*from, *to, *size, *offset),
        Read::FavouriteAlbums { size } => ("getAlbumList2", vec![("type".into(), "starred".into()), ("size".into(), size.to_string()), ("offset".into(), "0".into())]),
        Read::ArtistIndex => ("getArtists", vec![]),
        Read::AlbumById { id: i } | Read::AlbumSongs { id: i } => ("getAlbum", id(i)),
        Read::ArtistById { id: i } => ("getArtist", id(i)),
        Read::ArtistAbout { id: i } => ("getArtistInfo2", vec![("id".into(), i.clone()), ("count".into(), "10".into())]),
        // gonic's count bounds the names it looks for in the library, not those it finds.
        Read::SimilarArtists { id: i } => ("getArtistInfo2", vec![("id".into(), i.clone()), ("count".into(), "100".into())]),
        Read::TopSongs { name, .. } => ("getTopSongs", vec![("artist".into(), name.clone()), ("count".into(), "20".into())]),
        Read::PlaylistList => ("getPlaylists", vec![]),
        Read::PlaylistById { id: i } | Read::PlaylistSongs { id: i } => ("getPlaylist", id(i)),
        Read::StarredItems => ("getStarred2", vec![]),
        Read::GenreList => ("getGenres", vec![]),
        Read::RadioList => ("getInternetRadioStations", vec![]),
        Read::LyricsBySong { song_id } => ("getLyricsBySongId", vec![("id".into(), song_id.clone()), ("enhanced".into(), "true".into())]),
        Read::FolderIndex => ("getIndexes", vec![]),
        Read::FolderById { id: i } => ("getMusicDirectory", id(i)),
        Read::MusicFolders => ("getMusicFolders", vec![]),
        Read::Ping => ("ping", vec![]),
        Read::Search { query, songs, albums, artists } => (
            "search3",
            vec![("query".into(), query.clone()), ("songCount".into(), songs.to_string()), ("albumCount".into(), albums.to_string()), ("artistCount".into(), artists.to_string())],
        ),
        Read::SearchMore { query, kind, offset, count } => {
            use crate::search::SearchKind;
            let (count_key, offset_key) = match kind {
                SearchKind::Songs => ("songCount", "songOffset"),
                SearchKind::Albums => ("albumCount", "albumOffset"),
                SearchKind::Artists => ("artistCount", "artistOffset"),
                // Subsonic finds no playlists.
                SearchKind::Playlists => return None,
            };
            let mut p = vec![("query".into(), query.clone()), ("songCount".into(), "0".into()), ("albumCount".into(), "0".into()), ("artistCount".into(), "0".into())];
            p.retain(|(k, _)| k != count_key);
            p.extend([(count_key.into(), count.to_string()), (offset_key.into(), offset.to_string())]);
            ("search3", p)
        }
        Read::SongPage { offset, count } => (
            "search3",
            vec![("query".into(), String::new()), ("songCount".into(), count.to_string()), ("songOffset".into(), offset.to_string()), ("albumCount".into(), "0".into()), ("artistCount".into(), "0".into())],
        ),
        Read::RandomSongs { size, genre } => {
            let mut p = vec![("size".into(), size.to_string())];
            if let Some(g) = genre {
                p.push(("genre".into(), g.clone()));
            }
            ("getRandomSongs", p)
        }
        Read::SongsByGenre { genre, count, offset } => ("getSongsByGenre", vec![("genre".into(), genre.clone()), ("count".into(), count.to_string()), ("offset".into(), offset.to_string())]),
        // getSimilarSongs2 takes only an artist id (gonic holds to that); getSimilarSongs takes a song's.
        Read::SimilarSongs { id: i, count } => ("getSimilarSongs", vec![("id".into(), i.clone()), ("count".into(), count.to_string())]),
        Read::SimilarToArtist { id: i, count } => ("getSimilarSongs2", vec![("id".into(), i.clone()), ("count".into(), count.to_string())]),
        Read::SongById { id: i } => ("getSong", id(i)),
        Read::NowPlaying { id: i } => ("scrobble", vec![("id".into(), i.clone()), ("submission".into(), "false".into())]),
        Read::ShareLink { id: i, expires, downloadable, .. } => ("createShare", vec![("id".into(), i.clone()), ("expires".into(), expires.to_string()), ("downloadable".into(), downloadable.to_string())]),
        Read::PullQueue => ("getPlayQueue", vec![]),
        Read::HomeFeed | Read::OverviewFavorites { .. } | Read::OverviewArtists { .. } | Read::StarredAlbums => return None,
    })
}

/// The server's answer `body` to `read` as a page.
pub(super) fn page(client: &Client, read: &Read, body: &[u8]) -> NetResult<Page> {
    let r = wire::parse(body)?;
    client.core.heard_from_server(r.server());
    let page = wire::page(read, r)?;
    // Reject a different playlist before its rows can replace the requested page in the cache.
    if let (Read::PlaylistById { id }, Page::PlaylistPage { v }) = (read, &page) {
        if v.playlist.id != *id {
            return Err(crate::transport::NetError::Parse { reason: "the server returned a different playlist".into() });
        }
    }
    Ok(page)
}

/// The music folders `read`'s answer is limited to, as its parameters say them.
pub(super) fn scope(client: &Client, read: &Read) -> String {
    if client.profile.read().music_folder_ids.is_empty() { return String::new() }
    let Some((endpoint, _)) = request(read) else { return String::new() };
    client.scoped(endpoint, Vec::new()).into_iter().map(|(k, v)| format!("&{k}={v}")).collect()
}
