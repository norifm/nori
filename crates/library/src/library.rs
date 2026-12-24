//! Small decisions every client shares: the local day, the random-songs fallback of a mix, and what
//! resuming the server's queue plays.

use nori_model::{Album, Artist, ItemKey, Keyed, PlayQueue, Playlist, Song};

/// A kind of downloaded music on the Downloads page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum DownloadKind {
    Albums,
    Artists,
    Songs,
    Playlists,
}

/// The kinds in their chips' order on the Downloads page.
pub const DOWNLOAD_KINDS: [DownloadKind; 4] = [DownloadKind::Albums, DownloadKind::Artists, DownloadKind::Songs, DownloadKind::Playlists];

/// Finished downloads, grouped into albums, artists, loose songs, all songs and playlists, in
/// newest-download order.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DownloadedLibrary {
    pub albums: Vec<Album>,
    /// Artists with finished downloads, in newest-download order.
    pub artists: Vec<Artist>,
    /// Finished downloads without an album, in newest-download order (shown on All).
    pub songs: Vec<Song>,
    /// Every finished download, in newest-download order (shown on Songs).
    pub all_songs: Vec<Song>,
    /// Kept playlists (and device playlists) with finished downloads.
    pub playlists: Vec<Playlist>,
    /// The kinds of these there are any of ([`download_kinds`]).
    pub kinds: Vec<DownloadKind>,
}

/// The kinds `library` holds, in their chips' order.
pub fn download_kinds(library: &DownloadedLibrary) -> Vec<DownloadKind> {
    DOWNLOAD_KINDS
        .into_iter()
        .filter(|k| match k {
            DownloadKind::Albums => !library.albums.is_empty(),
            DownloadKind::Artists => !library.artists.is_empty(),
            DownloadKind::Songs => !library.all_songs.is_empty(),
            DownloadKind::Playlists => !library.playlists.is_empty(),
        })
        .collect()
}

/// An album of finished downloads and where its songs stand among them.
struct DownloadedAlbum {
    album: Album,
    songs: Vec<usize>,
}

pub fn downloaded_library(songs: Vec<Song>) -> DownloadedLibrary {
    downloaded_library_with_playlists(songs, Vec::new())
}

pub fn downloaded_library_with_playlists(all_songs: Vec<Song>, playlists: Vec<Playlist>) -> DownloadedLibrary {
    let artists = group_download_artists(&all_songs);
    let (albums, loose) = group_downloads(&all_songs);
    let songs = loose.into_iter().map(|at| all_songs[at].clone()).collect();
    let mut library = DownloadedLibrary { albums: albums.into_iter().map(|g| g.album).collect(), artists, songs, all_songs, playlists, kinds: Vec::new() };
    library.kinds = download_kinds(&library);
    library
}

pub fn downloaded_album(songs: Vec<Song>) -> Option<crate::pages::AlbumDetail> {
    let DownloadedAlbum { album, songs: at } = group_downloads(&songs).0.into_iter().next()?;
    let mut songs: Vec<Song> = at.into_iter().map(|at| songs[at].clone()).collect();
    songs.sort_by_key(|s| (s.disc_number, s.track));
    let mut detail = crate::pages::AlbumDetail::new(album, songs, Vec::new());
    detail.queue = crate::pages::PageQueue::of(nori_model::OriginKind::Downloads, &detail.album.id, detail.album.source.clone());
    Some(detail)
}

/// An artist's downloaded albums and downloaded songs, playable offline.
pub fn downloaded_artist(mut songs: Vec<Song>) -> Option<crate::pages::ArtistDetail> {
    let first = songs.first()?;
    let artist_id = first.artist_id.clone().unwrap_or_default();
    let artist_name = first.artist.clone();
    let source = first.source.clone();
    let cover_art = songs.iter().find_map(|s| s.cover_art.clone());
    let albums: Vec<Album> = group_downloads(&songs).0.into_iter().map(|g| g.album).collect();
    songs.sort_by(|a, b| a.album.cmp(&b.album).then_with(|| (a.disc_number, a.track).cmp(&(b.disc_number, b.track))).then_with(|| a.title.cmp(&b.title)));
    let artist = Artist {
        id: artist_id,
        name: artist_name,
        cover_art,
        album_count: (!albums.is_empty()).then_some(albums.len() as u32),
        source: source.clone(),
        ..Default::default()
    };
    let mut detail = crate::pages::ArtistDetail::new(artist, albums, songs);
    detail.queue = crate::pages::PageQueue::of(nori_model::OriginKind::Downloads, &detail.artist.id, source);
    Some(detail)
}

/// A playlist's downloaded songs, playable offline.
pub fn downloaded_playlist(mut playlist: Playlist, songs: Vec<Song>) -> Option<crate::pages::PlaylistDetail> {
    if songs.is_empty() {
        return None;
    }
    playlist.song_count = Some(songs.len() as u32);
    playlist.duration = songs.iter().fold(0, |n, s| s.duration.saturating_add(n));
    if playlist.cover_art.is_none() {
        playlist.cover_art = songs.iter().find_map(|s| s.cover_art.clone());
    }
    let source = playlist.source.clone();
    let mut detail = crate::pages::PlaylistDetail::new(playlist, songs);
    detail.downloaded = true;
    detail.queue = crate::pages::PageQueue::of(nori_model::OriginKind::Downloads, &detail.playlist.id, source);
    Some(detail)
}

fn group_download_artists(songs: &[Song]) -> Vec<Artist> {
    use std::borrow::Cow;
    let mut out: Vec<(Artist, std::collections::HashSet<&str>)> = Vec::new();
    let mut seen: std::collections::HashMap<(Option<&str>, bool, Cow<str>), usize> = std::collections::HashMap::new();
    for song in songs {
        let id = song.artist_id.as_deref().filter(|s| !s.is_empty());
        let name = song.artist.trim();
        if id.is_none() && name.is_empty() {
            continue;
        }
        let key = match id {
            Some(id) => (song.source.as_deref(), true, Cow::Borrowed(id)),
            None => (song.source.as_deref(), false, Cow::Owned(name.to_lowercase())),
        };
        let at = *seen.entry(key).or_insert_with(|| {
            out.push((
                Artist {
                    id: id.unwrap_or_default().to_string(),
                    name: if name.is_empty() { id.unwrap_or_default().to_string() } else { song.artist.clone() },
                    cover_art: song.cover_art.clone(),
                    source: song.source.clone(),
                    ..Default::default()
                },
                std::collections::HashSet::new(),
            ));
            out.len() - 1
        });
        let (artist, albums) = &mut out[at];
        if artist.cover_art.is_none() {
            artist.cover_art = song.cover_art.clone();
        }
        if let Some(album_id) = song.album_id.as_deref().filter(|s| !s.is_empty()) {
            albums.insert(album_id);
        }
    }
    out.into_iter()
        .map(|(mut a, albums)| {
            a.album_count = (!albums.is_empty()).then_some(albums.len() as u32);
            a
        })
        .collect()
}

/// `songs` by album, and where those without one stand, both in the songs' order.
fn group_downloads(songs: &[Song]) -> (Vec<DownloadedAlbum>, Vec<usize>) {
    let mut groups: Vec<DownloadedAlbum> = Vec::new();
    let mut loose = Vec::new();
    // By the album's source too: two sources may number different albums alike.
    let mut albums = std::collections::HashMap::<(Option<&str>, &str), usize>::new();
    for (i, song) in songs.iter().enumerate() {
        let Some(id) = song.album_id.as_deref().filter(|id| !id.is_empty()) else {
            loose.push(i);
            continue;
        };
        let at = *albums.entry((song.source.as_deref(), id)).or_insert_with(|| {
            groups.push(DownloadedAlbum {
                album: Album {
                    id: id.to_string(), source: song.source.clone(), name: song.album.clone(), artist: song.artist.clone(),
                    artist_id: song.artist_id.clone(), cover_art: song.cover_art.clone(), year: song.year,
                    subtitle: nori_model::lines::album_subtitle(&song.artist, song.year),
                    ..Default::default()
                },
                songs: Vec::new(),
            });
            groups.len() - 1
        });
        let group = &mut groups[at];
        group.album.song_count += 1;
        group.album.duration = group.album.duration.saturating_add(song.duration);
        if group.album.cover_art.is_none() {
            group.album.cover_art = song.cover_art.clone();
        }
        group.songs.push(i);
    }
    (groups, loose)
}

/// How many random songs stand in for a mix the index could not draw.
pub const MIX_FALLBACK_SONGS: i32 = 50;

/// Today in local time, as days since 1970: mixes are drawn per local day.
pub fn local_epoch_day() -> i64 {
    let now = nori_db::now_ms() / 1000;
    (now + local_offset_s(now)).div_euclid(86_400)
}

/// The local UTC offset at `at_s` (seconds since 1970), in seconds; 0 where the C library cannot say.
#[cfg_attr(not(unix), allow(unused_variables))]
pub fn local_offset_s(at_s: i64) -> i64 {
    #[cfg(unix)]
    unsafe {
        let t = at_s as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if !libc::localtime_r(&t, &mut tm).is_null() {
            return tm.tm_gmtoff as i64;
        }
    }
    0
}

/// The lyrics of nothing playing.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn lyrics_none() -> nori_model::Lyrics {
    nori_model::Lyrics::default()
}

/// Who left a queue on the server: nori on another device, or another app, by the name it gave.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum QueueBy {
    Nori,
    App { name: String },
}

/// The queue another device left on the server, offered here: `songs` from `index`, `position_ms` in.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct QueueOffer {
    pub by: QueueBy,
    pub songs: Vec<Song>,
    pub index: u32,
    pub position_ms: u64,
}

impl QueueOffer {
    /// Where the offered queue stands.
    pub fn place(&self) -> Option<QueuePlace> {
        place(&self.songs, self.index, self.position_ms)
    }
}

/// A song in a queue and how far into it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QueuePlace {
    pub song: String,
    pub position_ms: u64,
}

/// Where `songs` stand at `index`: the song by its key's text (its id for the profile's own).
fn place(songs: &[Song], index: u32, position_ms: u64) -> Option<QueuePlace> {
    songs.get(index as usize).map(|s| QueuePlace { song: s.key().text().into_owned(), position_ms })
}

/// The queue `saved` on the server by the app named `by`, offered to a device showing its song `here`
/// (or nothing) unless the offer does not stand ([`offer_stands`]), it stands where this device left it
/// (`ours`), or its song was offered before (`seen`), wherever it has got to since.
pub fn queue_offer(saved: PlayQueue, by: &str, here: Option<&ItemKey>, playing: bool, ours: Option<&QueuePlace>, seen: Option<&QueuePlace>) -> Option<QueueOffer> {
    let at = place(&saved.songs, saved.index, saved.position_ms)?;
    let offered = saved.songs.get(saved.index as usize)?.key();
    if !offer_stands(&offered, here, playing) || ours == Some(&at) || seen.is_some_and(|s| s.song == at.song) {
        return None;
    }
    let by = if by == nori_net::api::CLIENT { QueueBy::Nori } else { QueueBy::App { name: by.to_string() } };
    Some(QueueOffer { by, songs: saved.songs, index: saved.index, position_ms: saved.position_ms })
}

/// Whether an offer of a queue at the server's song `offered` is still worth showing on a device that shows
/// the song `here` (its own, or another device's it controls) and is `playing` or not. Another source's
/// song is not the offered one, whatever its id.
pub(crate) fn offer_stands(offered: &ItemKey, here: Option<&ItemKey>, playing: bool) -> bool {
    !playing && here != Some(offered)
}

/// The favourites handed to the mixes from the stored answer, and what `mix_favourites_refresh` needs.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct FavouritesHanded {
    pub handed: bool,
    pub digest: Option<u64>,
    /// Young enough that the server is not asked.
    pub fresh: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_group_partial_albums_and_keep_unfiled_songs() {
        let song = |id: &str, album: Option<&str>, disc, track| Song {
            id: id.into(), album_id: album.map(Into::into), album: "Shared title".into(),
            disc_number: disc, track, duration: 60, ..Default::default()
        };
        let mut first = song("b2", Some("b"), 2, 2);
        first.cover_art = Some("cover-b".into());
        let songs = vec![
            first, song("a2", Some("a"), 1, 2), song("loose", None, 0, 0),
            song("b1", Some("b"), 1, 1), song("empty", Some(""), 0, 0),
            song("b3", Some("b"), 2, 1),
        ];
        let (groups, loose) = group_downloads(&songs);
        let ids = |at: &[usize]| at.iter().map(|&i| songs[i].id.clone()).collect::<Vec<_>>();
        assert_eq!(groups.iter().map(|g| g.album.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert_eq!((groups[0].album.song_count, groups[0].album.duration), (3, 180));
        assert_eq!(groups[0].album.cover_art.as_deref(), Some("cover-b"));
        assert_eq!(ids(&groups[1].songs), ["a2"]);
        assert_eq!(ids(&loose), ["loose", "empty"]);
        let detail = downloaded_album(songs).unwrap();
        assert_eq!(detail.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b1", "b3", "b2"]);
        assert_eq!(detail.queue.origin().kind, nori_model::OriginKind::Downloads);
    }

    #[test]
    fn downloads_group_artists_all_songs_and_kinds() {
        let s = |id: &str, artist_id: Option<&str>, artist: &str, album_id: Option<&str>, album: &str, track: u32| Song {
            id: id.into(),
            title: id.into(),
            artist_id: artist_id.map(Into::into),
            artist: artist.into(),
            album_id: album_id.map(Into::into),
            album: album.into(),
            track,
            duration: 120,
            cover_art: Some(format!("cv-{id}")),
            ..Default::default()
        };
        let tracks = vec![
            s("s2", Some("ar1"), "Pink Floyd", Some("al2"), "Wish", 2),
            s("s1", Some("ar1"), "Pink Floyd", Some("al1"), "Animals", 1),
            s("s3", None, "Loose Artist", None, "", 0),
        ];
        let pl = Playlist { id: "p1".into(), name: "Mix".into(), song_count: Some(2), ..Default::default() };
        let lib = downloaded_library_with_playlists(tracks.clone(), vec![pl.clone()]);
        assert_eq!(download_kinds(&lib), [DownloadKind::Albums, DownloadKind::Artists, DownloadKind::Songs, DownloadKind::Playlists]);
        assert_eq!(lib.all_songs.len(), 3);
        assert_eq!(lib.songs.len(), 1);
        assert_eq!(lib.artists.iter().map(|a| (a.name.as_str(), a.album_count)).collect::<Vec<_>>(), [("Pink Floyd", Some(2)), ("Loose Artist", None)]);
        let artist = downloaded_artist(tracks[..2].to_vec()).unwrap();
        assert_eq!((artist.artist.id.as_str(), artist.albums.len(), artist.songs.len()), ("ar1", 2, 2));
        assert_eq!(artist.queue.origin().kind, nori_model::OriginKind::Downloads);
        let playlist = downloaded_playlist(pl, tracks[..2].to_vec()).unwrap();
        assert_eq!((playlist.playlist.song_count, playlist.playlist.duration), (Some(2), 240));
        assert_eq!(playlist.queue.origin().kind, nori_model::OriginKind::Downloads);
        assert!(playlist.downloaded, "its rows are not the playlist's to move or take out");
    }

    #[test]
    fn a_queue_left_elsewhere_is_offered_once() {
        let songs: Vec<Song> = ["a", "b"].iter().map(|id| Song { id: id.to_string(), ..Default::default() }).collect();
        let saved = PlayQueue { songs: songs.clone(), index: 1, position_ms: 1200, ..Default::default() };
        let at = QueuePlace { song: "b".into(), position_ms: 1200 };
        let elsewhere = QueuePlace { song: "b".into(), position_ms: 900 };
        let offer = |by: &str, here, playing, ours, seen| queue_offer(saved.clone(), by, here, playing, ours, seen);
        let web = offer("NavidromeUI", None, false, None, None).unwrap();
        assert_eq!((web.by.clone(), web.index, web.position_ms), (QueueBy::App { name: "NavidromeUI".into() }, 1, 1200));
        assert_eq!(web.place(), Some(at.clone()));
        let (a, b) = (ItemKey::own("a"), ItemKey::own("b"));
        let theirs = ItemKey { source: Some("acct2".into()), id: "b".into() };
        assert_eq!(offer("nori", Some(&a), false, Some(&elsewhere), None).map(|o| o.by), Some(QueueBy::Nori), "another nori, further on");
        assert!(offer("nori", Some(&theirs), false, None, None).is_some(), "another source's b is not its song");
        for (why, here, playing, ours, seen) in [
            ("something plays", None, true, None, None),
            ("its song is here", Some(&b), false, None, None),
            ("this device left it", None, false, Some(&at), None),
            ("offered before", None, false, None, Some(&at)),
            ("offered before, played on", None, false, None, Some(&elsewhere)),
        ] {
            assert_eq!(offer("nori", here, playing, ours, seen), None, "{why}");
        }
        assert_eq!(queue_offer(PlayQueue::default(), "x", None, false, None, None), None, "nothing saved");
    }

    #[test]
    fn library_answers() {
        // The local day is near utcs.
        let utc = nori_db::now_ms() / 86_400_000;
        assert!((local_epoch_day() - utc).abs() <= 1);
    }

}
