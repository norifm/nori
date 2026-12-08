//! Playlist imports: M3U entries matched against the index, and a public Spotify playlist matched in the
//! profile. Parsing and the matching rules are nori-library's.

use std::sync::Arc;

use futures_util::{StreamExt, TryStreamExt};
use nori_library::spotify;

use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::transport::NetError;
use crate::{model::*, Core, Result};

pub use nori_library::m3u::*;

/// Searches a link import runs at once.
const SEARCHES_AT_ONCE: usize = 4;

/// What became of a playlist link's import ([`Client::playlist_link_import`]).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum LinkImport {
    /// The link names no Spotify playlist.
    NotAPlaylist,
    /// Spotify's page holds no playlist: it is private or gone, or Spotify changed the page.
    Unreadable,
    /// `found` of the `songs` read are now the playlist `name`, which is made only when some were
    /// found; `cut`: the playlist may have more songs than were read.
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
    /// Reads the public Spotify playlist `link` names and makes a playlist of its songs this profile has
    /// ([`Client::playlist_create`]), each found in the index, else by the profile's search.
    pub async fn playlist_link_import(self: Arc<Self>, link: String) -> NetResult<LinkImport> {
        let Some(id) = spotify::playlist_id(&link) else { return Ok(LinkImport::NotAPlaylist) };
        let page = self.transport.get(spotify::embed_url(&id), 0).await?;
        if !(200..300).contains(&page.status) {
            return Err(NetError::Http { status: page.status });
        }
        let Some(list) = spotify::embed_playlist(&String::from_utf8_lossy(&page.body)) else { return Ok(LinkImport::Unreadable) };
        let songs = list.songs.len() as u32;
        let found: Vec<Option<Song>> = futures_util::stream::iter(list.songs).map(|e| self.find_imported(e)).buffered(SEARCHES_AT_ONCE).try_collect().await?;
        let found: Vec<Song> = found.into_iter().flatten().collect();
        let count = found.len() as u32;
        if !found.is_empty() {
            self.clone().playlist_create(list.name.clone(), found).await?;
        }
        Ok(LinkImport::Imported { name: list.name, found: count, songs, cut: list.cut })
    }
}

impl Client {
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
        format!(r#"<script id="__NEXT_DATA__" type="application/json">{{"props":{{"pageProps":{{"state":{{"data":{{"entity":{{"name":"Eighties","trackList":[{tracks}]}}}}}}}}}}}}</script>"#)
    }

    #[test]
    fn a_link_import_finds_songs_in_the_index_then_by_search() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        db::index(&mut c.core.db.lock(), &[], &[], &[song("lib", "Rio", "Duran Duran", "Rio", "", 1982)]).unwrap();
        fake.answer(&embed(
            r#"{"title":"Rio - 2009 Remaster","subtitle":"Duran Duran","duration":335000,"entityType":"track"},
               {"title":"Planet Earth","subtitle":"Duran Duran","duration":240000,"entityType":"track"},
               {"title":"Nowhere","subtitle":"Nobody","duration":100000,"entityType":"track"}"#,
        ));
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"cover","title":"Planet Earth","artist":"A Tribute","isDir":false},{"id":"srv","title":"Planet Earth","artist":"Duran Duran","isDir":false}]}}}"#);
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{}}}"#);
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
    fn a_link_import_makes_nothing_without_a_playlist_or_a_song() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        let import = |link: &str| block(c.clone().playlist_link_import(link.into())).unwrap();
        assert_eq!(import("https://open.spotify.com/album/37i9dQZF1DX4UtSsGT1Sbe"), LinkImport::NotAPlaylist);
        assert!(fake.asked().is_empty());

        fake.answer("<html>Page not found</html>");
        assert_eq!(import("spotify:playlist:37i9dQZF1DX4UtSsGT1Sbe"), LinkImport::Unreadable);

        fake.answer(&embed(r#"{"title":"Nowhere","subtitle":"Nobody","duration":1000,"entityType":"track"}"#));
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{}}}"#);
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
