//! Internet radio stations: the logo a station's home page wears where its server has none, the tile of
//! one without a logo, and what plays on it as a song of the profile's own.
//!
//! A logo is looked for with the list of stations and kept ([`LOGO_KEPT_MS`]), so a page is asked for
//! about once a month. What a station announces is looked up in the profile's own index and server only
//! ([`Client::air_cover`]): no other service is told what is heard.

use std::sync::Arc;

use nori_model::{announced_song, ItemKey, M3uEntry, RadioStation, Song, STATION_TILE};

use crate::client::Client;
use crate::Core;

/// How long a logo found stays, and how soon a page without one is asked again.
const LOGO_KEPT_MS: i64 = 30 * 24 * 3600 * 1000;
const LOGO_MISSED_MS: i64 = 3 * 24 * 3600 * 1000;
/// A home page that takes longer leaves its station the tile until the list is next read.
const LOGO_WAIT_MS: u32 = 2_500;
/// As much of a home page as is read for one.
const PAGE_MOST: u64 = 1 << 20;
/// Home pages asked at once.
const LOGOS_AT_ONCE: usize = 8;
/// The smallest site icon worth showing as a cover, px.
const ICON_LEAST: u32 = 96;

fn logo_key(home_page: &str) -> String {
    format!("station_logo:{home_page}")
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// The queued station `id` as it is shown while it announces `announced` with `picture`
    /// ([`nori_model::on_air`]): under the picture it sends, else the cover the library has for the song
    /// ([`Client::air_cover`]). None for a song that is no station.
    pub fn on_air(&self, id: ItemKey, announced: Option<String>, picture: Option<String>) -> Option<Song> {
        let station = self.session.song(&id).filter(|s| nori_model::is_radio(&s.id))?;
        let cover = picture.or_else(|| {
            let aired = self.aired.lock();
            aired.as_ref().filter(|(said, _)| Some(said) == announced.as_ref()).map(|(_, cover)| cover.clone())
        });
        Some(nori_model::on_air(station, announced.as_deref(), cover))
    }
}

impl Core {
    /// The logo kept for `home_page`: None when it was not looked for or is due again, `Some(None)` when
    /// the page has none.
    fn logo_kept(&self, home_page: &str) -> Option<Option<String>> {
        let kept = self.kv_get(&logo_key(home_page))?;
        let (at, logo) = kept.split_once(' ')?;
        let logo = Some(logo).filter(|l| !l.is_empty()).map(String::from);
        let age = crate::db::now_ms() - at.parse::<i64>().ok()?;
        (0..if logo.is_some() { LOGO_KEPT_MS } else { LOGO_MISSED_MS }).contains(&age).then_some(logo)
    }

    /// `stations` with the logos kept for those the server has no picture of.
    pub(crate) fn with_logos(&self, mut stations: Vec<RadioStation>) -> Vec<RadioStation> {
        for s in &mut stations {
            if let Some(page) = logo_missing(s) {
                s.cover_art = self.logo_kept(page).flatten();
            }
        }
        stations
    }
}

/// `station`'s home page, when the server has no picture of it.
fn logo_missing(station: &RadioStation) -> Option<&str> {
    let bare = station.cover_art.as_deref().is_none_or(str::is_empty);
    station.home_page_url.as_deref().filter(|p| bare && (p.starts_with("https://") || p.starts_with("http://")))
}

impl Client {
    /// Looks for the logos of the `stations` without one, on their home pages, and keeps what it finds.
    pub(crate) async fn find_logos(&self, stations: &[RadioStation]) {
        let mut pages: Vec<String> = stations.iter().filter_map(logo_missing).filter(|p| self.core.logo_kept(p).is_none()).map(String::from).collect();
        pages.sort_unstable();
        pages.dedup();
        let asked = pages.into_iter().map(|page| async move {
            // A page that does not answer is asked again with the next list.
            // Its head names them. The address can be the stream itself, which never ends.
            let ask = crate::transport::Exchange { url: page.clone(), timeout_ms: LOGO_WAIT_MS, most: Some(PAGE_MOST), ..Default::default() };
            let Ok(answer) = self.transport.send(ask).await else { return };
            let logo = (200..300).contains(&answer.status).then(|| page_logo(&String::from_utf8_lossy(&answer.body), &page)).flatten();
            self.core.kv_put(&logo_key(&page), &format!("{} {}", crate::db::now_ms(), logo.unwrap_or_default()));
        });
        use futures_util::StreamExt;
        futures_util::stream::iter(asked).buffer_unordered(LOGOS_AT_ONCE).collect::<Vec<()>>().await;
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Looks for the song the queued station `id` announces in the profile's index and on its server, for
    /// its cover ([`Core::on_air`]); whether it found one. Ask once each time it announces something
    /// without a picture of its own.
    pub async fn air_cover(self: Arc<Self>, id: ItemKey, announced: String) -> bool {
        let Some(station) = self.core.session.song(&id).map(|s| s.title) else { return false };
        let Some((title, Some(artist))) = announced_song(&station, &announced) else { return false };
        let song = self.find_imported(M3uEntry { artist, title, ..Default::default() }).await.ok().flatten();
        let Some(cover) = song.and_then(|s| s.cover_art).filter(|c| !c.is_empty()) else { return false };
        *self.core.aired.lock() = Some((announced, cover));
        true
    }
}

/// The logo a site's page `html` at `page` names: its largest touch icon, else a site icon of at least
/// [`ICON_LEAST`], else the picture it is shared with.
fn page_logo(html: &str, page: &str) -> Option<String> {
    let base = url::Url::parse(page).ok()?;
    let mut best: Option<(u32, &str)> = None;
    let mut shared = None;
    for tag in html.split('<').skip(1).filter_map(|t| t.split_once('>').map(|(tag, _)| tag)) {
        let name = tag.split(|c: char| c.is_whitespace()).next().unwrap_or_default();
        if name.eq_ignore_ascii_case("link") {
            let (Some(rel), Some(href)) = (attribute(tag, "rel"), attribute(tag, "href")) else { continue };
            let touch = rel.to_ascii_lowercase().contains("apple-touch-icon");
            let icon = rel.split_ascii_whitespace().any(|r| r.eq_ignore_ascii_case("icon"));
            let path = href.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase();
            // Neither format is drawn.
            if !(touch || icon) || path.ends_with(".svg") || path.ends_with(".ico") {
                continue;
            }
            let side = attribute(tag, "sizes").and_then(|s| s.split(['x', 'X']).next()?.trim().parse().ok());
            // A touch icon without a size is meant for every phone.
            let side = side.unwrap_or(if touch { 152 } else { 0 });
            if side >= ICON_LEAST && best.is_none_or(|(b, _)| side > b) {
                best = Some((side, href));
            }
        } else if name.eq_ignore_ascii_case("meta") && shared.is_none() && attribute(tag, "property").is_some_and(|p| p.eq_ignore_ascii_case("og:image")) {
            shared = attribute(tag, "content");
        }
    }
    let found = best.map(|(_, href)| href).or(shared)?.replace("&amp;", "&");
    let url = base.join(found.trim()).ok()?;
    matches!(url.scheme(), "https" | "http").then(|| url.to_string())
}

/// Attribute `name` of the HTML tag `tag`, quoted.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    while let Some((before, after)) = rest.split_once('=') {
        let after = after.trim_start();
        let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, next) = after[1..].split_once(quote)?;
        if before.trim_end().rsplit(|c: char| c.is_whitespace()).next().is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Some(value.trim());
        }
        rest = next;
    }
    None
}

/// The tiles' colours, those of Home's mixes first.
const TILES: [u32; nori_model::STATION_TILES as usize] = [0x8E3BD6, 0x1E88E5, 0xB07A1E, 0x00897B, 0xE0662B, 0xE0335A, 0x5C6BC0, 0x43A047];
/// A tile's side, px.
const TILE: usize = 512;

/// The picture at `address` (a station's tile, [`STATION_TILE`]) as a PNG: an antenna on the tile's colour,
/// its waves going on to the edges. None for any other address.
pub fn station_tile(address: &str) -> Option<Vec<u8>> {
    let seed = *TILES.get(address.strip_prefix(STATION_TILE)?.parse::<usize>().ok()?)?;
    let part = |shift: u32| ((seed >> shift) & 0xFF) as f32;
    let seed = [part(16), part(8), part(0)];
    let mut raw = Vec::with_capacity((TILE * 3 + 1) * TILE);
    for y in 0..TILE {
        raw.push(0);
        // Darker towards the foot, as a mix's tile.
        let shade = 1.0 - 0.5 * (y as f32 / TILE as f32);
        for x in 0..TILE {
            let white = tile_white(x as f32 + 0.5, y as f32 + 0.5);
            raw.extend(seed.map(|c| (c * shade + (255.0 - c * shade) * white).round() as u8));
        }
    }
    Some(png(TILE as u32, &raw))
}

/// [`station_tile`] as a `data:` address, for a page that loads its pictures itself.
pub fn station_tile_data(address: &str) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    Some(format!("data:image/png;base64,{}", STANDARD.encode(station_tile(address)?)))
}

/// How white the tile is at a point: the antenna of the Radio section's icon (a dot between two pairs of
/// arcs about it), and rings around it, fainter as they go out.
fn tile_white(x: f32, y: f32) -> f32 {
    // In the icon's units, 24 across a little under half of the tile.
    let unit = TILE as f32 * 0.46 / 24.0;
    let (dx, dy) = ((x - TILE as f32 / 2.0).abs() / unit, (y - TILE as f32 / 2.0).abs() / unit);
    let from = dx.hypot(dy);
    let edge = |distance: f32| (0.5 - distance * unit).clamp(0.0, 1.0);
    let stroke = 0.85;
    let arc = |radius: f32, reach: f32| {
        let distance = if dy.atan2(dx) <= reach { (from - radius).abs() } else { (dx - radius * reach.cos()).hypot(dy - radius * reach.sin()) };
        edge(distance - stroke)
    };
    let glyph = edge(from - 1.7).max(arc(6.9, 0.63)).max(arc(11.2, 0.69));
    let ring = [16.5_f32, 22.0, 27.5, 33.0].iter().enumerate().map(|(i, r)| edge((from - r).abs() - 0.6) * (0.16 - 0.035 * i as f32)).fold(0.0, f32::max);
    glyph.max(ring)
}

/// `raw` (rows of a filter byte and RGB pixels, `side` of them) as a PNG file.
fn png(side: u32, raw: &[u8]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], body: &[u8]| {
        out.extend((body.len() as u32).to_be_bytes());
        let from = out.len();
        out.extend(kind);
        out.extend(body);
        let crc = !out[from..].iter().fold(!0_u32, |crc, b| {
            (0..8).fold(crc ^ u32::from(*b), |c, _| (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg()))
        });
        out.extend(crc.to_be_bytes());
    };
    let mut head = [side.to_be_bytes(), side.to_be_bytes()].concat();
    head.extend([8, 2, 0, 0, 0]);
    chunk(b"IHDR", &head);
    chunk(b"IDAT", &miniz_oxide::deflate::compress_to_vec_zlib(raw, 6));
    chunk(b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache_policy::{Page, Read};
    use crate::client::tests::{block, client, two_addresses};

    /// The heads of real stations' pages, shortened.
    #[test]
    fn a_logo_is_the_largest_drawn_icon_of_the_page() {
        let logo = |html: &str| page_logo(html, "https://radio.example/live/now");
        let nts = r##"<link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png?v=4&amp;w=1"><link rel="icon" type="image/png" href="/favicon-32x32.png" sizes="32x32"><link rel="mask-icon" href="/safari.svg" color="#000"><meta property="og:image" content="https://radio.example/social.png">"##;
        assert_eq!(logo(nts).as_deref(), Some("https://radio.example/apple-touch-icon.png?v=4&w=1"));
        let rmf = "<link\n rel='apple-touch-icon'\n sizes='57x57'\n href='i/57.png' /><LINK rel='apple-touch-icon' sizes='120x120' href='i/120.png'/>";
        assert_eq!(logo(rmf).as_deref(), Some("https://radio.example/live/i/120.png"));
        let fip = r#"<link rel="icon" href="/favicon.png" sizes="48x48"/><meta property="og:image" content="//cdn.example/fip/1200x680"/>"#;
        assert_eq!(logo(fip).as_deref(), Some("https://cdn.example/fip/1200x680"), "too small an icon: the page's picture");
        for nothing in ["", "<link rel=icon href=/a.png>", r#"<link rel="icon" href="/a.ico" sizes="256x256">"#, r#"<link rel="apple-touch-icon" href="data:image/png;base64,AA">"#] {
            assert_eq!(logo(nothing), None, "{nothing}");
        }
    }

    /// A station the server has no picture of wears its home page's, asked for once; the server's own picture
    /// is taken as it is.
    #[test]
    fn stations_wear_their_sites_logos() {
        let (c, wire) = client(two_addresses());
        let list = r#"{"subsonic-response":{"status":"ok","internetRadioStations":{"internetRadioStation":[
            {"id":"1","name":"NTS","streamUrl":"http://s.example/nts","homePageUrl":"https://nts.example","coverArt":""},
            {"id":"2","name":"FIP","streamUrl":"http://s.example/fip","homePageUrl":"https://fip.example","coverArt":"ra-2"},
            {"id":"3","name":"Own","streamUrl":"http://s.example/own"}]}}}"#;
        let covers = |p: Page| {
            if let Page::Stations { v } = p { v.into_iter().map(|s| s.cover_art.unwrap_or_default()).collect::<Vec<_>>() } else { panic!("not stations") }
        };
        wire.answer(list);
        wire.answer(r#"<link rel="apple-touch-icon" href="/logo.png">"#);
        let first = covers(block(c.read_now(Read::RadioList)).unwrap());
        assert_eq!(first, ["https://nts.example/logo.png", "ra-2", ""]);
        assert_eq!(wire.asked().iter().filter(|u| u.starts_with("https://nts.example")).count(), 1);
        assert!(!wire.asked().iter().any(|u| u.contains("fip.example")), "it has a picture");
        wire.answer(list);
        assert_eq!(covers(block(c.read_refresh(Read::RadioList, None)).unwrap().unwrap()), first, "kept");
        assert_eq!(wire.asked().iter().filter(|u| u.starts_with("https://nts.example")).count(), 1, "not asked again");
    }

    /// The song on air wears the cover of the profile's own copy, found by its artist and title, unless the
    /// station sends one; the next one does not keep it.
    #[test]
    fn what_is_on_air_wears_the_librarys_cover() {
        let (c, wire) = client(two_addresses());
        let station = RadioStation { id: "1".into(), name: "KEXP".into(), stream_url: "http://k.example".into(), cover_art: Some("logo".into()), ..Default::default() }.song();
        let key = nori_model::Keyed::key(&station);
        c.core.session.register(vec![station]);
        let shown = |said: &str, picture: Option<&str>| c.core.on_air(key.clone(), Some(said.into()), picture.map(String::from)).unwrap();
        wire.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"x","title":"Uprising","artist":"Someone Else","coverArt":"no"},{"id":"m","title":"Uprising","artist":"Muse","coverArt":"al-9"}]}}}"#);
        assert_eq!(shown("Muse - Uprising", None).cover_art.as_deref(), Some("logo"));
        assert!(block(c.clone().air_cover(key.clone(), "Muse - Uprising".into())));
        assert_eq!(shown("Muse - Uprising", None).cover_art.as_deref(), Some("al-9"));
        assert_eq!(shown("Muse - Uprising", Some("https://i.example/a.jpg")).cover_art.as_deref(), Some("https://i.example/a.jpg"));
        assert_eq!(shown("Muse - Starlight", None).cover_art.as_deref(), Some("logo"));
        let asked = wire.asked().len();
        assert!(!block(c.clone().air_cover(key.clone(), "KEXP - Morning Show".into())), "a program is no song");
        assert_eq!(wire.asked().len(), asked);
    }

    #[test]
    fn a_tile_is_a_picture_of_its_own_colour() {
        let tiles: Vec<Vec<u8>> = (0..nori_model::STATION_TILES).map(|n| station_tile(&format!("{STATION_TILE}{n}")).unwrap()).collect();
        assert!(tiles.windows(2).all(|t| t[0] != t[1]));
        let mut reader = png::Decoder::new(std::io::Cursor::new(&tiles[1])).read_info().unwrap();
        assert_eq!(reader.info().size(), (TILE as u32, TILE as u32));
        assert_eq!(reader.output_color_type(), (png::ColorType::Rgb, png::BitDepth::Eight));
        let mut picture = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut picture).unwrap();
        let pixel = |x: usize, y: usize| &picture[(y * TILE + x) * 3..][..3];
        assert_eq!(pixel(TILE / 2, TILE / 2), [255; 3], "the antenna");
        assert_eq!(pixel(1, 0), [0x1E, 0x88, 0xE5]);
        assert!(tiles[1].len() < 60_000, "{} bytes", tiles[1].len());
        for other in ["nori-station://99", "nori-station://", "al-1", "https://x/1"] {
            assert!(station_tile(other).is_none(), "{other}");
        }
    }
}
