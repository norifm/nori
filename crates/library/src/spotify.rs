//! A public Spotify playlist or album, read without an account: its link (a short `spotify.link` one is
//! followed to the page it lands on), its embed page (the player other sites embed: the name, the first
//! [`EMBED_SONGS`] songs and an anonymous token), then the rest a page at a time through the queries
//! Spotify's own web player sends with that token. And the lists of the account's data export.

use nori_model::model::M3uEntry;

use crate::m3u::ImportList;
use serde_json::{json, Value};

/// How many songs an embed page lists; a longer list's rest is read in pages ([`page_ask`]).
pub const EMBED_SONGS: usize = 100;

/// Songs asked for in one page.
pub const PAGE_SONGS: usize = 100;

/// Where the web player's queries go.
pub const PAGES_URL: &str = "https://api-partner.spotify.com/pathfinder/v1/query";

/// What a link names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    Playlist,
    Album,
}

impl ListKind {
    fn path(self) -> &'static str {
        match self {
            ListKind::Playlist => "playlist",
            ListKind::Album => "album",
        }
    }

    /// The web player's query that pages it.
    fn query(self) -> &'static str {
        match self {
            ListKind::Playlist => "queryPlaylist",
            ListKind::Album => "queryAlbum",
        }
    }

    /// The query's hash as the web player sent it when this was written; [`hash_in`] finds today's when
    /// Spotify no longer takes it.
    pub fn known_hash(self) -> &'static str {
        match self {
            ListKind::Playlist => "03f129738e6fb8937057a22e59d456fea9583fcc4500ab4abc83532ca0fd992b",
            ListKind::Album => "25c414874df3152467af0bd43ca50325aeadd4b27b4e6f0b87f7c056a9536b92",
        }
    }
}

/// A link to a list, or a short link to follow to one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    List(ListKind, String),
    /// `spotify.link/…` or `spotify.app.link/…`: the page it lands on names the list ([`landed`]).
    Short(String),
}

/// What `text` links to: `open.spotify.com/(intl-xx/)(embed/)playlist|album/<id>`,
/// `spotify:(user:<name>:)playlist|album:<id>`, or a short link. None for anything else (a song, an
/// artist, another site).
pub fn link(text: &str) -> Option<Link> {
    let text = text.trim();
    let list = |kind: &str, id: &str| {
        let kind = match kind {
            "playlist" => ListKind::Playlist,
            "album" => ListKind::Album,
            _ => return None,
        };
        (id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| Link::List(kind, id.to_string()))
    };
    if let Some(uri) = text.strip_prefix("spotify:") {
        let parts: Vec<&str> = uri.split(':').collect();
        let at = parts.iter().position(|p| matches!(*p, "playlist" | "album"))?;
        return list(parts[at], parts.get(at + 1)?);
    }
    let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")).unwrap_or(text);
    let (host, path) = rest.split_once('/')?;
    let path = path.split(['?', '#']).next()?;
    match host {
        "open.spotify.com" => {
            let mut parts = path.split('/').filter(|p| !p.is_empty() && !p.starts_with("intl-") && *p != "embed");
            list(parts.next()?, parts.next()?)
        }
        "spotify.link" | "spotify.app.link" if !path.is_empty() && !path.contains('/') => Some(Link::Short(format!("https://{host}/{path}"))),
        _ => None,
    }
}

/// The list a short link's landing page names: Spotify's own page by its `og:url`, the short link
/// service's page, which sends a browser on by script, by the first list it links to.
pub fn landed(html: &str) -> Option<(ListKind, String)> {
    let list = |url: &str| match link(url)? {
        Link::List(kind, id) => Some((kind, id)),
        Link::Short(_) => None,
    };
    let og = html.find(r#"<meta property="og:url" content=""#).and_then(|at| html[at..].split('"').nth(3));
    match og {
        Some(url) => list(url),
        None => html.split("https://open.spotify.com/").skip(1).find_map(|rest| list(&format!("https://open.spotify.com/{}", rest.split(['"', '\'', ' ', '<']).next()?))),
    }
}

pub fn embed_url(kind: ListKind, id: &str) -> String {
    format!("https://open.spotify.com/embed/{}/{id}", kind.path())
}

/// The list's own page, whose scripts hold the web player's queries ([`script_urls`]).
pub fn page_url(kind: ListKind, id: &str) -> String {
    format!("https://open.spotify.com/{}/{id}", kind.path())
}

/// A list as its embed page has it.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbedList {
    pub name: String,
    pub songs: Vec<M3uEntry>,
    /// Entries listed, songs or not: past [`EMBED_SONGS`] the list may go on.
    pub listed: usize,
    /// The anonymous token its player reads with, which the pages take.
    pub token: Option<String>,
}

impl EmbedList {
    /// It lists as many as an embed page shows: the rest, if any, is read in pages.
    pub fn may_go_on(&self) -> bool {
        self.listed >= EMBED_SONGS
    }
}

/// The list in an embed page's data; None when the page holds none (a private or gone playlist, or a
/// page Spotify changed).
pub fn embed_list(html: &str) -> Option<EmbedList> {
    let start = html.find(r#"<script id="__NEXT_DATA__" type="application/json">"#)?;
    let data = &html[start..];
    let data = &data[data.find('>')? + 1..];
    let data: Value = serde_json::from_str(&data[..data.find("</script>")?]).ok()?;
    let state = data.pointer("/props/pageProps/state")?;
    let entity = state.pointer("/data/entity")?;
    let tracks = entity.get("trackList")?.as_array()?;
    Some(EmbedList {
        name: entity.get("name")?.as_str()?.trim().to_string(),
        songs: tracks.iter().filter(|t| t["entityType"] == "track").filter_map(embed_song).collect(),
        listed: tracks.len(),
        token: state.pointer("/settings/session/accessToken").and_then(Value::as_str).map(str::to_string),
    })
}

/// A track's title, first artist and length. Its artists are one line, parted by a comma and a
/// no-break space, so a name with a comma of its own ("Earth, Wind & Fire") stays whole.
fn embed_song(t: &Value) -> Option<M3uEntry> {
    let artist = t["subtitle"].as_str().unwrap_or("").split(",\u{a0}").next().unwrap_or("");
    entry(t["title"].as_str()?, artist, t["duration"].as_u64())
}

fn entry(title: &str, artist: &str, duration_ms: Option<u64>) -> Option<M3uEntry> {
    let duration_s = duration_ms.filter(|ms| *ms > 0).map(|ms| ((ms + 500) / 1000) as u32);
    let title = title.trim();
    (!title.is_empty()).then(|| M3uEntry { duration_s, artist: artist.trim().into(), title: title.into(), path: String::new() })
}

/// The body of the query for `limit` entries of a list from `offset`, by the query's `hash`.
pub fn page_ask(kind: ListKind, id: &str, offset: usize, limit: usize, hash: &str) -> String {
    json!({
        "variables": { "uri": format!("spotify:{}:{id}", kind.path()), "offset": offset, "limit": limit },
        "operationName": kind.query(),
        "extensions": { "persistedQuery": { "version": 1, "sha256Hash": hash } },
    })
    .to_string()
}

/// One page of a list.
#[derive(Debug, Clone, PartialEq)]
pub struct ListPage {
    pub songs: Vec<M3uEntry>,
    /// Entries on the page, songs or not: where the next page starts.
    pub entries: usize,
    /// Entries in the whole list.
    pub total: usize,
}

/// The page a query answered; None for an answer without one (an error, a query Spotify no longer
/// takes).
pub fn list_page(kind: ListKind, body: &[u8]) -> Option<ListPage> {
    let data: Value = serde_json::from_slice(body).ok()?;
    let (content, items) = match kind {
        ListKind::Playlist => (data.pointer("/data/playlistV2/content")?, "/data/playlistV2/content/items"),
        ListKind::Album => (data.pointer("/data/albumUnion/tracksV2")?, "/data/albumUnion/tracksV2/items"),
    };
    let items = data.pointer(items)?.as_array()?;
    let songs = items.iter().filter_map(|i| match kind {
        ListKind::Playlist => playlist_song(i.pointer("/itemV3/data")?),
        ListKind::Album => album_song(i.get("track")?),
    });
    Some(ListPage { songs: songs.collect(), entries: items.len(), total: content.get("totalCount")?.as_u64()? as usize })
}

fn playlist_song(d: &Value) -> Option<M3uEntry> {
    if d.pointer("/entityTypeTrait/type")? != "ENTITY_TYPE_TRACK" {
        return None;
    }
    let artist = d.pointer("/identityTrait/contributors/items/0/name").and_then(Value::as_str).unwrap_or("");
    let seconds = d.pointer("/consumptionExperienceTrait/duration/seconds").and_then(Value::as_u64);
    entry(d.pointer("/identityTrait/name")?.as_str()?, artist, seconds.map(|s| s * 1000))
}

fn album_song(t: &Value) -> Option<M3uEntry> {
    let artist = t.pointer("/artists/items/0/profile/name").and_then(Value::as_str).unwrap_or("");
    entry(t.get("name")?.as_str()?, artist, t.pointer("/duration/totalMilliseconds").and_then(Value::as_u64))
}

/// The web player's scripts a list's page loads.
pub fn script_urls(html: &str) -> Vec<String> {
    html.split(r#"src=""#)
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .filter(|s| s.starts_with("https://open.spotifycdn.com/cdn/build/") && s.ends_with(".js"))
        .map(str::to_string)
        .collect()
}

/// The hash of the query that pages `kind`, as a web player script names it.
pub fn hash_in(script: &str, kind: ListKind) -> Option<String> {
    let named = format!(r#""{}","query",""#, kind.query());
    let hash = script.get(script.find(&named)? + named.len()..)?.get(..64)?;
    hash.bytes().all(|b| b.is_ascii_hexdigit()).then(|| hash.to_string())
}

/// The lists of a Spotify data export (Account → Privacy → Download your data): its zip, or one of
/// its JSON files. Each `Playlist*.json` playlist by its name, and `YourLibrary.json`'s liked songs
/// with no name; none in any other zip or JSON. None when `bytes` are neither.
pub fn export_lists(bytes: &[u8]) -> Option<Vec<ImportList>> {
    if !bytes.starts_with(b"PK") {
        return Some(export_file(&serde_json::from_slice(bytes).ok()?).unwrap_or_default());
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    let mut names: Vec<String> = zip.file_names().flatten().filter(|n| export_part(n)).map(String::from).collect();
    names.sort();
    let mut lists = Vec::new();
    for name in names {
        let mut text = Vec::new();
        // A file longer than any export's is cut, and no JSON then: a small zip can hold many GB of zeros.
        std::io::Read::read_to_end(&mut std::io::Read::take(zip.by_name(&name).ok()?, EXPORT_FILE_MOST), &mut text).ok()?;
        lists.extend(serde_json::from_slice(&text).ok().and_then(|v| export_file(&v)).unwrap_or_default());
    }
    // Liked songs first, as Spotify lists them.
    lists.sort_by_key(|l| l.name.is_some());
    Some(lists)
}

const EXPORT_FILE_MOST: u64 = 64 << 20;

/// Whether a file of the export's zip holds lists: `Playlist1.json` and on, `YourLibrary.json`.
fn export_part(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    file == "YourLibrary.json" || (file.starts_with("Playlist") && file.ends_with(".json"))
}

/// The lists of one export file: a `playlists` array, or a library's `tracks`.
fn export_file(v: &Value) -> Option<Vec<ImportList>> {
    let text = |o: &Value, keys: &[&str]| keys.iter().find_map(|k| o.get(*k)?.as_str()).unwrap_or_default().trim().to_string();
    let entry = |t: &Value| {
        let title = text(t, &["trackName", "track"]);
        (!title.is_empty()).then(|| M3uEntry { duration_s: None, artist: text(t, &["artistName", "artist"]), title, path: String::new() })
    };
    if let Some(playlists) = v.get("playlists").and_then(Value::as_array) {
        let lists = playlists.iter().filter_map(|p| {
            let songs = p.get("items")?.as_array()?.iter().filter_map(|i| entry(i.get("track")?)).collect();
            Some(ImportList { name: Some(text(p, &["name"])), songs })
        });
        return Some(lists.collect());
    }
    let liked: Vec<M3uEntry> = v.get("tracks")?.as_array()?.iter().filter_map(entry).collect();
    Some(if liked.is_empty() { Vec::new() } else { vec![ImportList { name: None, songs: liked }] })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(title: &str, artist: &str, duration_s: Option<u32>) -> M3uEntry {
        M3uEntry { duration_s, artist: artist.into(), title: title.into(), path: String::new() }
    }

    #[test]
    fn reads_links() {
        let playlist = Some(Link::List(ListKind::Playlist, "37i9dQZF1DXcBWIGoYBM5M".into()));
        let album = Some(Link::List(ListKind::Album, "1B4oPgG5ljWTRxsKcTHAYn".into()));
        for (text, named) in [
            ("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M", &playlist),
            (" https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M?si=abc123&pt=x ", &playlist),
            ("open.spotify.com/intl-de/playlist/37i9dQZF1DXcBWIGoYBM5M", &playlist),
            ("https://open.spotify.com/embed/playlist/37i9dQZF1DXcBWIGoYBM5M#top", &playlist),
            ("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M", &playlist),
            ("spotify:user:spotify:playlist:37i9dQZF1DXcBWIGoYBM5M", &playlist),
            ("https://open.spotify.com/album/1B4oPgG5ljWTRxsKcTHAYn?si=x", &album),
            ("spotify:album:1B4oPgG5ljWTRxsKcTHAYn", &album),
        ] {
            assert_eq!(&link(text), named, "{text}");
        }
        assert_eq!(link("https://spotify.link/zLIDHxA0bKb"), Some(Link::Short("https://spotify.link/zLIDHxA0bKb".into())));
        assert_eq!(link("spotify.app.link/zLIDHxA0bKb?_p=c8"), Some(Link::Short("https://spotify.app.link/zLIDHxA0bKb".into())));
        for text in [
            "https://open.spotify.com/track/37i9dQZF1DXcBWIGoYBM5M",
            "https://open.spotify.com/artist/37i9dQZF1DXcBWIGoYBM5M",
            "https://open.spotify.com/playlist/short",
            "https://example.com/playlist/37i9dQZF1DXcBWIGoYBM5M",
            "spotify:track:37i9dQZF1DXcBWIGoYBM5M",
            "https://spotify.link/",
            "",
        ] {
            assert_eq!(link(text), None, "{text}");
        }
    }

    #[test]
    fn a_short_links_page_names_its_list() {
        let html = r#"<head><meta property="og:title" content="Road trip"/><meta property="og:url" content="https://open.spotify.com/playlist/7JmS9HKd8g6jNDqFnb1eMe?pi=a--40RIH-iQfOc"/></head>"#;
        assert_eq!(landed(html), Some((ListKind::Playlist, "7JmS9HKd8g6jNDqFnb1eMe".into())));
        assert_eq!(landed(r#"<meta property="og:url" content="https://open.spotify.com/track/7JmS9HKd8g6jNDqFnb1eMe"/>"#), None);
        // The short link service's own page, as it answers some clients in place of a redirect.
        let branch = r#"<a href="https://open.spotify.com/">Spotify</a> You can also <a class="secondary-action" href="https://open.spotify.com/playlist/7JmS9HKd8g6jNDqFnb1eMe?si=vcyKW6ykRn66oiRYeeXBzA&pi=a--40RIH-iQfOc">open it</a>
            window.top.location = validateProtocol("https://open.spotify.com/playlist/7JmS9HKd8g6jNDqFnb1eMe?si=vcyKW6ykRn66oiRYeeXBzA");"#;
        assert_eq!(landed(branch), Some((ListKind::Playlist, "7JmS9HKd8g6jNDqFnb1eMe".into())));
        assert_eq!(landed("<html></html>"), None);
    }

    fn embed(name: &str, tracks: &str) -> String {
        format!(
            r#"<html><script>x</script><script id="__NEXT_DATA__" type="application/json">{{"props":{{"pageProps":{{"state":{{"data":{{"entity":{{"type":"playlist","name":"{name}","trackList":[{tracks}]}}}},"settings":{{"session":{{"accessToken":"anon","isAnonymous":true}}}}}}}}}}}}</script></html>"#
        )
    }

    #[test]
    fn reads_an_embed_pages_songs() {
        let html = embed(
            " All Out 80s ",
            r#"{"title":"Sweet Dreams (Are Made of This) - 2005 Remaster","subtitle":"Eurythmics, Annie Lennox, Dave Stewart","duration":216933,"entityType":"track"},
               {"title":"September","subtitle":"Earth, Wind & Fire","duration":215000,"entityType":"track"},
               {"title":"A show","subtitle":"Someone","duration":1000,"entityType":"episode"},
               {"title":"No length","subtitle":"","duration":0,"entityType":"track"}"#,
        );
        let l = embed_list(&html).unwrap();
        assert_eq!((l.name.as_str(), l.listed, l.token.as_deref(), l.may_go_on()), ("All Out 80s", 4, Some("anon"), false));
        assert_eq!(l.songs, vec![song("Sweet Dreams (Are Made of This) - 2005 Remaster", "Eurythmics", Some(217)), song("September", "Earth, Wind & Fire", Some(215)), song("No length", "", None)]);

        let track = r#"{"title":"T","subtitle":"A","duration":1000,"entityType":"track"}"#;
        assert!(embed_list(&embed("Long", &vec![track; EMBED_SONGS].join(","))).unwrap().may_go_on());

        assert_eq!(embed_list("<html>Something went wrong</html>"), None);
        assert_eq!(embed_list(r#"<script id="__NEXT_DATA__" type="application/json">{"props":{}}</script>"#), None);
    }

    #[test]
    fn asks_for_a_page() {
        let ask: Value = serde_json::from_str(&page_ask(ListKind::Album, "1B4oPgG5ljWTRxsKcTHAYn", 100, 50, "abc")).unwrap();
        assert_eq!(
            ask,
            json!({
                "variables": { "uri": "spotify:album:1B4oPgG5ljWTRxsKcTHAYn", "offset": 100, "limit": 50 },
                "operationName": "queryAlbum",
                "extensions": { "persistedQuery": { "version": 1, "sha256Hash": "abc" } },
            })
        );
    }

    fn playlist_page(total: usize, items: &[(&str, &str, u64, &str)]) -> String {
        let items: Vec<Value> = items
            .iter()
            .map(|(title, artist, seconds, kind)| {
                json!({ "itemV3": { "data": {
                    "entityTypeTrait": { "type": kind },
                    "identityTrait": { "name": title, "contributors": { "items": [{ "name": artist }] } },
                    "consumptionExperienceTrait": { "duration": { "seconds": seconds } },
                } } })
            })
            .collect();
        json!({ "data": { "playlistV2": { "content": { "items": items, "totalCount": total } } } }).to_string()
    }

    #[test]
    fn reads_a_page_of_a_playlist_and_of_an_album() {
        let body = playlist_page(150, &[("Never Too Much", "Luther Vandross", 230, "ENTITY_TYPE_TRACK"), ("A show", "Host", 10, "ENTITY_TYPE_EPISODE")]);
        assert_eq!(list_page(ListKind::Playlist, body.as_bytes()), Some(ListPage { songs: vec![song("Never Too Much", "Luther Vandross", Some(230))], entries: 2, total: 150 }));

        let body = json!({ "data": { "albumUnion": { "tracksV2": { "totalCount": 7, "items": [
            { "track": { "name": "Don't You Know That?", "artists": { "items": [{ "profile": { "name": "Luther Vandross" } }] }, "duration": { "totalMilliseconds": 242916 } } },
        ] } } } });
        assert_eq!(list_page(ListKind::Album, body.to_string().as_bytes()), Some(ListPage { songs: vec![song("Don't You Know That?", "Luther Vandross", Some(243))], entries: 1, total: 7 }));

        assert_eq!(list_page(ListKind::Playlist, br#"{"errors":[{"message":"PersistedQueryNotFound"}]}"#), None);
        assert_eq!(list_page(ListKind::Playlist, b""), None);
    }

    #[test]
    fn finds_the_query_hash_in_the_web_players_script() {
        let page = r#"<script src="https://open.spotifycdn.com/cdn/js/gtm.96d60fd6.js"></script><script src="https://open.spotifycdn.com/cdn/build/mobile-web-player/mobile-web-player.20d46982.js"></script><script src="https://open.spotifycdn.com/cdn/build/mobile-web-player/vendor~mobile-web-player.e25934a3.js"></script>"#;
        assert_eq!(
            script_urls(page),
            ["https://open.spotifycdn.com/cdn/build/mobile-web-player/mobile-web-player.20d46982.js", "https://open.spotifycdn.com/cdn/build/mobile-web-player/vendor~mobile-web-player.e25934a3.js"]
        );
        let hash = "0".repeat(63) + "f";
        let script = format!(r#"al=new r1.l("queryPlaylist","query","{hash}",null),r5=new r1.l("queryAlbum","query","nothex",null)"#);
        assert_eq!(hash_in(&script, ListKind::Playlist), Some(hash));
        assert_eq!(hash_in(&script, ListKind::Album), None);
        assert_eq!(hash_in("nothing here", ListKind::Playlist), None);
    }

    #[test]
    fn reads_a_data_exports_playlists_and_liked_songs() {
        let playlists = r#"{"playlists":[{"name":"Road trip","lastModifiedDate":"2024-05-01","items":[
            {"track":{"trackName":"Rio","artistName":"Duran Duran","albumName":"Rio","trackUri":"spotify:track:1"},"episode":null},
            {"track":null,"episode":{"episodeName":"A show"}},
            {"track":{"trackName":"Jóga","artistName":"Björk","albumName":"Homogenic"}}]}]}"#;
        let library = r#"{"tracks":[{"artist":"Eurythmics","album":"Touch","track":"Here Comes the Rain Again","uri":"spotify:track:2"}],"albums":[]}"#;
        let zip = {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for (name, text) in [("Spotify Account Data/Playlist1.json", playlists), ("Spotify Account Data/YourLibrary.json", library), ("Spotify Account Data/Userdata.json", r#"{"tracks":[{"track":"Not a song"}]}"#)] {
                w.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                std::io::Write::write_all(&mut w, text.as_bytes()).unwrap();
            }
            w.finish().unwrap().into_inner()
        };
        let song = |artist: &str, title: &str| M3uEntry { duration_s: None, artist: artist.into(), title: title.into(), path: String::new() };
        let liked = ImportList { name: None, songs: vec![song("Eurythmics", "Here Comes the Rain Again")] };
        let road = ImportList { name: Some("Road trip".into()), songs: vec![song("Duran Duran", "Rio"), song("Björk", "Jóga")] };

        assert_eq!(export_lists(&zip), Some(vec![liked.clone(), road.clone()]));
        assert_eq!(export_lists(playlists.as_bytes()), Some(vec![road]));
        assert_eq!(export_lists(library.as_bytes()), Some(vec![liked]));
        assert_eq!(export_lists(br#"{"other":1}"#), Some(vec![]));
        assert_eq!(export_lists(b"#EXTM3U\nrio.mp3"), None);
    }
}
