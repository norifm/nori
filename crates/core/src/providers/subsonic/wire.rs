//! A Subsonic server's answers (`subsonic-response`) and the pages they make.

use serde::Deserialize;

use crate::cache_policy::{Page, Read};
use crate::client::NetResult;
use crate::{lyrics, Album, AlbumDetail, Artist, ArtistDetail, ArtistInfo, CoreError, DiscTitle, Directory, Genre, MusicFolder, PlayQueue, Playlist, PlaylistDetail, RadioStation, Result, SearchResult, ServerInfo, Song, Starred};
use crate::order::Arrange;

/// Parses a cached `getPlaylists` response body without a client.
pub(crate) fn playlists(body: &[u8]) -> Option<Vec<Playlist>> {
    match page(&Read::PlaylistList, parse(body).ok()?).ok()? {
        Page::Playlists { v } => Some(v),
        _ => None,
    }
}

/// Read a response directly, including from the cache, without rebuilding request parameters.
pub(super) fn page(read: &Read, r: Response) -> NetResult<Page> {
    Ok(match read {
        Read::SearchMore { kind: crate::search::SearchKind::Playlists, .. }
        | Read::HomeFeed | Read::OverviewFavorites { .. } | Read::OverviewArtists { .. } | Read::StarredAlbums => {
            return Err(crate::transport::NetError::Parse { reason: "This page has no Subsonic endpoint".into() });
        }
        Read::AlbumList { .. } | Read::AlbumsByYear { .. } | Read::FavouriteAlbums { .. } => Page::Albums { v: r.album_list2.unwrap_or_default().album },
        Read::ArtistIndex => Page::Artists { v: r.artists.unwrap_or_default().artists() },
        Read::FolderIndex => Page::Artists { v: r.indexes.unwrap_or_default().folders() },
        Read::AlbumById { .. } => Page::AlbumPage { v: r.album()?.into() },
        Read::AlbumSongs { .. } => Page::Songs { v: r.album()?.song },
        Read::ArtistById { .. } => Page::ArtistPage { v: listed(r.artist.filter(|a| !a.artist.id.is_empty()), "artist")?.into() },
        Read::ArtistAbout { .. } | Read::SimilarArtists { .. } => Page::About { v: r.artist_info2.unwrap_or_default().into() },
        Read::RandomSongs { .. } | Read::SongsByGenre { .. } | Read::SimilarSongs { .. } | Read::SimilarToArtist { .. } | Read::TopSongs { .. } => Page::Songs { v: r.songs() },
        Read::SongById { .. } => Page::OneSong { v: r.songs().into_iter().next() },
        Read::PlaylistList => Page::Playlists { v: listed(r.playlists, "playlists")?.playlist.into_iter().filter(|p| !crate::jam_share::is_jam_playlist(&p.playlist.name)).map(|p| p.with_cover(&r.kind).playlist).collect() },
        Read::PlaylistById { .. } => {
            // One naming none is no playlist either: kept, it would empty the page.
            let p = listed(r.playlist.filter(|p| !p.playlist.id.is_empty()), "playlist")?.with_cover(&r.kind);
            Page::PlaylistPage { v: PlaylistDetail::new(p.playlist, dated_songs(p.entry)) }
        }
        Read::PlaylistSongs { .. } => Page::Songs { v: dated_songs(listed(r.playlist, "playlist")?.entry) },
        Read::StarredItems => Page::StarredPage { v: r.starred2.unwrap_or_default().into() },
        Read::GenreList => {
            let mut v = r.genres.unwrap_or_default().genre;
            v.arrange_by_key(|g| std::cmp::Reverse(g.song_count));
            Page::Genres { v }
        }
        Read::RadioList => Page::Stations { v: r.internet_radio_stations.unwrap_or_default().internet_radio_station },
        Read::LyricsBySong { .. } => Page::LyricsPage { v: lyrics::build(r.lyrics_list.unwrap_or_default().structured_lyrics) },
        Read::FolderById { .. } => Page::DirectoryPage { v: r.directory.unwrap_or_default().into() },
        Read::Search { .. } | Read::SearchMore { .. } | Read::SongPage { .. } => Page::Found { v: listed(r.search_result3, "searchResult3")?.into() },
        Read::MusicFolders => Page::Folders { v: r.music_folders.unwrap_or_default().music_folder },
        Read::Ping | Read::NowPlaying { .. } => Page::Status { v: r.server() },
        Read::ShareLink { .. } => {
            let url = r.shares.and_then(|s| s.share.into_iter().next()).map(|s| s.url).filter(|u| !u.is_empty());
            Page::ShareUrl { v: url.ok_or(CoreError::Parse { reason: "The server did not return a share URL".into() })? }
        }
        Read::PullQueue => {
            let q = r.play_queue.unwrap_or_default();
            let by = q.changed_by.clone();
            Page::Queue { v: q.into(), by }
        }
    })
}

pub(super) fn playback_reports(body: &[u8]) -> Result<bool> {
    Ok(parse(body)?.open_subsonic_extensions.iter().any(|e| e.name == "playbackReport" && e.versions.contains(&1)))
}

/// The song a `getSong` answer holds.
pub(super) fn song(body: &[u8]) -> Result<Song> {
    parse(body)?.song.ok_or(CoreError::Parse { reason: "no song in response".into() })
}

/// The largest cover address a `getAlbumInfo2` answer gives; None when the album has none.
pub(super) fn album_cover(body: &[u8]) -> Result<Option<String>> {
    let i = parse(body)?.album_info.unwrap_or_default();
    Ok([i.large_image_url, i.medium_image_url, i.small_image_url].into_iter().find(|u| !u.is_empty()))
}

/// A library walk's page: what it lists.
pub(crate) fn found(body: &[u8]) -> Result<SearchResult> {
    Ok(listed(parse(body)?.search_result3, "searchResult3")?.into())
}

/// The list an answer was asked for. An answer without it (a proxy's status-only answer) lists nothing:
/// read as an empty list, it would let go of every song, playlist and download it no longer names.
fn listed<T>(list: Option<T>, name: &str) -> Result<T> {
    list.ok_or_else(|| CoreError::Parse { reason: format!("the answer has no {name}") })
}

impl Response {
    /// The share's id and the address of its page, as the server names it.
    pub(super) fn made_share(self) -> Result<(String, String)> {
        let share = self.shares.and_then(|s| s.share.into_iter().next()).filter(|s| !s.id.is_empty());
        share.map(|s| (s.id, s.url)).ok_or_else(|| CoreError::Parse { reason: "no share in response".into() })
    }

    /// Jam shares only need the playlist and song ids, in order.
    pub(super) fn playlist(self) -> Result<(String, Vec<String>)> {
        let p = self.playlist.filter(|p| !p.playlist.id.is_empty()).ok_or_else(|| CoreError::Parse { reason: "no playlist in response".into() })?;
        Ok((p.playlist.id, p.entry.into_iter().map(|s| s.item.id).collect()))
    }

    /// What the server says it is; its name (`navidrome`) empty when it gives none.
    pub(super) fn server(&self) -> ServerInfo {
        ServerInfo { version: self.version.clone(), server_type: self.kind.clone(), server_version: self.server_version.clone(), open_subsonic: self.open_subsonic }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ApiError {
    code: i32,
    message: String,
}

impl ApiError {
    fn reason(&self) -> String {
        let context = match self.code {
            0 => "The Subsonic server reported an unspecified error",
            10 => "A required request parameter is missing",
            20 => "The client uses an older Subsonic API version than the server supports",
            30 => "The server uses an older Subsonic API version than the client requires",
            40 => "Incorrect username or password",
            41 => "The server does not support token authentication",
            42 => "The server does not support this authentication method",
            43 => "The server rejected the API key",
            44 => "The server cannot authenticate this API key because it matches multiple users",
            50 => "This account is not authorized for the request",
            60 => "The server's Subsonic trial has expired",
            70 => "The requested item was not found",
            _ => "The Subsonic server rejected the request",
        };
        let message = self.message.trim();
        if message.is_empty() || matches!(message.to_ascii_lowercase().as_str(), "error" | "failed" | "no" | "request failed") {
            context.into()
        } else if message.eq_ignore_ascii_case(context) || !matches!(self.code, 0 | 10 | 20 | 30 | 40..=44 | 50 | 60 | 70) {
            message.into()
        } else {
            format!("{context} ({message})")
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Found {
    artist: Vec<Artist>,
    album: Vec<Album>,
    song: Vec<Song>,
}

/// A `getStarred2` answer: each favorite with when it was starred.
#[derive(Deserialize, Default)]
#[serde(default)]
struct StarredWire {
    artist: Vec<Dated<Artist>>,
    album: Vec<Dated<Album>>,
    song: Vec<Dated<Song>>,
}

/// Subtidal 1.2.0 repeats `starred` on favorite artists and albums. Ask the flattened map
/// for just that field before the item reads the rest, preserving its duplicate checks.
fn favorite_date<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Option<String>, D::Error> {
    use serde::de::{Error, IgnoredAny, MapAccess, Visitor};

    struct Date;
    impl<'de> Visitor<'de> for Date {
        type Value = Option<String>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a favorite's starred date")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> std::result::Result<Self::Value, M::Error> {
            let Some((_, date)) = map.next_entry::<IgnoredAny, Option<String>>()? else { return Ok(None) };
            while let Some((_, repeated)) = map.next_entry::<IgnoredAny, Option<String>>()? {
                if repeated != date {
                    return Err(M::Error::duplicate_field("starred"));
                }
            }
            Ok(date)
        }
    }

    d.deserialize_struct("Date", &["starred"], Date)
}

/// An item and its `starred` date, which the record itself keeps only as a flag. Only the favorites and
/// a playlist's songs are read this way: the flattened record is buffered first, too slow for a library
/// walk. A playlist of 1000 songs takes about 2 ms longer to read in a release build.
#[derive(Deserialize)]
struct Dated<T> {
    #[serde(flatten, deserialize_with = "favorite_date")]
    starred: Option<String>,
    #[serde(flatten)]
    item: T,
}

/// Songs read with their `starred` date. The wrapper takes the `starred` key from the song's own flag,
/// so a date the server sends sets the flag again.
fn dated_songs(entry: Vec<Dated<Song>>) -> Vec<Song> {
    entry
        .into_iter()
        .map(|d| {
            let flagged = d.starred.is_some();
            let (song, at) = d.split();
            Song { starred: song.starred || flagged, starred_at: at, ..song }
        })
        .collect()
}

impl<T> Dated<T> {
    /// The item, and when it was starred in milliseconds since the epoch (None for a date the server
    /// leaves out or nori cannot read).
    fn split(self) -> (T, Option<i64>) {
        (self.item, self.starred.as_deref().map(crate::db::iso_ms).filter(|&ms| ms > 0))
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AlbumWire {
    #[serde(flatten)]
    album: Album,
    song: Vec<Song>,
    #[serde(rename = "discTitles")]
    disc_titles: Vec<DiscTitle>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ArtistWire {
    #[serde(flatten)]
    artist: Artist,
    album: Vec<Album>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PlaylistWire {
    #[serde(flatten)]
    playlist: Playlist,
    changed: serde_json::Value,
    /// Dated, so a playlist of favorites (a Navidrome smart playlist of loved songs) can be sorted by
    /// when each was starred.
    entry: Vec<Dated<Song>>,
}

// Subsonic wraps each array in an object. An empty object means an empty
// list, while the enclosing Option still distinguishes a missing answer.
macro_rules! lists {
    ($($name:ident { $field:ident: $item:ty })*) => {$(
        #[derive(Deserialize, Default)]
        #[serde(default, rename_all = "camelCase")]
        struct $name {
            $field: Vec<$item>,
        }
    )*};
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Artists {
    index: Vec<Index>,
    shortcut: Option<Vec<Artist>>,
}

lists! {
    Albums { album: Album }
    Songs { song: Song }
    Index { artist: Artist }
    Playlists { playlist: PlaylistWire }
    Genres { genre: Genre }
    Stations { internet_radio_station: RadioStation }
    LyricsList { structured_lyrics: lyrics::Structured }
    Folders { music_folder: MusicFolder }
    Shares { share: Share }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ArtistInfoWire {
    biography: Option<String>,
    last_fm_url: Option<String>,
    music_brainz_id: Option<String>,
    large_image_url: Option<String>,
    medium_image_url: Option<String>,
    similar_artist: Vec<Artist>,
}

/// getMusicDirectory mixes folders and songs in one `child` list, told apart by `isDir`.
#[derive(Deserialize, Default)]
#[serde(default)]
struct DirectoryWire {
    #[serde(deserialize_with = "crate::model::id_string")]
    id: String,
    name: String,
    child: Vec<serde_json::Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Share {
    #[serde(deserialize_with = "crate::model::id_string")]
    id: String,
    url: String,
}

/// getAlbumInfo2's cover addresses, public ones on Navidrome (`/share/img/...`).
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct AlbumInfoWire {
    large_image_url: String,
    medium_image_url: String,
    small_image_url: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct QueueWire {
    entry: Vec<Song>,
    current: Option<serde_json::Value>,
    position: u64,
    /// The app that saved it, by the name it gave the server.
    #[serde(rename = "changedBy")]
    changed_by: String,
}

#[derive(Deserialize)]
struct Extension {
    name: String,
    versions: Vec<u32>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Response {
    status: String,
    version: String,
    #[serde(rename = "type")]
    kind: String,
    server_version: String,
    open_subsonic: bool,
    open_subsonic_extensions: Vec<Extension>,
    error: Option<ApiError>,
    search_result3: Option<Found>,
    starred2: Option<StarredWire>,
    album: Option<AlbumWire>,
    artist: Option<ArtistWire>,
    playlist: Option<PlaylistWire>,
    album_list2: Option<Albums>,
    artists: Option<Artists>,
    playlists: Option<Playlists>,
    genres: Option<Genres>,
    random_songs: Option<Songs>,
    songs_by_genre: Option<Songs>,
    similar_songs: Option<Songs>,
    similar_songs2: Option<Songs>,
    top_songs: Option<Songs>,
    song: Option<Song>,
    internet_radio_stations: Option<Stations>,
    artist_info2: Option<ArtistInfoWire>,
    lyrics_list: Option<LyricsList>,
    play_queue: Option<QueueWire>,
    shares: Option<Shares>,
    album_info: Option<AlbumInfoWire>,
    music_folders: Option<Folders>,
    indexes: Option<Artists>,
    directory: Option<DirectoryWire>,
    token_info: Option<TokenInfo>,
    scan_status: Option<ScanStatus>,
}

/// A `getScanStatus` answer. gonic counts its songs; Navidrome counts and says when it last scanned.
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ScanStatus {
    scanning: bool,
    count: u64,
    last_scan: Option<String>,
}

#[derive(Deserialize)]
struct TokenInfo {
    username: String,
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "subsonic-response")]
    response: Option<Response>,
}

fn envelope(body: &[u8]) -> Result<Response> {
    let start = body.trim_ascii_start();
    let html = start.first() == Some(&b'<') && !start.windows(b"subsonic-response".len()).take(512).any(|w| w == b"subsonic-response");
    let r = serde_json::from_slice::<Envelope>(body)
        .map_err(|e| CoreError::Parse {
            reason: if html {
                "expected Subsonic JSON but received a markup page (check the server URL and proxy sign-in)".into()
            } else if e.is_data() {
                format!("invalid Subsonic response structure at line {}, column {}", e.line(), e.column())
            } else {
                format!("expected valid Subsonic JSON at line {}, column {}", e.line(), e.column())
            },
        })?
        .response.ok_or_else(|| CoreError::Parse { reason: "missing the subsonic-response field".into() })?;
    if !matches!(r.status.as_str(), "ok" | "failed") {
        return Err(CoreError::Parse { reason: "missing or invalid Subsonic response status".into() });
    }
    Ok(r)
}

impl Response {
    fn checked(self) -> Result<Self> {
        if self.status == "ok" {
            return Ok(self);
        }
        let e = self.error.unwrap_or_default();
        Err(CoreError::Api { code: e.code, reason: e.reason() })
    }
}

pub(crate) fn parse(body: &[u8]) -> Result<Response> {
    envelope(body)?.checked()
}

/// The server's name matters on failed sign-ins too. Read it before turning the reply into an error.
pub(super) fn login_reply(body: &[u8]) -> (NetResult<()>, String) {
    match envelope(body) {
        Ok(mut r) => {
            let name = std::mem::take(&mut r.kind);
            (r.checked().map(drop).map_err(Into::into), name)
        }
        Err(e) => (Err(e.into()), String::new()),
    }
}

/// Whether an answer, a refusal too, names Navidrome as its server.
pub(super) fn from_navidrome(body: &[u8]) -> bool {
    serde_json::from_slice::<Envelope>(body).ok().and_then(|e| e.response).is_some_and(|r| r.kind.eq_ignore_ascii_case("navidrome"))
}

/// What a `getScanStatus` answer says of the library: None while the server scans, else when it last did,
/// and its count of songs.
pub(super) fn scan_summary(body: &[u8]) -> Result<Option<(String, u64)>> {
    let s = parse(body)?.scan_status.unwrap_or_default();
    Ok((!s.scanning).then(|| (s.last_scan.unwrap_or_default(), s.count)))
}

/// [`found`] in an answer of Navidrome's; None from another server.
pub(super) fn navidrome_found(body: &[u8]) -> Result<Option<SearchResult>> {
    let r = parse(body)?;
    if !r.kind.eq_ignore_ascii_case("navidrome") {
        return Ok(None);
    }
    Ok(Some(listed(r.search_result3, "searchResult3")?.into()))
}

/// The album of a `getAlbum` answer and its library songs.
pub(super) fn album_songs(body: &[u8]) -> Result<Option<(Album, Vec<Song>)>> {
    Ok(parse(body)?.album.map(|a| (a.album, a.song.into_iter().filter(|s| !s.is_provider()).collect())))
}

/// The songs a `getStarred2` answer lists.
pub(super) fn starred_songs(body: &[u8]) -> Result<Vec<Song>> {
    Ok(Starred::from(listed(parse(body)?.starred2, "starred2")?).songs)
}

/// The first album of a `getAlbumList2` answer, its id and when it was added; empty when there is none.
pub(super) fn newest_album(body: &[u8]) -> Result<String> {
    let album = parse(body)?.album_list2.unwrap_or_default().album.into_iter().next();
    Ok(album.map(|a| format!("{} {}", a.id, a.created.unwrap_or_default())).unwrap_or_default())
}

/// Whose API key a `tokenInfo` answer says it is.
pub(crate) fn key_owner(body: &[u8]) -> Result<Option<String>> {
    Ok(parse(body)?.token_info.map(|t| t.username).filter(|u| !u.trim().is_empty()))
}

impl Response {
    fn album(self) -> Result<AlbumWire> {
        listed(self.album.filter(|a| !a.album.id.is_empty()), "album")
    }

    /// randomSongs, songsByGenre, similarSongs, similarSongs2, topSongs and getSong all land here.
    fn songs(self) -> Vec<Song> {
        let lists = self.random_songs.or(self.songs_by_genre).or(self.similar_songs).or(self.similar_songs2).or(self.top_songs);
        lists.map(|s| s.song).or(self.song.map(|s| vec![s])).unwrap_or_default()
    }
}

impl Artists {
    fn artists(self) -> Vec<Artist> {
        self.index.into_iter().flat_map(|i| i.artist).collect()
    }

    /// `getIndexes` can list a folder as a shortcut, in the alphabetical index, or both.
    fn folders(mut self) -> Vec<Artist> {
        let shortcuts = self.shortcut.take().unwrap_or_default();
        let mut folders = self.artists();
        for shortcut in shortcuts {
            if !folders.iter().any(|f| f.id == shortcut.id) {
                folders.push(shortcut);
            }
        }
        folders
    }
}

impl From<Found> for SearchResult {
    fn from(mut f: Found) -> Self {
        // octo-fiesta puts zero in search3 even for artists with releases in getArtist.
        // Treat that placeholder like the missing count from the standalone plugin.
        for artist in &mut f.artist {
            if artist.album_count == Some(0) && (artist.id.starts_with("ext-youtubemusic-artist-") || artist.id.starts_with("ext-squidwtf-artist-")) {
                artist.album_count = None;
            }
        }
        SearchResult { artists: f.artist, albums: f.album, songs: f.song, playlists: Vec::new() }
    }
}

impl From<StarredWire> for Starred {
    fn from(f: StarredWire) -> Self {
        let artists = f.artist.into_iter().map(Dated::split).map(|(a, at)| Artist { starred: true, starred_at: at, ..a }).collect();
        let albums = f.album.into_iter().map(Dated::split).map(|(a, at)| Album { starred: true, starred_at: at, ..a }).collect();
        let songs = f.song.into_iter().map(Dated::split).map(|(s, at)| Song { starred: true, starred_at: at, ..s }).collect();
        Starred::new(artists, albums, songs)
    }
}

impl From<AlbumWire> for AlbumDetail {
    fn from(a: AlbumWire) -> Self {
        AlbumDetail::new(a.album, a.song, a.disc_titles)
    }
}

impl From<ArtistWire> for ArtistDetail {
    fn from(a: ArtistWire) -> Self {
        ArtistDetail::new(a.artist, a.album, Vec::new())
    }
}

impl PlaylistWire {
    /// Until Navidrome computes a content hash it sends the same bare artwork ID for successive
    /// pictures. Its timestamp suffix keeps those pictures apart in every client's cover cache.
    fn with_cover(mut self, kind: &str) -> Self {
        self.playlist.changed_ms = self.changed.as_str().map(crate::db::iso_ms).filter(|&ms| ms > 0);
        if kind.eq_ignore_ascii_case("navidrome") {
            if let Some(art) = &mut self.playlist.cover_art {
                if art.strip_prefix("pl-") == Some(&self.playlist.id) {
                    if let Some(ms) = self.playlist.changed_ms {
                        art.push_str(&format!("_{ms:x}"));
                    }
                }
            }
        }
        self
    }
}

impl From<ArtistInfoWire> for ArtistInfo {
    fn from(i: ArtistInfoWire) -> Self {
        ArtistInfo {
            biography: i.biography.filter(|b| !b.trim().is_empty()),
            image_url: i.large_image_url.or(i.medium_image_url).filter(|u| !u.is_empty()),
            similar: i.similar_artist,
            last_fm_url: i.last_fm_url.filter(|u| u.starts_with("http")),
            music_brainz_id: i.music_brainz_id.filter(|m| !m.is_empty()),
        }
    }
}

impl From<DirectoryWire> for Directory {
    fn from(d: DirectoryWire) -> Self {
        let mut out = Directory { id: d.id, name: d.name, ..Default::default() };
        for c in d.child {
            if c.get("isDir").and_then(|v| v.as_bool()).unwrap_or(false) {
                if let Ok(mut a) = serde_json::from_value::<Artist>(c.clone()) {
                    if a.name.is_empty() {
                        a.name = c.get("title").and_then(|t| t.as_str()).unwrap_or_default().to_string();
                    }
                    out.folders.push(a);
                }
            } else if let Ok(s) = serde_json::from_value::<Song>(c) {
                out.songs.push(s);
            }
        }
        out
    }
}

impl From<QueueWire> for PlayQueue {
    fn from(q: QueueWire) -> Self {
        let current = q.current.map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()));
        let index = current.and_then(|c| q.entry.iter().position(|s| s.id == c)).unwrap_or(0) as u32;
        PlayQueue { songs: q.entry, index, position_ms: q.position, ..Default::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_search_does_not_claim_an_artist_has_no_releases() {
        let result = found(br#"{"subsonic-response":{"status":"ok","searchResult3":{"artist":[
            {"id":"ext-youtubemusic-artist-UC_one","name":"Test","albumCount":0},
            {"id":"ext-squidwtf-artist-123","name":"Test","albumCount":0},
            {"id":"ext-youtubemusic-artist-UC_two","name":"Test","albumCount":43},
            {"id":"local","name":"Test","albumCount":0}
        ]}}}"#).unwrap();
        assert_eq!(result.artists.iter().map(|a| a.album_count).collect::<Vec<_>>(), [None, None, Some(43), Some(0)]);
    }

    #[test]
    fn synced_lyrics_preferred() {
        let l = lyrics::build(parse(r#"{"subsonic-response":{"status":"ok","lyricsList":{"structuredLyrics":[
          {"synced":false,"line":[{"value":"plain"}]},{"synced":true,"line":[{"start":1500,"value":"timed"}]}]}}}"#.as_bytes()).unwrap().lyrics_list.unwrap_or_default().structured_lyrics);
        assert!(l.synced);
        assert_eq!((l.lines[0].start_ms, l.lines[0].text.as_str(), l.lines[0].words.len()), (1500, "timed", 1));
    }

    #[test]
    fn playlist_covers_refresh_while_navidrome_computes_the_hash() {
        let art = |kind: &str, id: &str, changed: &str| {
            let item = serde_json::json!({"id":"road", "coverArt":id, "changed":changed});
            let body = serde_json::json!({"subsonic-response":{"status":"ok", "type":kind, "playlists":{"playlist":[item]}, "playlist":item}}).to_string();
            let list = playlists(body.as_bytes()).unwrap();
            let Page::PlaylistPage { v } = page(&Read::PlaylistById { id: "road".into() }, parse(body.as_bytes()).unwrap()).unwrap() else { panic!("playlist") };
            assert_eq!(list[0].cover_art, v.playlist.cover_art);
            list[0].cover_art.clone().unwrap()
        };
        let before = "2026-01-01T10:00:00.001Z";
        let after = "2026-01-01T10:00:00.999Z";
        assert_ne!(art("navidrome", "pl-road", before), art("navidrome", "pl-road", after));
        assert_eq!(art("navidrome", "pl-road_945aff", after), "pl-road_945aff");
        assert_eq!(art("other", "pl-road", after), "pl-road");
    }

    #[test]
    fn playlist_songs_keep_when_they_were_starred() {
        let body = r#"{"subsonic-response":{"status":"ok","playlist":{"id":"loved","entry":[
            {"id":"a","title":"A","starred":"2026-03-01T10:00:00.5Z"},{"id":"b","title":"B"},{"id":"c","title":"C","starred":"someday"}]}}}"#;
        for read in [Read::PlaylistById { id: "loved".into() }, Read::PlaylistSongs { id: "loved".into() }] {
            let songs = match page(&read, parse(body.as_bytes()).unwrap()).unwrap() {
                Page::PlaylistPage { v } => v.songs,
                Page::Songs { v } => v,
                _ => panic!("songs"),
            };
            let stars: Vec<_> = songs.iter().map(|s| (s.starred, s.starred_at)).collect();
            assert_eq!(stars, [(true, Some(1_772_359_200_500)), (false, None), (true, None)], "an unreadable date is starred still");
        }
    }

    /// An answer without the list it was asked for (a proxy's status-only answer) is no list: what reads it
    /// as one would let go of the songs and downloads it no longer names. An empty list is one.
    #[test]
    fn an_answer_without_its_list_is_an_error() {
        const BARE: &str = r#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#;
        for read in [
            Read::Search { query: String::new(), songs: 1, albums: 1, artists: 1 }, Read::PlaylistList,
            Read::PlaylistById { id: "p1".into() }, Read::PlaylistSongs { id: "p1".into() },
            Read::AlbumById { id: "al1".into() }, Read::AlbumSongs { id: "al1".into() }, Read::ArtistById { id: "ar1".into() },
        ] {
            assert!(page(&read, parse(BARE.as_bytes()).unwrap()).is_err());
        }
        assert!(found(BARE.as_bytes()).is_err());
        let empty = r#"{"subsonic-response":{"status":"ok","searchResult3":{},"playlists":{},"playlist":{"id":"p1","name":"Road"}}}"#;
        assert!(matches!(page(&Read::PlaylistList, parse(empty.as_bytes()).unwrap()), Ok(Page::Playlists { v }) if v.is_empty()));
        assert!(matches!(page(&Read::PlaylistSongs { id: "p1".into() }, parse(empty.as_bytes()).unwrap()), Ok(Page::Songs { v }) if v.is_empty()));
        assert!(found(empty.as_bytes()).unwrap().songs.is_empty());
    }

    #[test]
    fn albums_with_repeated_name_aliases_parse_across_endpoints() {
        let item = r#"{"id":"al1","album":"Forget and Remember","title":"Forget and Remember","name":"Forget and Remember","artist":"Comfort Fit","artistId":"ar1","year":2005}"#;
        let body = format!(
            r#"{{"subsonic-response":{{"status":"ok","version":"1.16.1","type":"Subtidal","openSubsonic":true,
            "searchResult3":{{"artist":[],"album":[{item}],"song":[]}},
            "albumList2":{{"album":[{item}]}},
            "album":{{"id":"al1","album":"Forget and Remember","title":"Forget and Remember","name":"Forget and Remember","artist":"Comfort Fit","song":[{{"id":"s1","title":"One"}}]}},
            "artist":{{"id":"ar1","name":"Comfort Fit","album":[{item}]}},
            "starred2":{{"artist":[],"album":[{item}],"song":[]}}
            }}}}"#
        );
        let r = parse(body.as_bytes()).unwrap();
        assert_eq!(r.search_result3.as_ref().unwrap().album[0].name, "Forget and Remember");
        assert_eq!(r.album_list2.as_ref().unwrap().album[0].name, "Forget and Remember");
        assert_eq!(r.album.as_ref().unwrap().album.name, "Forget and Remember");
        assert_eq!(r.album.as_ref().unwrap().song.len(), 1);
        assert_eq!(r.artist.as_ref().unwrap().album[0].name, "Forget and Remember");
        assert_eq!(r.starred2.as_ref().unwrap().album[0].item.name, "Forget and Remember");
    }

    /// Subtidal sends `starredAt`, the name nori stores its own milliseconds under, as a date beside `starred`.
    #[test]
    fn a_date_in_starred_at_reads_in_every_answer() {
        let dates = r#""starred":"2026-12-01T10:00:00Z","starredAt":"2026-12-01T10:00:00Z""#;
        let artist = format!(r#"{{"id":"ar1","name":"X","coverArt":"ar1","sortName":"X","roles":[],{dates}}}"#);
        let album = format!(r#"{{"id":"al1","album":"A","title":"A","name":"A","artist":"X","artistId":"ar1","playCount":0,{dates}}}"#);
        let song = format!(r#"{{"id":"t1","parent":"al1","isDir":false,"title":"S","album":"A","artist":"X","track":1,"duration":200,"albumId":"al1","suffix":"flac",{dates},"replayGain":{{}}}}"#);
        let lists = format!(r#"{{"artist":[{artist}],"album":[{album}],"song":[{song}]}}"#);
        let body = format!(
            r#"{{"subsonic-response":{{"status":"ok","version":"1.16.1","type":"Subtidal","openSubsonic":true,
            "starred2":{lists},"searchResult3":{lists},"albumList2":{{"album":[{album}]}},"playlist":{{"id":"p1","name":"P","entry":[{song}]}}}}}}"#
        );
        let read = |asked| page(&asked, parse(body.as_bytes()).unwrap()).unwrap();
        let at = Some(1_796_119_200_000);
        let Page::StarredPage { v } = read(Read::StarredItems) else { panic!("favorites") };
        assert_eq!((v.artists[0].starred_at, v.albums[0].starred_at, v.songs[0].starred_at), (at, at, at));
        let Page::Songs { v } = read(Read::PlaylistSongs { id: "p1".into() }) else { panic!("a playlist's songs") };
        assert_eq!((v[0].starred, v[0].starred_at), (true, at));
        let Page::Albums { v } = read(Read::FavouriteAlbums { size: 1 }) else { panic!("albums") };
        assert!(v[0].starred);
        let found = found(body.as_bytes()).unwrap();
        assert!(found.artists[0].starred && found.albums[0].starred && found.songs[0].starred);
        // What nori stores comes back as it was.
        let kept = Song { id: "t1".into(), starred: true, starred_at: at, ..Default::default() };
        assert_eq!(serde_json::from_str::<Song>(&serde_json::to_string(&kept).unwrap()).unwrap().starred_at, at);
    }

    #[test]
    fn subtidal_favorites_with_the_same_date_twice() {
        let body = r#"{"subsonic-response":{"status":"ok","type":"Subtidal","serverVersion":"1.2.0","starred2":{
            "artist":[{"id":"ar9","name":"Artist A","starred":"2023-01-15T10:00:00.000Z","starredAt":"2023-01-15T10:00:00.000Z","starred":"2023-01-15T10:00:00.000Z"}],
            "album":[{"id":"al456","name":"Album One","starred":"2023-01-15T10:00:00.000Z","starred":"2023-01-15T10:00:00.000Z"}]}}}"#;
        let Page::StarredPage { v } = page(&Read::StarredItems, parse(body.as_bytes()).unwrap()).unwrap() else { panic!("favorites") };
        assert_eq!((v.artists[0].starred_at, v.albums[0].starred_at), (Some(1_673_776_800_000), Some(1_673_776_800_000)));
        let undated = body.replace("2023-01-15T10:00:00.000Z", "not a date");
        let Page::StarredPage { v } = page(&Read::StarredItems, parse(undated.as_bytes()).unwrap()).unwrap() else { panic!("favorites") };
        assert!(v.artists[0].starred && v.artists[0].starred_at.is_none());
        for conflicting in [r#""starred":"2024-01-15T10:00:00.000Z""#, r#""starred":false"#, r#""id":"other""#] {
            let invalid = body.replacen(r#""starred":"2023-01-15T10:00:00.000Z""#, conflicting, 1);
            assert!(parse(invalid.as_bytes()).is_err());
        }
    }

    #[test]
    fn favorites_keep_when_they_were_starred() {
        let body = r#"{"subsonic-response":{"status":"ok","starred2":{
            "artist":[{"id":"ar1","name":"Bjork","starred":"2026-12-01T10:00:00Z"}],
            "album":[{"id":"al1","name":"Debut","starred":"2026-12-02T10:00:00.5Z"},{"id":"al2","name":"Post"}],
            "song":[{"id":"s1","title":"Human Behaviour","starred":"not a date"}]}}}"#;
        let Ok(Page::StarredPage { v }) = page(&Read::StarredItems, parse(body.as_bytes()).unwrap()) else { panic!("a favorites page") };
        assert_eq!(v.artists[0].starred_at, Some(1_796_119_200_000));
        assert_eq!(v.albums.iter().map(|a| (a.starred, a.starred_at)).collect::<Vec<_>>(), [(true, Some(1_796_205_600_500)), (true, None)], "a favorite without a date is starred still");
        assert_eq!((v.songs[0].starred, v.songs[0].starred_at), (true, None));
        assert_eq!(v.songs[0].title, "Human Behaviour");
    }
}

#[cfg(test)]
mod error_tests {
    use super::*;

    #[test]
    fn distinguishes_response_errors() {
        for (body, expected) in [
            ("<html>Sign in</html>", "proxy sign-in"),
            ("{", "valid Subsonic JSON"),
            ("{}", "missing the subsonic-response field"),
            (r#"{"subsonic-response":{}}"#, "response status"),
            (r#"{"subsonic-response":{"status":"failed","error":{"code":40,"message":"no"}}}"#, "Incorrect username or password"),
        ] {
            assert!(parse(body.as_bytes()).err().unwrap().to_string().contains(expected));
        }
    }
}
