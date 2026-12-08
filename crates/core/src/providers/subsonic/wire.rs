//! A Subsonic server's answers (`subsonic-response`) and the pages they make.

use serde::Deserialize;

use crate::cache_policy::Page;
use crate::client::NetResult;
use crate::{lyrics, Album, AlbumDetail, Artist, ArtistDetail, ArtistInfo, CoreError, DiscTitle, Directory, Genre, MusicFolder, PlayQueue, Playlist, PlaylistDetail, RadioStation, Result, SearchResult, ServerInfo, Song, Starred};

/// How an answer becomes a page.
#[derive(Clone, Copy)]
pub(super) enum Parser {
    AlbumList,
    Artists,
    Album,
    AlbumSongs,
    Artist,
    ArtistInfo,
    Songs,
    OneSong,
    Playlists,
    Playlist,
    PlaylistSongs,
    Starred,
    Genres,
    Radio,
    Lyrics,
    Indexes,
    Directory,
    Search,
    Folders,
    Status,
    Share,
    Queue,
}

/// Parses a cached `getPlaylists` response body without a client.
pub(crate) fn playlists(body: &[u8]) -> Option<Vec<Playlist>> {
    match page(Parser::Playlists, parse(body).ok()?).ok()? {
        Page::Playlists { v } => Some(v),
        _ => None,
    }
}

/// `r` as the page `parser` makes of it.
pub(super) fn page(parser: Parser, r: Response) -> NetResult<Page> {
    Ok(match parser {
        Parser::AlbumList => Page::Albums { v: r.album_list2.unwrap_or_default().album },
        Parser::Artists => Page::Artists { v: r.artists.unwrap_or_default().artists() },
        Parser::Indexes => Page::Artists { v: r.indexes.unwrap_or_default().artists() },
        Parser::Album => Page::AlbumPage { v: r.album.unwrap_or_default().into() },
        Parser::AlbumSongs => Page::Songs { v: r.album.unwrap_or_default().song },
        Parser::Artist => Page::ArtistPage { v: r.artist.unwrap_or_default().into() },
        Parser::ArtistInfo => Page::About { v: r.artist_info2.unwrap_or_default().into() },
        Parser::Songs => Page::Songs { v: r.songs() },
        Parser::OneSong => Page::OneSong { v: r.songs().into_iter().next() },
        Parser::Playlists => Page::Playlists { v: listed(r.playlists, "playlists")?.playlist.into_iter().filter(|p| !crate::jam_share::is_jam_playlist(&p.name)).collect() },
        Parser::Playlist => Page::PlaylistPage { v: listed(r.playlist, "playlist")?.into() },
        Parser::PlaylistSongs => Page::Songs { v: listed(r.playlist, "playlist")?.entry },
        Parser::Starred => Page::StarredPage { v: r.starred2.unwrap_or_default().into() },
        Parser::Genres => {
            let mut v = r.genres.unwrap_or_default().genre;
            v.sort_by_key(|g| std::cmp::Reverse(g.song_count));
            Page::Genres { v }
        }
        Parser::Radio => Page::Stations { v: r.internet_radio_stations.unwrap_or_default().station },
        Parser::Lyrics => Page::LyricsPage { v: lyrics::build(r.lyrics_list.unwrap_or_default().structured_lyrics) },
        Parser::Directory => Page::DirectoryPage { v: r.directory.unwrap_or_default().into() },
        Parser::Search => Page::Found { v: listed(r.search_result3, "searchResult3")?.into() },
        Parser::Folders => Page::Folders { v: r.music_folders.unwrap_or_default().music_folder },
        Parser::Status => Page::Status { v: r.into() },
        Parser::Share => {
            let url = r.shares.and_then(|s| s.share.into_iter().next()).map(|s| s.url).filter(|u| !u.is_empty());
            Page::ShareUrl { v: url.ok_or(CoreError::Parse { reason: "The server did not return a share URL".into() })? }
        }
        Parser::Queue => {
            let q = r.play_queue.unwrap_or_default();
            let by = q.changed_by.clone();
            Page::Queue { v: q.into(), by }
        }
    })
}

/// The share a `createShare` answer made: its id and the address of its page, as the server names it.
pub(super) fn made_share(body: &[u8]) -> Result<(String, String)> {
    let share = parse(body)?.shares.and_then(|s| s.share.into_iter().next()).filter(|s| !s.id.is_empty());
    share.map(|s| (s.id, s.url)).ok_or(CoreError::Parse { reason: "no share in response".into() })
}

/// The playlist an answer holds (`createPlaylist`'s, `getPlaylist`'s): its id and its songs, in order.
pub(super) fn playlist(body: &[u8]) -> Result<(String, Vec<Song>)> {
    let p = parse(body)?.playlist.filter(|p| !p.playlist.id.is_empty()).ok_or(CoreError::Parse { reason: "no playlist in response".into() })?;
    Ok((p.playlist.id, p.entry))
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
    /// The server's name for itself (`navidrome`); empty when it gives none.
    pub(super) fn kind(&self) -> &str {
        &self.kind
    }

    /// The server's version as it says it (Navidrome's `0.64.2 (8a8c0c0)`); empty when it gives none.
    pub(super) fn server_version(&self) -> &str {
        &self.server_version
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
    entry: Vec<Song>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Albums {
    album: Vec<Album>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Songs {
    song: Vec<Song>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Index {
    artist: Vec<Artist>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Artists {
    index: Vec<Index>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Playlists {
    playlist: Vec<Playlist>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Genres {
    genre: Vec<Genre>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Stations {
    #[serde(rename = "internetRadioStation")]
    station: Vec<RadioStation>,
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

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct LyricsList {
    structured_lyrics: Vec<lyrics::Structured>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Folders {
    music_folder: Vec<MusicFolder>,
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
struct Shares {
    share: Vec<Share>,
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

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Response {
    status: String,
    version: String,
    #[serde(rename = "type")]
    kind: String,
    server_version: String,
    open_subsonic: bool,
    error: Option<ApiError>,
    search_result3: Option<Found>,
    starred2: Option<Found>,
    album: Option<AlbumWire>,
    artist: Option<ArtistWire>,
    playlist: Option<PlaylistWire>,
    album_list2: Option<Albums>,
    artists: Option<Artists>,
    playlists: Option<Playlists>,
    genres: Option<Genres>,
    random_songs: Option<Songs>,
    songs_by_genre: Option<Songs>,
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

pub(crate) fn parse(body: &[u8]) -> Result<Response> {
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
    if r.status != "ok" {
        let e = r.error.unwrap_or_default();
        return Err(CoreError::Api { code: e.code, reason: e.reason() });
    }
    Ok(r)
}

/// Whose API key a `tokenInfo` answer says it is.
pub(crate) fn key_owner(body: &[u8]) -> Result<Option<String>> {
    Ok(parse(body)?.token_info.map(|t| t.username).filter(|u| !u.trim().is_empty()))
}

impl Response {
    /// randomSongs, songsByGenre, similarSongs2, topSongs and getSong all land here.
    fn songs(self) -> Vec<Song> {
        let lists = self.random_songs.or(self.songs_by_genre).or(self.similar_songs2).or(self.top_songs);
        lists.map(|s| s.song).or(self.song.map(|s| vec![s])).unwrap_or_default()
    }
}

impl Artists {
    fn artists(self) -> Vec<Artist> {
        self.index.into_iter().flat_map(|i| i.artist).collect()
    }
}

impl From<Response> for ServerInfo {
    fn from(r: Response) -> Self {
        ServerInfo { version: r.version, server_type: r.kind, server_version: r.server_version, open_subsonic: r.open_subsonic }
    }
}

impl From<Found> for SearchResult {
    fn from(f: Found) -> Self {
        SearchResult { artists: f.artist, albums: f.album, songs: f.song, playlists: Vec::new() }
    }
}

impl From<Found> for Starred {
    fn from(f: Found) -> Self {
        Starred::new(f.artist, f.album, f.song)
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

impl From<PlaylistWire> for PlaylistDetail {
    fn from(p: PlaylistWire) -> Self {
        PlaylistDetail::new(p.playlist, p.entry)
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
    fn synced_lyrics_preferred() {
        let l = lyrics::build(parse(r#"{"subsonic-response":{"status":"ok","lyricsList":{"structuredLyrics":[
          {"synced":false,"line":[{"value":"plain"}]},{"synced":true,"line":[{"start":1500,"value":"timed"}]}]}}}"#.as_bytes()).unwrap().lyrics_list.unwrap_or_default().structured_lyrics);
        assert!(l.synced);
        assert_eq!((l.lines[0].start_ms, l.lines[0].text.as_str(), l.lines[0].words.len()), (1500, "timed", 1));
    }

    /// An answer without the list it was asked for (a proxy's status-only answer) is no list: what reads it
    /// as one would let go of the songs and downloads it no longer names. An empty list is one.
    #[test]
    fn an_answer_without_its_list_is_an_error() {
        const BARE: &str = r#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#;
        for parser in [Parser::Search, Parser::Playlists, Parser::Playlist, Parser::PlaylistSongs] {
            assert!(page(parser, parse(BARE.as_bytes()).unwrap()).is_err());
        }
        assert!(found(BARE.as_bytes()).is_err());
        let empty = r#"{"subsonic-response":{"status":"ok","searchResult3":{},"playlists":{},"playlist":{"id":"p1","name":"Road"}}}"#;
        assert!(matches!(page(Parser::Playlists, parse(empty.as_bytes()).unwrap()), Ok(Page::Playlists { v }) if v.is_empty()));
        assert!(matches!(page(Parser::PlaylistSongs, parse(empty.as_bytes()).unwrap()), Ok(Page::Songs { v }) if v.is_empty()));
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
        assert_eq!(r.starred2.as_ref().unwrap().album[0].name, "Forget and Remember");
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
