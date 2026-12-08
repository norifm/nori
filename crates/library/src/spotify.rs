//! A public Spotify playlist read from its embed page (the player other sites embed), which needs no
//! account: its name and songs, at most the first [`EMBED_SONGS`].

use nori_model::model::M3uEntry;
use serde_json::Value;

/// How many songs an embed page lists; a longer playlist's are cut there.
pub const EMBED_SONGS: usize = 100;

/// A playlist as its embed page lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbedPlaylist {
    pub name: String,
    pub songs: Vec<M3uEntry>,
    /// It lists [`EMBED_SONGS`]: the playlist may have more.
    pub cut: bool,
}

/// The playlist id a link names: `open.spotify.com/(intl-xx/)(embed/)playlist/<id>` or
/// `spotify:(user:<name>:)playlist:<id>`.
pub fn playlist_id(link: &str) -> Option<String> {
    let link = link.trim();
    let id = if let Some(uri) = link.strip_prefix("spotify:") {
        uri.split(':').skip_while(|p| *p != "playlist").nth(1)?
    } else {
        let rest = link.strip_prefix("https://").or_else(|| link.strip_prefix("http://")).unwrap_or(link);
        let path = rest.strip_prefix("open.spotify.com/")?;
        let path = path.split(['?', '#']).next()?;
        path.split('/').skip_while(|p| *p != "playlist").nth(1)?
    };
    (id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| id.to_string())
}

pub fn embed_url(id: &str) -> String {
    format!("https://open.spotify.com/embed/playlist/{id}")
}

/// The playlist in an embed page's data; None when the page holds none (Spotify changed it).
pub fn embed_playlist(html: &str) -> Option<EmbedPlaylist> {
    let start = html.find(r#"<script id="__NEXT_DATA__" type="application/json">"#)?;
    let data = &html[start..];
    let data = &data[data.find('>')? + 1..];
    let data: Value = serde_json::from_str(&data[..data.find("</script>")?]).ok()?;
    let entity = data.pointer("/props/pageProps/state/data/entity")?;
    let tracks = entity.get("trackList")?.as_array()?;
    let songs: Vec<M3uEntry> = tracks.iter().filter(|t| t["entityType"] == "track").filter_map(song).collect();
    Some(EmbedPlaylist { name: entity.get("name")?.as_str()?.to_string(), cut: tracks.len() >= EMBED_SONGS, songs })
}

/// A track's title, first artist and length. Its artists are one line, parted by a comma and a
/// no-break space, so a name with a comma of its own ("Earth, Wind & Fire") stays whole.
fn song(t: &Value) -> Option<M3uEntry> {
    let title = t["title"].as_str()?.trim();
    let artist = t["subtitle"].as_str().unwrap_or("").split(",\u{a0}").next().unwrap_or("").trim();
    let duration_s = t["duration"].as_u64().filter(|ms| *ms > 0).map(|ms| ((ms + 500) / 1000) as u32);
    (!title.is_empty()).then(|| M3uEntry { duration_s, artist: artist.into(), title: title.into(), path: String::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_playlist_links() {
        let id = "37i9dQZF1DXcBWIGoYBM5M";
        for link in [
            "https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M",
            " https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M?si=abc123&pt=x ",
            "open.spotify.com/intl-de/playlist/37i9dQZF1DXcBWIGoYBM5M",
            "https://open.spotify.com/embed/playlist/37i9dQZF1DXcBWIGoYBM5M#top",
            "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M",
            "spotify:user:spotify:playlist:37i9dQZF1DXcBWIGoYBM5M",
        ] {
            assert_eq!(playlist_id(link).as_deref(), Some(id), "{link}");
        }
        for link in [
            "https://open.spotify.com/album/37i9dQZF1DXcBWIGoYBM5M",
            "https://open.spotify.com/playlist/short",
            "https://example.com/playlist/37i9dQZF1DXcBWIGoYBM5M",
            "spotify:track:37i9dQZF1DXcBWIGoYBM5M",
            "",
        ] {
            assert_eq!(playlist_id(link), None, "{link}");
        }
    }

    fn page(tracks: &str) -> String {
        format!(
            r#"<html><script>x</script><script id="__NEXT_DATA__" type="application/json">{{"props":{{"pageProps":{{"state":{{"data":{{"entity":{{"type":"playlist","name":"All Out 80s","trackList":[{tracks}]}}}}}}}}}}}}</script></html>"#
        )
    }

    #[test]
    fn reads_an_embed_pages_songs() {
        let html = page(
            r#"{"title":"Sweet Dreams (Are Made of This) - 2005 Remaster","subtitle":"Eurythmics, Annie Lennox, Dave Stewart","duration":216933,"entityType":"track"},
               {"title":"September","subtitle":"Earth, Wind & Fire","duration":215000,"entityType":"track"},
               {"title":"A show","subtitle":"Someone","duration":1000,"entityType":"episode"},
               {"title":"No length","subtitle":"","duration":0,"entityType":"track"}"#,
        );
        let p = embed_playlist(&html).unwrap();
        assert_eq!(p.name, "All Out 80s");
        assert!(!p.cut);
        let entry = |duration_s, artist: &str, title: &str| M3uEntry { duration_s, artist: artist.into(), title: title.into(), path: String::new() };
        assert_eq!(
            p.songs,
            vec![
                entry(Some(217), "Eurythmics", "Sweet Dreams (Are Made of This) - 2005 Remaster"),
                entry(Some(215), "Earth, Wind & Fire", "September"),
                entry(None, "", "No length"),
            ]
        );
    }

    #[test]
    fn a_full_embed_page_may_be_cut() {
        let track = r#"{"title":"T","subtitle":"A","duration":1000,"entityType":"track"}"#;
        let p = embed_playlist(&page(&vec![track; EMBED_SONGS].join(","))).unwrap();
        assert_eq!(p.songs.len(), EMBED_SONGS);
        assert!(p.cut);
    }

    #[test]
    fn a_page_without_a_playlist_reads_as_none() {
        assert_eq!(embed_playlist("<html>Something went wrong</html>"), None);
        assert_eq!(embed_playlist(r#"<script id="__NEXT_DATA__" type="application/json">{"props":{}}</script>"#), None);
    }
}
