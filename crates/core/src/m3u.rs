//! Playlist imports: M3U entries matched against the index, and a public Spotify playlist or album
//! matched in the profile. Parsing and the matching rules are nori-library's.

use std::sync::Arc;

use futures_util::{StreamExt, TryStreamExt};
use nori_library::spotify::{self, ListKind};

use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::transport::{Exchange, NetError};
use crate::{model::*, Core, Result};

pub use nori_library::m3u::*;

/// Searches a link import runs at once.
const SEARCHES_AT_ONCE: usize = 4;

/// What became of a link's import ([`Client::playlist_link_import`]).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum LinkImport {
    /// The link names no Spotify playlist or album.
    NotAList,
    /// Spotify shows no list there: a private or gone playlist, or a page Spotify changed.
    Unreadable,
    /// `found` of the `songs` read are now the playlist `name`, which is made only when some were
    /// found; `cut`: Spotify stopped giving the list's pages, so it may have more songs than were read.
    Imported { name: String, found: u32, songs: u32, cut: bool },
}

impl Core {
    /// The indexed song for each entry (exact artist and title first, then full text); None if unmatched.
    pub(crate) fn m3u_match(&self, entries: Vec<M3uEntry>) -> Result<Vec<Option<Song>>> {
        Ok(entries.iter().map(|e| resolve(&self.db.lock(), e)).collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Reads the public Spotify playlist or album `link` names, whole, and makes a playlist of its songs
    /// this profile has ([`Client::playlist_create`]), each found in the index, else by the profile's search.
    pub async fn playlist_link_import(self: Arc<Self>, link: String) -> NetResult<LinkImport> {
        let (kind, id) = match spotify::link(&link) {
            None => return Ok(LinkImport::NotAList),
            Some(spotify::Link::List(kind, id)) => (kind, id),
            Some(spotify::Link::Short(url)) => match spotify::landed(&self.text_at(url).await?) {
                Some(list) => list,
                None => return Ok(LinkImport::NotAList),
            },
        };
        let Some(list) = spotify::embed_list(&self.text_at(spotify::embed_url(kind, &id)).await?) else { return Ok(LinkImport::Unreadable) };
        let goes_on = list.may_go_on();
        let (mut songs, mut whole) = (list.songs, true);
        if goes_on {
            let (rest, read) = self.spotify_rest(kind, &id, list.token.as_deref().unwrap_or_default(), list.listed).await?;
            songs.extend(rest);
            whole = read;
        }
        let count = songs.len() as u32;
        let found: Vec<Option<Song>> = futures_util::stream::iter(songs).map(|e| self.find_imported(e)).buffered(SEARCHES_AT_ONCE).try_collect().await?;
        let found: Vec<Song> = found.into_iter().flatten().collect();
        let found_count = found.len() as u32;
        if !found.is_empty() {
            self.clone().playlist_create(list.name.clone(), found).await?;
        }
        Ok(LinkImport::Imported { name: list.name, found: found_count, songs: count, cut: !whole })
    }
}

impl Client {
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
    async fn find_imported(&self, e: M3uEntry) -> NetResult<Option<Song>> {
        let indexed = resolve(&self.core.db.lock(), &e)?;
        if indexed.is_some() {
            return Ok(indexed);
        }
        let query = format!("{} {}", plain_title(&e.title), e.artist);
        let page = self.read_now(Read::Search { query: query.trim().to_string(), songs: 10, albums: 0, artists: 0 }).await?;
        Ok(match page {
            Page::Found { v } => pick(v.songs, &e),
            _ => None,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::client::tests::{block, client};
    use crate::client::NetProfile;
    use crate::db;
    use crate::history::tests::song;

    fn entry(duration_s: Option<u32>, artist: &str, title: &str) -> M3uEntry {
        M3uEntry { duration_s, artist: artist.into(), title: title.into(), path: String::new() }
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
        let ids = |entries: Vec<M3uEntry>| -> Vec<Option<String>> { core.m3u_match(entries).unwrap().into_iter().map(|s| s.map(|s| s.id)).collect() };
        let some = |id: &str| Some(id.to_string());

        assert_eq!(
            ids(vec![
                entry(Some(1020), "Pink Floyd", "Dogs"),     // exact, duration picks the studio cut
                entry(None, "pink floyd", "DOGS"),       // exact without a duration: the first
                entry(None, "BJÖRK", "jóga"),            // unicode case folding
                entry(None, "Bjork", "Joga"),            // diacritics via the full-text index
                entry(None, "Miles Davis", "So What"),   // not exact, every word matches
                entry(Some(2000), "", "Dogs"),               // title only
                entry(None, "Pink Floid", "Dogs"),       // misspelt artist: exact title
                entry(None, "Miles Davis", "So"),        // a shortened title whose words all match
                entry(None, "Nobody", "Nothing"),
                entry(None, "", ""),
                entry(None, "", "\"' OR * NEAR("),
            ]),
            [some("studio"), some("live"), some("joga"), some("joga"), some("remaster"), some("studio"), some("live"), some("remaster"), None, None, None]
        );
        assert!(core.m3u_match(vec![]).unwrap().is_empty());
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

    #[test]
    fn a_long_playlist_is_read_whole_in_pages() {
        let (c, fake) = indexed_rio();
        fake.answer(&long_embed());
        fake.answer(&playlist_page(102, &[("Rio", "Duran Duran")]));
        fake.answer(&playlist_page(102, &[("Nowhere", "Nobody")]));
        fake.answer(NO_SONGS);
        fake.answer(crate::client::tests::OK);

        let got = block(c.clone().playlist_link_import("https://open.spotify.com/playlist/37i9dQZF1DX4UtSsGT1Sbe".into())).unwrap();

        assert_eq!(got, LinkImport::Imported { name: "Eighties".into(), found: 101, songs: 102, cut: false });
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
        fake.answer(crate::client::tests::OK);

        let got = block(c.clone().playlist_link_import("spotify:playlist:37i9dQZF1DX4UtSsGT1Sbe".into())).unwrap();

        assert_eq!(got, LinkImport::Imported { name: "Eighties".into(), found: 101, songs: 101, cut: false });
        assert!(fake.asked().contains(&"https://open.spotify.com/playlist/37i9dQZF1DX4UtSsGT1Sbe".to_string()));
        let sent = fake.sent.lock().clone();
        assert_eq!(sent.iter().filter(|x| x.url == spotify::PAGES_URL).map(asked_hash).collect::<Vec<_>>(), [ListKind::Playlist.known_hash().to_string(), today]);
    }

    #[test]
    fn a_list_spotify_wont_page_is_imported_as_far_as_it_was_read() {
        let (c, fake) = indexed_rio();
        fake.answer(&long_embed());
        fake.answer(r#"{"errors":[{"message":"PersistedQueryNotFound"}]}"#);
        fake.answer("<html>no scripts</html>");
        fake.answer(crate::client::tests::OK);

        let got = block(c.clone().playlist_link_import("spotify:playlist:37i9dQZF1DX4UtSsGT1Sbe".into())).unwrap();

        assert_eq!(got, LinkImport::Imported { name: "Eighties".into(), found: 100, songs: 100, cut: true });
    }

    #[test]
    fn a_short_link_is_followed_to_its_album() {
        let (c, fake) = indexed_rio();
        fake.answer(r#"<meta property="og:url" content="https://open.spotify.com/album/1B4oPgG5ljWTRxsKcTHAYn?si=x"/>"#);
        fake.answer(&embed(r#"{"title":"Rio","subtitle":"Duran Duran","duration":335000,"entityType":"track"}"#));
        fake.answer(crate::client::tests::OK);

        let got = block(c.clone().playlist_link_import("https://spotify.link/zLIDHxA0bKb".into())).unwrap();

        assert_eq!(got, LinkImport::Imported { name: "Eighties".into(), found: 1, songs: 1, cut: false });
        assert_eq!(fake.asked()[..2], ["https://spotify.link/zLIDHxA0bKb".to_string(), "https://open.spotify.com/embed/album/1B4oPgG5ljWTRxsKcTHAYn".to_string()]);
    }

    #[test]
    fn a_link_import_finds_songs_in_the_index_then_by_search() {
        let (c, fake) = indexed_rio();
        fake.answer(&embed(
            r#"{"title":"Rio - 2009 Remaster","subtitle":"Duran Duran","duration":335000,"entityType":"track"},
               {"title":"Planet Earth","subtitle":"Duran Duran","duration":240000,"entityType":"track"},
               {"title":"Nowhere","subtitle":"Nobody","duration":100000,"entityType":"track"}"#,
        ));
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"cover","title":"Planet Earth","artist":"A Tribute","isDir":false},{"id":"srv","title":"Planet Earth","artist":"Duran Duran","isDir":false}]}}}"#);
        fake.answer(NO_SONGS);
        fake.answer(crate::client::tests::OK);

        let got = block(c.clone().playlist_link_import("https://open.spotify.com/playlist/37i9dQZF1DX4UtSsGT1Sbe?si=x".into())).unwrap();

        assert_eq!(got, LinkImport::Imported { name: "Eighties".into(), found: 2, songs: 3, cut: false });
        let asked = fake.asked();
        assert_eq!(asked[0], "https://open.spotify.com/embed/playlist/37i9dQZF1DX4UtSsGT1Sbe");
        assert!(asked[1].contains("search3") && asked[1].contains("query=Planet%20Earth%20Duran%20Duran"), "{}", asked[1]);
        assert!(asked[2].contains("search3") && asked[2].contains("query=Nowhere%20Nobody"), "{}", asked[2]);
        assert!(asked[3].contains("createPlaylist") && asked[3].contains("name=Eighties") && asked[3].contains("songId=lib") && asked[3].contains("songId=srv"), "{}", asked[3]);
        assert_eq!(asked.len(), 4);
    }

    #[test]
    fn a_link_import_makes_nothing_without_a_list_or_a_song() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        let import = |link: &str| block(c.clone().playlist_link_import(link.into())).unwrap();
        assert_eq!(import("https://open.spotify.com/track/37i9dQZF1DX4UtSsGT1Sbe"), LinkImport::NotAList);
        assert!(fake.asked().is_empty());

        fake.answer(r#"<meta property="og:url" content="https://open.spotify.com/track/1B4oPgG5ljWTRxsKcTHAYn"/>"#);
        assert_eq!(import("https://spotify.link/zLIDHxA0bKb"), LinkImport::NotAList);

        fake.answer("<html>Page not found</html>");
        assert_eq!(import("spotify:playlist:37i9dQZF1DX4UtSsGT1Sbe"), LinkImport::Unreadable);

        fake.answer(&embed(r#"{"title":"Nowhere","subtitle":"Nobody","duration":1000,"entityType":"track"}"#));
        fake.answer(NO_SONGS);
        assert_eq!(import("spotify:playlist:37i9dQZF1DX4UtSsGT1Sbe"), LinkImport::Imported { name: "Eighties".into(), found: 0, songs: 1, cut: false });
        assert!(!fake.asked().iter().any(|u| u.contains("createPlaylist")));
    }

    #[test]
    fn a_link_import_fails_when_a_search_does() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        fake.answer(&embed(r#"{"title":"Nowhere","subtitle":"Nobody","duration":1000,"entityType":"track"}"#));
        fake.fail(crate::transport::FailureKind::Connect);
        assert!(block(c.clone().playlist_link_import("spotify:playlist:37i9dQZF1DX4UtSsGT1Sbe".into())).is_err());
        assert!(!fake.asked().iter().any(|u| u.contains("createPlaylist")));
    }
}
