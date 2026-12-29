//! Playlist imports: M3U entries matched against the index, and a public Spotify playlist or album
//! matched in the profile. Parsing and the matching rules are nori-library's.

use std::path::Path;
use std::sync::Arc;

use futures_util::{StreamExt, TryStreamExt};
use nori_library::spotify::{self, ListKind};

use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::transport::{Exchange, NetError};
use crate::model::*;

pub use nori_library::m3u::*;

/// A file picked by filesystem path. Only the local lookup uses its folder, never the
/// playlist name or the artist and title sent to search.
pub fn playlist_file_at(path: &Path, bytes: Vec<u8>) -> Vec<ImportList> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let mut lists = playlist_file_read(name, bytes);
    let Ok(path) = std::path::absolute(path) else { return lists };
    let Some(dir) = path.parent() else { return lists };
    for entry in lists.iter_mut().flat_map(|list| &mut list.songs) {
        let first = entry.path.split(['/', '\\']).next().unwrap_or_default();
        // Skip empty paths, leading separators and Windows drives on every platform.
        if first.is_empty() || matches!(first.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic()) {
            continue;
        }
        // URL parsing alone accepts spaces in opaque paths, including "Bach: Cello Suites".
        if first.contains(':') && !first.contains(char::is_whitespace) && url::Url::parse(&entry.path).is_ok() {
            continue;
        }
        entry.path = nori_local::playlist::song_path(dir, &entry.path);
    }
    lists
}

/// Searches a link import runs at once.
pub(crate) const SEARCHES_AT_ONCE: usize = 4;

/// How long a link import's search rests after a failure that may pass, doubled each time, and the longest:
/// about a minute in all.
const SEARCH_REST: nori_time::Duration = nori_time::Duration::from_millis(if cfg!(test) { 1 } else { 2_000 });
const SEARCH_REST_MOST: nori_time::Duration = nori_time::Duration::from_millis(if cfg!(test) { 2 } else { 32_000 });

/// Songs offered to stand in for an entry's ([`Client::playlist_import_candidates`]).
const CANDIDATES: i32 = 20;

/// Songs of a read list matched in one call ([`Client::playlist_link_match`]).
const MATCH_PAGE: usize = 24;

/// What a link names, as read ([`Client::playlist_link_read`]).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum LinkRead {
    /// The link names no Spotify playlist or album.
    NotAList,
    /// Spotify shows no list there: a private or gone playlist, or a page Spotify changed.
    Unreadable,
    /// The list, named; `cut`: Spotify stopped giving its pages, so it may have more songs than were read.
    List { list: ImportList, cut: bool },
}

/// A page of a read list's songs matched in this profile ([`Client::playlist_link_match`]).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct LinkMatches {
    /// The song found for each entry of the page, in order; None where none was.
    pub found: Vec<Option<Song>>,
    /// Where the next page starts; None after the last.
    pub next: Option<u32>,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// The public Spotify playlist or album `link` names, read whole: a short link followed, past the
    /// embed page's first songs a page at a time.
    pub async fn playlist_link_read(self: Arc<Self>, link: String) -> NetResult<LinkRead> {
        let (kind, id) = match spotify::link(&link) {
            None => return Ok(LinkRead::NotAList),
            Some(spotify::Link::List(kind, id)) => (kind, id),
            Some(spotify::Link::Short(url)) => match spotify::landed(&self.text_at(url).await?) {
                Some(list) => list,
                None => return Ok(LinkRead::NotAList),
            },
        };
        let Some(list) = spotify::embed_list(&self.text_at(spotify::embed_url(kind, &id)).await?) else { return Ok(LinkRead::Unreadable) };
        let goes_on = list.may_go_on();
        let (mut songs, mut whole) = (list.songs, true);
        if goes_on {
            let (rest, read) = self.spotify_rest(kind, &id, list.token.as_deref().unwrap_or_default(), list.listed).await?;
            songs.extend(rest);
            whole = read;
        }
        Ok(LinkRead::List { list: ImportList { name: Some(list.name), songs }, cut: !whole })
    }

    /// The songs of this profile that `songs` name, a page from `from` on: each found in the index,
    /// else the pick of the profile's search.
    pub async fn playlist_link_match(self: Arc<Self>, songs: Vec<M3uEntry>, from: u32) -> NetResult<LinkMatches> {
        let from = (from as usize).min(songs.len());
        let to = (from + MATCH_PAGE).min(songs.len());
        let page = songs[from..to].iter().cloned();
        let found = futures_util::stream::iter(page).map(|e| self.find_imported_yet(e)).buffered(SEARCHES_AT_ONCE).try_collect().await?;
        Ok(LinkMatches { found, next: (to < songs.len()).then_some(to as u32) })
    }

    /// The profile's songs for `query`, the ones `entry` names first ([`ranked`]): what may stand in
    /// for an entry's song.
    pub async fn playlist_import_candidates(self: Arc<Self>, entry: M3uEntry, query: String) -> NetResult<Vec<Song>> {
        Ok(ranked(self.searched(query, CANDIDATES).await?, &entry))
    }
}

impl Client {
    /// [`Client::find_imported`], asked again through a network or a server that goes for a moment: looking for
    /// a long list's songs takes minutes, and one of them failing would end it for all.
    async fn find_imported_yet(&self, e: M3uEntry) -> NetResult<Option<Song>> {
        let mut rest = SEARCH_REST;
        loop {
            match self.find_imported(e.clone()).await {
                Err(e) if e.outcome() != crate::transport::Outcome::Refused && rest <= SEARCH_REST_MOST => {
                    crate::sources::after(rest).await;
                    rest *= 2;
                }
                answer => return answer,
            }
        }
    }

    /// The page at `url` as text; an error status fails.
    async fn text_at(&self, url: String) -> NetResult<String> {
        let page = self.transport.get(url, 0).await?;
        if !(200..300).contains(&page.status) {
            return Err(NetError::Http { status: page.status });
        }
        Ok(String::from_utf8_lossy(&page.body).into_owned())
    }

    /// The songs of a list after its embed page's first `from` entries, read a page at a time with the
    /// embed page's `token`, and whether that was all of them. A query Spotify no longer takes is
    /// asked again by the hash its web player names today ([`Client::spotify_hash`]).
    async fn spotify_rest(&self, kind: ListKind, id: &str, token: &str, from: usize) -> NetResult<(Vec<M3uEntry>, bool)> {
        let (mut songs, mut at) = (Vec::new(), from);
        let mut hash = kind.known_hash().to_string();
        let mut hash_found = false;
        loop {
            let ask = Exchange {
                url: spotify::PAGES_URL.into(),
                headers: [("Authorization".to_string(), format!("Bearer {token}"))].into(),
                json: Some(spotify::page_ask(kind, id, at, spotify::PAGE_SONGS, &hash)),
                ..Default::default()
            };
            let answer = self.transport.send(ask).await?;
            let page = (200..300).contains(&answer.status).then(|| spotify::list_page(kind, &answer.body)).flatten();
            match page {
                Some(page) => {
                    at += page.entries;
                    songs.extend(page.songs);
                    if page.entries == 0 || at >= page.total {
                        return Ok((songs, at >= page.total));
                    }
                }
                None if !hash_found => {
                    hash_found = true;
                    match self.spotify_hash(kind, id).await? {
                        Some(today) if today != hash => hash = today,
                        _ => return Ok((songs, false)),
                    }
                }
                None => return Ok((songs, false)),
            }
        }
    }

    /// The hash of the query that pages `kind`, as the scripts of the list's own page name it.
    async fn spotify_hash(&self, kind: ListKind, id: &str) -> NetResult<Option<String>> {
        for script in spotify::script_urls(&self.text_at(spotify::page_url(kind, id)).await?) {
            if let Some(hash) = spotify::hash_in(&self.text_at(script).await?, kind) {
                return Ok(Some(hash));
            }
        }
        Ok(None)
    }

    /// The song of this profile an imported entry names: the index's, else the search's pick.
    pub(crate) async fn find_imported(&self, e: M3uEntry) -> NetResult<Option<Song>> {
        self.find_imported_in(e, true).await
    }

    /// [`Client::find_imported`], asking the profile's search only with `search`.
    pub(crate) async fn find_imported_in(&self, e: M3uEntry, search: bool) -> NetResult<Option<Song>> {
        if !e.path.is_empty() && self.core.holds() == nori_library::merged::SourceKind::Device {
            use rusqlite::OptionalExtension;
            let file = nori_local::playlist::file_uri_path(&e.path);
            let id = self.core.db.lock().query_row(
                "SELECT rowid FROM local_files WHERE server=sid() AND path=?1 AND gone IS NULL",
                [file.as_deref().unwrap_or(&e.path)], |r| r.get::<_, i64>(0).map(nori_local::group::song_id),
            ).optional()?;
            if let Some(id) = id {
                if let Page::OneSong { v: Some(song) } = self.read_now(Read::SongById { id }).await? {
                    return Ok(Some(song));
                }
            }
        }
        let indexed = resolve(&self.core.db.lock(), &e)?;
        if indexed.is_some() || !search {
            return Ok(indexed);
        }
        if let Some(found) = pick(self.searched(import_query(e.clone()), CANDIDATES).await?, &e) {
            return Ok(Some(found));
        }
        // An artist the profile spells another way: its title alone, the length telling them apart.
        if e.artist.trim().is_empty() || e.duration_s.is_none() {
            return Ok(None);
        }
        Ok(pick(self.searched(bare_title(&e.title), CANDIDATES).await?, &e))
    }

    /// The first `songs` the profile's search finds for `query`.
    async fn searched(&self, query: String, songs: i32) -> NetResult<Vec<Song>> {
        Ok(match self.read_now(Read::Search { query, songs, albums: 0, artists: 0 }).await? {
            Page::Found { v } => v.songs,
            _ => Vec::new(),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::client::tests::{block, client};
    use crate::client::NetProfile;
    use crate::{db, Core};
    use crate::history::tests::song;

    fn entry(duration_s: Option<u32>, artist: &str, title: &str) -> M3uEntry {
        M3uEntry { duration_s, artist: artist.into(), title: title.into(), path: String::new() }
    }

    #[test]
    fn only_relative_song_paths_use_the_picked_folder() {
        let path = Path::new("private/lists/mix.m3u8");
        let bytes = b"..\\Hits\\02.flac\n./One.flac\n..\\Hits\\02.flac\n/music/03.flac\nC:\\Music\\04.flac\nD:/My Music/05.flac\nhttps://radio.example/live\nfile:/music/06.flac\nspotify:track:example\n";
        let mut expected = playlist_file_read(Some("mix.m3u8".into()), bytes.to_vec());
        let root = std::env::current_dir().unwrap().join("private");
        let hits = root.join("Hits").join("02.flac");
        expected[0].songs[0].path = hits.to_string_lossy().into_owned();
        expected[0].songs[1].path = root.join("lists").join("One.flac").to_string_lossy().into_owned();
        expected[0].songs[2].path = hits.to_string_lossy().into_owned();
        assert_eq!(playlist_file_at(path, bytes.to_vec()), expected);
    }

    #[test]
    fn match_exact_then_full_text() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let mut live = song("live", "Dogs", "Pink Floyd", "Live", "", 1977);
        live.duration = 900;
        let mut studio = song("studio", "Dogs", "Pink Floyd", "Animals", "", 1977);
        studio.duration = 1024;
        let songs = vec![
            live,
            studio,
            song("cover", "Dogs", "Some Tribute Band", "Covers", "", 2010),
            song("joga", "Jóga", "Björk", "Homogenic", "", 1997),
            song("remaster", "So What (2009 Remaster)", "Miles Davis", "Kind of Blue", "", 1959),
        ];
        db::index(&mut core.db.lock(), &[], &[], &songs).unwrap();
        let ids = |entries: Vec<M3uEntry>| -> Vec<Option<String>> { entries.iter().map(|e| resolve(&core.db.lock(), e).unwrap().map(|s| s.id)).collect() };
        let some = |id: &str| Some(id.to_string());

        assert_eq!(
            ids(vec![
                entry(Some(1020), "Pink Floyd", "Dogs"),     // exact, duration picks the studio cut
                entry(None, "pink floyd", "DOGS"),       // exact without a duration: the first
                entry(None, "BJÖRK", "jóga"),            // unicode case folding
                entry(None, "Bjork", "Joga"),            // diacritics via the full-text index
                entry(None, "Miles Davis", "So What"),   // not exact, every word matches
                entry(Some(2000), "", "Dogs"),               // title only
                entry(Some(1023), "Pink Floid", "Dogs"),     // misspelt artist: the title and the length
                entry(None, "Pink Floid", "Dogs"),       // misspelt artist without a length: not trusted
                entry(None, "Miles Davis", "So"),        // a shortened title whose words all match: not trusted
                entry(None, "Pink Floyd", "Animals"),    // an album's name is no song's
                entry(None, "Nobody", "Nothing"),
                entry(None, "", ""),
                entry(None, "", "\"' OR * NEAR("),
            ]),
            [some("studio"), some("live"), some("joga"), some("joga"), some("remaster"), some("studio"), some("studio"), None, None, None, None, None, None]
        );
    }

    fn embed(tracks: &str) -> String {
        format!(r#"<script id="__NEXT_DATA__" type="application/json">{{"props":{{"pageProps":{{"state":{{"data":{{"entity":{{"name":"Eighties","trackList":[{tracks}]}}}},"settings":{{"session":{{"accessToken":"anon"}}}}}}}}}}}}</script>"#)
    }

    /// An embed page listing as many songs as it shows, each "Rio", which the index has.
    fn long_embed() -> String {
        embed(&vec![r#"{"title":"Rio","subtitle":"Duran Duran","duration":335000,"entityType":"track"}"#; spotify::EMBED_SONGS].join(","))
    }

    fn indexed_rio() -> (Arc<Client>, Arc<crate::client::tests::Fake>) {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        db::index(&mut c.core.db.lock(), &[], &[], &[song("lib", "Rio", "Duran Duran", "Rio", "", 1982)]).unwrap();
        (c, fake)
    }

    /// A page of a playlist: its songs by title and artist, of `total` entries.
    fn playlist_page(total: usize, songs: &[(&str, &str)]) -> String {
        let items: Vec<serde_json::Value> = songs
            .iter()
            .map(|(title, artist)| serde_json::json!({ "itemV3": { "data": { "entityTypeTrait": { "type": "ENTITY_TYPE_TRACK" }, "identityTrait": { "name": title, "contributors": { "items": [{ "name": artist }] } } } } }))
            .collect();
        serde_json::json!({ "data": { "playlistV2": { "content": { "items": items, "totalCount": total } } } }).to_string()
    }

    const NO_SONGS: &str = r#"{"subsonic-response":{"status":"ok","searchResult3":{}}}"#;

    fn asked_hash(x: &Exchange) -> String {
        let ask: serde_json::Value = serde_json::from_str(x.json.as_deref().unwrap()).unwrap();
        ask["extensions"]["persistedQuery"]["sha256Hash"].as_str().unwrap().to_string()
    }

    fn read(c: &Arc<Client>, link: &str) -> LinkRead {
        block(c.clone().playlist_link_read(link.into())).unwrap()
    }

    fn titles(r: &LinkRead) -> (String, Vec<String>, bool) {
        match r {
            LinkRead::List { list, cut } => (list.name.clone().unwrap(), list.songs.iter().map(|e| e.title.clone()).collect(), *cut),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_long_playlist_is_read_whole_in_pages() {
        let (c, fake) = indexed_rio();
        fake.answer(&long_embed());
        fake.answer(&playlist_page(102, &[("Rio", "Duran Duran")]));
        fake.answer(&playlist_page(102, &[("Nowhere", "Nobody")]));

        let (name, songs, cut) = titles(&read(&c, "https://open.spotify.com/playlist/37i9dQZF1DX4UtSsGT1Sbe"));

        assert_eq!((name.as_str(), songs.len(), songs[101].as_str(), cut), ("Eighties", 102, "Nowhere", false));
        let sent = fake.sent.lock().clone();
        let pages: Vec<&Exchange> = sent.iter().filter(|x| x.url == spotify::PAGES_URL).collect();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].headers.get("Authorization").map(String::as_str), Some("Bearer anon"));
        let offset = |x: &Exchange| serde_json::from_str::<serde_json::Value>(x.json.as_deref().unwrap()).unwrap()["variables"]["offset"].as_u64();
        assert_eq!((offset(pages[0]), offset(pages[1])), (Some(100), Some(101)));
        assert_eq!(asked_hash(pages[0]), ListKind::Playlist.known_hash());
    }

    #[test]
    fn a_query_spotify_no_longer_takes_is_asked_by_todays_hash() {
        let (c, fake) = indexed_rio();
        let today = "a".repeat(64);
        fake.answer(&long_embed());
        fake.answer(r#"{"errors":[{"message":"PersistedQueryNotFound"}]}"#);
        fake.answer(r#"<script src="https://open.spotifycdn.com/cdn/build/mobile-web-player/vendor.js"></script><script src="https://open.spotifycdn.com/cdn/build/mobile-web-player/main.js"></script>"#);
        fake.answer("no queries here");
        fake.answer(&format!(r#"x=new r1.l("queryPlaylist","query","{today}",null)"#));
        fake.answer(&playlist_page(101, &[("Rio", "Duran Duran")]));

        let (_, songs, cut) = titles(&read(&c, "spotify:playlist:37i9dQZF1DX4UtSsGT1Sbe"));

        assert_eq!((songs.len(), cut), (101, false));
        assert!(fake.asked().iter().any(|url| url == "https://open.spotify.com/playlist/37i9dQZF1DX4UtSsGT1Sbe"));
        let sent = fake.sent.lock().clone();
        assert_eq!(sent.iter().filter(|x| x.url == spotify::PAGES_URL).map(asked_hash).collect::<Vec<_>>(), [ListKind::Playlist.known_hash().to_string(), today]);
    }

    #[test]
    fn a_list_spotify_wont_page_is_read_as_far_as_it_goes() {
        let (c, fake) = indexed_rio();
        fake.answer(&long_embed());
        fake.answer(r#"{"errors":[{"message":"PersistedQueryNotFound"}]}"#);
        fake.answer("<html>no scripts</html>");

        let (_, songs, cut) = titles(&read(&c, "spotify:playlist:37i9dQZF1DX4UtSsGT1Sbe"));

        assert_eq!((songs.len(), cut), (100, true));
    }

    #[test]
    fn a_short_link_is_followed_to_its_album() {
        let (c, fake) = indexed_rio();
        fake.answer(r#"<meta property="og:url" content="https://open.spotify.com/album/1B4oPgG5ljWTRxsKcTHAYn?si=x"/>"#);
        fake.answer(&embed(r#"{"title":"Rio","subtitle":"Duran Duran","duration":335000,"entityType":"track"}"#));

        assert_eq!(titles(&read(&c, "https://spotify.link/zLIDHxA0bKb")), ("Eighties".into(), vec!["Rio".into()], false));
        assert_eq!(fake.asked(), ["https://spotify.link/zLIDHxA0bKb".to_string(), "https://open.spotify.com/embed/album/1B4oPgG5ljWTRxsKcTHAYn".to_string()]);
    }

    #[test]
    fn a_link_to_no_list_reads_as_none() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        assert_eq!(read(&c, "https://open.spotify.com/track/37i9dQZF1DX4UtSsGT1Sbe"), LinkRead::NotAList);
        assert!(fake.asked().is_empty());

        fake.answer(r#"<meta property="og:url" content="https://open.spotify.com/track/1B4oPgG5ljWTRxsKcTHAYn"/>"#);
        assert_eq!(read(&c, "https://spotify.link/zLIDHxA0bKb"), LinkRead::NotAList);

        fake.answer("<html>Page not found</html>");
        assert_eq!(read(&c, "spotify:playlist:37i9dQZF1DX4UtSsGT1Sbe"), LinkRead::Unreadable);
    }

    #[test]
    fn songs_are_matched_in_the_index_then_by_search_a_page_at_a_time() {
        let (c, fake) = indexed_rio();
        let mut songs = vec![entry(Some(335), "Duran Duran", "Rio - 2009 Remaster"), entry(Some(240), "Duran Duran", "Planet Earth"), entry(Some(100), "Nobody", "Nowhere")];
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"cover","title":"Planet Earth","artist":"A Tribute","isDir":false},{"id":"srv","title":"Planet Earth","artist":"Duran Duran","isDir":false}]}}}"#);
        fake.answer(NO_SONGS);
        fake.answer(NO_SONGS);

        let got = block(c.clone().playlist_link_match(songs.clone(), 0)).unwrap();

        let ids: Vec<Option<String>> = got.found.into_iter().map(|s| s.map(|s| s.id)).collect();
        assert_eq!((ids, got.next), (vec![Some("lib".into()), Some("srv".into()), None], None));
        let asked = fake.asked();
        assert!(asked[0].contains("search3") && asked[0].contains("query=Duran%20Duran%20Planet%20Earth"), "{}", asked[0]);
        assert!(asked[1].contains("query=Nobody%20Nowhere"), "{}", asked[1]);
        assert!(asked[2].contains("query=Nowhere&"), "its title alone: {}", asked[2]);
        assert_eq!(asked.len(), 3);

        songs = vec![entry(None, "Duran Duran", "Rio"); MATCH_PAGE + 1];
        let first = block(c.clone().playlist_link_match(songs.clone(), 0)).unwrap();
        assert_eq!((first.found.len(), first.next), (MATCH_PAGE, Some(MATCH_PAGE as u32)));
        let last = block(c.clone().playlist_link_match(songs, MATCH_PAGE as u32)).unwrap();
        assert_eq!((last.found.len(), last.next), (1, None));
    }

    #[test]
    fn matching_fails_when_a_search_does() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        fake.fail(crate::transport::FailureKind::Connect);
        assert!(block(c.clone().playlist_link_match(vec![entry(None, "Nobody", "Nowhere")], 0)).is_err());
    }

    #[test]
    fn candidates_put_the_songs_an_entry_names_first() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"cover","title":"Planet Earth","artist":"A Tribute","isDir":false},{"id":"srv","title":"Planet Earth","artist":"Duran Duran","isDir":false}]}}}"#);

        let got = block(c.clone().playlist_import_candidates(entry(None, "Duran Duran", "Planet Earth"), "planet earth".into())).unwrap();

        assert_eq!(got.into_iter().map(|s| s.id).collect::<Vec<_>>(), ["srv", "cover"]);
        assert!(fake.asked()[0].contains("query=planet%20earth") && fake.asked()[0].contains("songCount=20"), "{}", fake.asked()[0]);
    }
}
