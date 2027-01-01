//! A link to a song, album or playlist: the public one made by the server it is kept on, and nori's own,
//! which opens the item in nori: from the library where that has it, else from the public link it carries,
//! whose songs play without an account there ([`Client::shared_answer`]).

use std::sync::Arc;

use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::providers::Answer;
use crate::transport::{Exchange, NetError};
use crate::{CoreError, Playlist, PlaylistDetail, Song};

/// What a share link opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ShareKind {
    Song,
    Album,
    Playlist,
}

/// How long a share link stays open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ShareLasts {
    Day,
    Week,
    Month,
    /// A Subsonic server's own longest default (Navidrome's).
    #[default]
    Year,
}

impl ShareLasts {
    /// Every choice, shortest first, as the share sheet lists them.
    pub const ALL: [ShareLasts; 4] = [ShareLasts::Day, ShareLasts::Week, ShareLasts::Month, ShareLasts::Year];

    fn days(self) -> i64 {
        match self {
            ShareLasts::Day => 1,
            ShareLasts::Week => 7,
            ShareLasts::Month => 30,
            ShareLasts::Year => 365,
        }
    }

    /// When a link made at `now_ms` closes, in ms since the epoch.
    pub fn expires(self, now_ms: i64) -> i64 {
        now_ms + self.days() * 86_400_000
    }
}

/// How the share sheet set a link: how long the public one stays open, whether whoever opens that may
/// download what it shares, and whether the link made is one that opens in nori.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ShareSet {
    pub lasts: ShareLasts,
    pub downloadable: bool,
    pub in_nori: bool,
}

/// The app's own form of a nori link, which the page a link opens hands the app.
const APP_LINK: &str = "nori://share";
/// The page of a nori link, under [`nori_remote::link_pages`].
const LINK_PAGE: &str = "/share";
/// The longest id, name (in characters) and public address (in bytes) a nori link carries. A link is
/// pasted and scanned, and anyone can write one.
const ID_MOST: usize = 256;
const NAME_MOST: usize = 200;
const PUBLIC_MOST: usize = 2048;

/// What a nori link names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shared {
    pub kind: ShareKind,
    /// The item's id in the library it was shared from.
    pub id: String,
    /// Its name there: a library holds the item only under this id and name both.
    pub name: String,
    /// The server's public link to it, for whoever has no library with it; http or https.
    pub public: Option<String>,
}

impl ShareKind {
    fn letter(self) -> &'static str {
        match self {
            ShareKind::Song => "s",
            ShareKind::Album => "a",
            ShareKind::Playlist => "p",
        }
    }

    fn of(letter: &str) -> Option<ShareKind> {
        [ShareKind::Song, ShareKind::Album, ShareKind::Playlist].into_iter().find(|k| k.letter() == letter)
    }
}

/// `address` when a browser may be sent there: an http or https address of a host, no longer than a link
/// carries, and no link nori opens itself, which would make a share link join a jam or pair a device.
fn public_address(address: &str) -> Option<&str> {
    if address.len() > PUBLIC_MOST || address.contains('\\') || address.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (scheme, rest) = address.split_once("://")?;
    let url = url::Url::parse(address).ok()?;
    if !scheme.eq_ignore_ascii_case(url.scheme()) || rest.starts_with('/') || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if is_share_link(address) || nori_remote::is_invite(address) || nori_sync::is_pairing_code(address.into()) {
        return None;
    }
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|h| !h.is_empty())).then_some(address)
}

/// The part of a name the link can carry. A cut at a space must survive parsing the link again.
fn link_name(name: &str) -> &str {
    let name = name.trim();
    name.char_indices().nth(NAME_MOST).map_or(name, |(end, _)| name[..end].trim_end())
}

impl Shared {
    /// What the link to `kind` `id` named `name` carries, `public` only when a browser may open it; None
    /// for an item a link cannot name (no id or name, or an id too long).
    pub fn new(kind: ShareKind, id: &str, name: &str, public: Option<&str>) -> Option<Shared> {
        let name = link_name(name);
        (!id.is_empty() && id.len() <= ID_MOST && !name.is_empty()).then(|| Shared { kind, id: id.into(), name: name.into(), public: public.and_then(public_address).map(str::to_string) })
    }

    fn query(&self) -> String {
        use nori_remote::encode;
        let public = self.public.as_ref().map(|u| format!("&u={}", encode(u))).unwrap_or_default();
        format!("t={}&i={}&n={}{public}", self.kind.letter(), encode(&self.id), encode(&self.name))
    }

    /// The link to send: the share page of sync server `server`, with everything in the fragment, which a
    /// browser keeps out of requests and so out of access logs.
    pub fn link(&self, server: &str) -> String {
        format!("{}{LINK_PAGE}#{}", nori_remote::link_pages(server), self.query())
    }

    /// The same as the app's own link, which opens nori where the page cannot.
    pub fn app_link(&self) -> String {
        format!("{APP_LINK}?{}", self.query())
    }

    /// What nori link `link` names, the page's or the app's; None for anything else. A public address a
    /// browser may not open is left out, the link still naming its item.
    pub fn parse(link: &str) -> Option<Shared> {
        let link = link.trim();
        let query = match link.strip_prefix(APP_LINK) {
            Some(rest) => rest.strip_prefix('?')?,
            None => {
                let (page, fragment) = link.split_once('#')?;
                // A service forwarding the link may add a query before the fragment.
                let page = page.split('?').next()?;
                let web = ["https://", "http://"].iter().any(|s| page.get(..s.len()).is_some_and(|p| p.eq_ignore_ascii_case(s)));
                (web && page.trim_end_matches('/').ends_with(LINK_PAGE)).then_some(fragment)?
            }
        };
        let value = |key: &str| query.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| nori_remote::decode(v));
        let kind = ShareKind::of(&value("t")??)?;
        let public = value("u").flatten();
        Shared::new(kind, &value("i")??, &value("n")??, public.as_deref())
    }
}

/// Nori link `link` as the app's own (`nori://share?...`), made again from what it names, for a page to
/// hand it to the installed app; None for a link that is none.
pub fn app_link(link: &str) -> Option<String> {
    Shared::parse(link).map(|shared| shared.app_link())
}

/// Whether `link` is a nori link to a song, album or playlist, for the app to open it.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn is_share_link(link: &str) -> bool {
    Shared::parse(link).is_some()
}

/// Where what a nori link names is found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SharedAt {
    /// The album (a song's own) or playlist `id` of `source` to show, named `name` there: the open
    /// profile's, or what the public link plays, as a playlist ([`nori_model::is_shared`]).
    Here { source: Option<String>, kind: ShareKind, id: String, name: String },
    /// Not here: the item's name to say so with, and the public link to open in a browser when it has one.
    Elsewhere { name: String, public: Option<String> },
}

/// Where nori link `link` leads with no profile open: nowhere here. None for a link that is none.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn shared_elsewhere(link: &str) -> Option<SharedAt> {
    Shared::parse(link).map(|s| SharedAt::Elsewhere { name: s.name, public: s.public })
}

/// The profile nori link `link` is opened with where none is in use: a visitor's, of no source, named after
/// the public link's server, whose songs are all it plays. None for a link that carries no share of a server.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn visitor_profile(link: &str) -> Option<crate::settings::SavedServer> {
    let public = Shared::parse(link)?.public.filter(|l| bare_link(l).contains(SHARES))?;
    let host = url::Url::parse(&public).ok()?.host_str()?.to_string();
    Some(crate::settings::SavedServer {
        id: crate::settings::new_server_id(),
        name: host,
        kind: crate::settings::ServerKind::Group,
        api_key: nori_remote::VISITOR_KEY.into(),
        ..Default::default()
    })
}

/// Puts a visitor's profile ([`visitor_profile`]) in use to open nori link `link` with; None where a profile
/// is in use, or the link plays nothing this way.
pub fn visit(settings: &crate::settings_store::Settings, link: &str) -> Option<crate::settings::SavedServer> {
    if settings.prefs(|p| p.active_server().is_some()) {
        return None;
    }
    let visitor = visitor_profile(link)?;
    settings.change(|p| crate::providers::profile_activated(p.clone(), visitor.clone()));
    Some(visitor)
}

/// Drops a visitor's profile left in use, as an app starts or its link played nothing: the first saved one is
/// in use then, if any. The id of the one dropped, whose rows are the caller's to forget.
pub fn visit_over(settings: &crate::settings_store::Settings) -> Option<String> {
    use crate::settings::{servers_removed, ServerList};
    let in_use = settings.prefs(|p| p.active_server().filter(|s| nori_remote::is_visitor_key(&s.api_key)).map(|s| s.id.clone()));
    let visitor = in_use?;
    settings.change(|p| {
        let left = servers_removed(ServerList { servers: p.servers.clone(), active_server_id: p.active_server_id.clone() }, visitor.clone());
        crate::settings::StoredPrefs { servers: left.servers, active_server_id: left.active_server_id, ..p.clone() }
    });
    Some(visitor)
}

/// The longest page of a public link that is read, and how long its server has to answer.
const LINK_PAGE_MOST: u64 = 8 << 20;
const LINK_PAGE_TIMEOUT_MS: u32 = 15_000;

/// Where a Navidrome serves its shares, under its own address.
const SHARES: &str = "/share/";

/// What a Navidrome share's page hands its player (`window.__SHARE_INFO__`).
#[derive(serde::Deserialize)]
struct SharePlayer {
    tracks: Vec<ShareTrack>,
}

#[derive(serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
#[derive(Default)]
struct ShareTrack {
    /// The token its audio and its picture are asked with, which holds its id on the server.
    id: String,
    title: String,
    artist: String,
    album: String,
    duration: f64,
}

/// The id song token `token` (a JWT) is for on its server, which stays when the token is made anew.
fn token_song(token: &str) -> Option<String> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    #[derive(serde::Deserialize)]
    struct Claims {
        id: String,
    }
    let claims = URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?;
    serde_json::from_slice::<Claims>(&claims).ok().map(|c| c.id).filter(|id| !id.is_empty())
}

/// Public link `public` without what a page shows of it: the address its songs are under.
fn bare_link(public: &str) -> &str {
    public.split(['#', '?']).next().unwrap_or(public).trim_end_matches('/')
}

fn valid_token(token: &str) -> bool {
    !matches!(token, "" | "." | "..") && token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// The server and base path of a public page, including a self-hosted installation's prefix.
fn share_base(link: &str) -> Option<&str> {
    let (base, share) = link.rsplit_once(SHARES)?;
    if !valid_token(share) || !base.contains("://") || link != bare_link(link) {
        return None;
    }
    public_address(link)?;
    Some(base)
}

/// A queue can come from another device. Only play the address a share page could have given
/// this song, under the same server and base path. The token can change when the page is reopened.
pub(crate) fn stream_of(id: &str, path: Option<String>) -> Option<String> {
    let path = path?;
    let (page, song) = id.split_once('#')?;
    let base = share_base(nori_model::shared_link(page)?)?;
    let token = path.strip_prefix(base)?.strip_prefix("/share/s/")?;
    (valid_token(token) && token_song(token).as_deref().unwrap_or(token) == song).then_some(path)
}

/// What public link `link` ([`bare_link`]) plays, read from its page `html`: a list no account may change,
/// each song with the address it plays at. None where the page is no Navidrome share's.
fn shared_list(link: &str, base: &str, html: &str) -> Option<PlaylistDetail> {
    let info = html.split_once("__SHARE_INFO__")?.1.trim_start().strip_prefix('=')?;
    // The page writes the player's JSON as a string.
    let info: String = serde_json::Deserializer::from_slice(info.as_bytes()).into_iter().next()?.ok()?;
    let player: SharePlayer = serde_json::from_slice(info.as_bytes()).ok()?;
    let songs: Vec<Song> = player
        .tracks
        .into_iter()
        .filter(|t| valid_token(&t.id))
        .map(|t| Song {
            id: nori_model::shared_song(link, &token_song(&t.id).unwrap_or_else(|| t.id.clone())),
            title: t.title,
            artist: t.artist,
            album: t.album,
            duration: t.duration.max(0.0) as u32,
            cover_art: Some(format!("{base}/share/img/{}?size={{size}}", t.id)),
            path: Some(format!("{base}/share/s/{}", t.id)),
            ..Song::default()
        }
        .dressed())
        .collect();
    let first = songs.first()?;
    let meta = |property: &str| {
        let said = html.split_once(&format!("property=\"{property}\" content=\""))?.1.split_once('"')?.0;
        Some(nori_lyrics::formats::decode_html(said)).filter(|s| !s.trim().is_empty())
    };
    let list = Playlist {
        id: nori_model::shared_page(link),
        name: meta("og:title").unwrap_or_else(|| first.title.clone()),
        owner: url::Url::parse(link).ok().and_then(|u| u.host_str().map(String::from)),
        read_only: Some(true),
        song_count: Some(songs.len() as u32),
        duration: songs.iter().fold(0u32, |t, s| t.saturating_add(s.duration)),
        // The share's own picture, an album's or a playlist's tiles, at any size.
        cover_art: meta("og:image").filter(|p| p.starts_with(&format!("{base}/share/img/"))).map(|p| format!("{}?size={{size}}", bare_link(&p))).or_else(|| first.cover_art.clone()),
        ..Playlist::default()
    };
    Some(PlaylistDetail::new(list, songs))
}

/// Whether a library's `name` is the one a link carries: links are retyped and libraries retagged, so
/// case and the space around it do not count.
fn same_name(name: &str, shared: &str) -> bool {
    link_name(name).to_lowercase() == shared.trim().to_lowercase()
}

impl Client {
    /// The answer to a `read` of what a public link plays, from the link's page; None for any other read,
    /// which the profile's provider answers.
    pub(crate) async fn shared_answer(&self, read: &Read) -> Option<NetResult<Answer>> {
        let (Read::PlaylistById { id } | Read::PlaylistSongs { id } | Read::SongById { id } | Read::LyricsBySong { song_id: id }) = read else { return None };
        if !nori_model::is_shared(id) {
            return None;
        }
        let page = match (read, nori_model::shared_link(id)) {
            (Read::PlaylistById { .. }, Some(link)) => self.shared_songs(link).await.map(|v| Page::PlaylistPage { v }),
            (Read::PlaylistSongs { .. }, Some(link)) => self.shared_songs(link).await.map(|v| Page::Songs { v: v.songs }),
            // Its server says no more of a song than the page does.
            _ => crate::cache_policy::empty(read),
        };
        Some(page.map(|page| Answer::Page(Box::new(page))))
    }

    /// What public link `link` plays now, asked with nothing of this profile's.
    async fn shared_songs(&self, link: &str) -> NetResult<PlaylistDetail> {
        let invalid = || NetError::Parse { reason: "The link opens no songs".into() };
        let base = share_base(link).ok_or_else(invalid)?;
        let asked = Exchange { url: link.into(), timeout_ms: LINK_PAGE_TIMEOUT_MS, most: Some(LINK_PAGE_MOST), ..Default::default() };
        let page = self.transport.send(asked).await?;
        if page.status != 200 {
            return Err(NetError::Http { status: page.status });
        }
        shared_list(link, base, &String::from_utf8_lossy(&page.body)).ok_or_else(invalid)
    }

    /// The page showing `shared` in this source, when it holds the item under that id and name. A song
    /// shows on its album; one without an album has no page.
    async fn shared_page(&self, shared: &Shared) -> Option<(ShareKind, String, String)> {
        let matching = |page| match (shared.kind, page) {
            (ShareKind::Song, Page::OneSong { v: Some(song) }) if same_name(&song.title, &shared.name) => Some((ShareKind::Album, song.album_id?, song.album)),
            (ShareKind::Album, Page::AlbumPage { v }) if same_name(&v.album.name, &shared.name) => Some((ShareKind::Album, v.album.id, v.album.name)),
            (ShareKind::Playlist, Page::PlaylistPage { v }) if same_name(&v.playlist.name, &shared.name) => Some((ShareKind::Playlist, v.playlist.id, v.playlist.name)),
            _ => None,
        };
        let id = shared.id.clone();
        let read = match shared.kind {
            ShareKind::Song => return matching(self.first(Read::SongById { id }).await.ok()?),
            ShareKind::Album => Read::AlbumById { id },
            ShareKind::Playlist => Read::PlaylistById { id },
        };
        // A match is enough at any age. A stale mismatch may just mean the item was renamed.
        if let Ok(stored) = self.read_stored(read.clone()) {
            let found = stored.page.and_then(matching);
            if found.is_some() || stored.fresh {
                return found;
            }
        }
        let page = match self.read_refresh(read.clone(), None).await {
            Err(e) if e.unserved() => self.indexed_page(&read).ok()?,
            answer => answer.ok()?,
        };
        page.and_then(matching)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Whether the share sheet makes nori links, as it was last left.
    pub fn share_in_nori(&self) -> bool {
        self.settings().prefs(|p| p.share_in_nori)
    }

    /// The link the share sheet makes to the `kind` `id` of `source` (None: the profile's own) named
    /// `name`, as `set`. In nori, remembered for the next sheet: a nori link, which carries the public one
    /// ([`Client::share_link`]) and is made without it when the server makes none; else the public link.
    /// A server that cannot be reached fails both.
    pub async fn share(self: Arc<Self>, source: Option<String>, kind: ShareKind, id: String, name: String, set: ShareSet) -> NetResult<String> {
        let ShareSet { lasts, downloadable, in_nori } = set;
        if self.share_in_nori() != in_nori {
            self.settings().change(|p| crate::settings::StoredPrefs { share_in_nori: in_nori, ..p.clone() });
        }
        let public = self.clone().share_link(source, kind, id.clone(), lasts, downloadable).await;
        if !in_nori {
            return public;
        }
        if let Some(e) = public.as_ref().err().filter(|e| e.outcome() == nori_net::transport::Outcome::Offline) {
            return Err(e.clone());
        }
        let server =
            nori_sync::sync_server(true, self.settings().with_prefs(|p| p.sync_server.clone()).flatten()).unwrap_or_else(|| nori_sync::NORI_SERVER.into());
        match Shared::new(kind, &id, &name, public.as_deref().ok()) {
            Some(shared) => Ok(shared.link(&server)),
            // Nothing a nori link can name: the public link alone, as the server answered.
            None => public,
        }
    }

    /// Where nori link `link` leads in the open profile: the page of the first of its sources that holds
    /// the item, else what the public link it carries plays, else elsewhere. None for a link that is none.
    pub async fn shared_at(self: Arc<Self>, link: String) -> Option<SharedAt> {
        let shared = Shared::parse(&link)?;
        let own = (!self.core.is_group()).then(|| (None, self.clone()));
        for (source, client) in own.into_iter().chain(self.core.others().into_iter().map(|(id, c)| (Some(id), c))) {
            if let Some((kind, id, name)) = client.shared_page(&shared).await {
                return Some(SharedAt::Here { source, kind, id, name });
            }
        }
        // Any other address is a page for a browser alone.
        let list = shared.public.as_deref().map(bare_link).filter(|link| link.contains(SHARES)).map(nori_model::shared_page);
        if let Some(id) = list {
            let read = Read::PlaylistById { id: id.clone() };
            // Kept at any age, else asked and kept for the screen about to show it.
            if self.read_stored(read.clone()).is_ok_and(|s| s.page.is_some()) || matches!(self.read_refresh(read, None).await, Ok(Some(_))) {
                return Some(SharedAt::Here { source: None, kind: ShareKind::Playlist, id, name: shared.name });
            }
        }
        Some(SharedAt::Elsewhere { name: shared.name, public: shared.public })
    }

    /// A public link to the `kind` `id` of `source` (None: the profile's own), open for `lasts`;
    /// `downloadable` lets whoever opens it download what it shares.
    pub async fn share_link(self: Arc<Self>, source: Option<String>, kind: ShareKind, id: String, lasts: ShareLasts, downloadable: bool) -> NetResult<String> {
        let read = Read::ShareLink { kind, id, expires: lasts.expires(nori_time::unix_ms()), downloadable };
        match self.read_now_in(source, read).await? {
            Page::ShareUrl { v } => Ok(v),
            _ => Err(CoreError::Parse { reason: "The server did not return a share URL".into() }.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{block, client};
    use crate::client::NetProfile;
    use crate::transport::FailureKind;

    fn shared(kind: ShareKind, id: &str, name: &str, public: Option<&str>) -> Shared {
        Shared { kind, id: id.into(), name: name.into(), public: public.map(Into::into) }
    }

    #[test]
    fn nori_links_read_back() {
        let item = shared(ShareKind::Album, "al 1/é", "Blue & Green #2", Some("https://music.example/share/Ab1?x=1&y=2#top"));
        for (server, page) in [
            ("https://sync.nori.fm", "https://app.nori.fm"),
            ("https://sync.nori.fm/", "https://app.nori.fm"),
            ("https://sync.norifm.com", "https://app.nori.fm"),
            ("https://example.com/nori/sync/", "https://example.com/nori/sync"),
            ("http://10.0.2.2:8080", "http://10.0.2.2:8080"),
        ] {
            let link = item.link(server);
            assert!(link.starts_with(&format!("{page}/share#t=a&i=al%201%2F%C3%A9&n=Blue%20%26%20Green%20%232&u=https%3A%2F%2F")), "{link}");
            assert_eq!(link.matches('#').count(), 1, "everything after the page is one fragment: {link}");
            assert_eq!(Shared::parse(&link), Some(item.clone()), "{link}");
            let forwarded = link.replace('#', "?utm_source=chat#");
            assert_eq!(app_link(&forwarded), Some(item.app_link()), "{forwarded}");
        }
        assert_eq!(Shared::parse(&item.app_link()), Some(item.clone()), "the app's form");
        for (kind, letter) in [(ShareKind::Song, "s"), (ShareKind::Album, "a"), (ShareKind::Playlist, "p")] {
            let bare = shared(kind, "x", "N", None);
            assert_eq!(bare.app_link(), format!("nori://share?t={letter}&i=x&n=N"));
            assert_eq!(Shared::parse(&bare.app_link()), Some(bare));
        }
        assert_eq!(Shared::new(ShareKind::Song, "s1", "  One \n", None), Some(shared(ShareKind::Song, "s1", "One", None)));
        assert_eq!(Shared::new(ShareKind::Song, "s1", &"é".repeat(NAME_MOST + 5), None).map(|s| s.name.chars().count()), Some(NAME_MOST));
        for (id, name) in [("", "One"), ("s1", " "), (&*"i".repeat(ID_MOST + 1), "One")] {
            assert_eq!(Shared::new(ShareKind::Song, id, name, None), None, "{id:?} {name:?}");
        }
    }

    #[test]
    fn a_link_anyone_wrote_names_only_what_is_safe() {
        let album = Some(shared(ShareKind::Album, "al1", "Blue", None));
        let with = |u: &str| Some(shared(ShareKind::Album, "al1", "Blue", Some(u)));
        let long = format!("https://music.example/{}", "x".repeat(PUBLIC_MOST));
        let cases = [
            ("nori://share?t=a&i=al1&n=Blue", album.clone()),
            (" HTTPS://app.nori.fm/share/#n=Blue&i=al1&t=a&more=1\n", album.clone()),
            ("http://192.168.1.5:5274/nori/share#t=a&i=al1&n=Blue&u=http%3A%2F%2F192.168.1.5%3A4533%2Fshare%2Fq", with("http://192.168.1.5:4533/share/q")),
            ("nori://share?t=a&i=al1&n=Blue&u=HTTPS%3A%2F%2Fmusic.example%2Fshare%2Fq", with("HTTPS://music.example/share/q")),
            // A public address a browser must not be sent to is left out; the item is still named.
            ("nori://share?t=a&i=al1&n=Blue&u=javascript%3Aalert(1)", album.clone()),
            ("nori://share?t=a&i=al1&n=Blue&u=nori%3A%2F%2Fjam%3Fs%3Dx", album.clone()),
            ("nori://share?t=a&i=al1&n=Blue&u=file%3A%2F%2F%2Fetc%2Fpasswd", album.clone()),
            ("nori://share?t=a&i=al1&n=Blue&u=intent%3A%2F%2Fx%23Intent%3Bend", album.clone()),
            ("nori://share?t=a&i=al1&n=Blue&u=https%3A%2F%2F", album.clone()),
            ("nori://share?t=a&i=al1&n=Blue&u=https%3A%2F%2Fmusic.example%2F%0Ax", album.clone()),
            ("nori://share?t=a&i=al1&n=Blue&u=%2F%2Fmusic.example%2Fshare", album.clone()),
            ("nori://share?t=a&i=al1&n=Blue&u=%zz", album.clone()),
            // Nor one nori opens itself: a share link is none to a jam.
            ("nori://share?t=a&i=al1&n=Blue&u=https%3A%2F%2Fapp.nori.fm%2Fjam%23s%3Dhttps%253A%252F%252Fsync.nori.fm%26k%3DK%26h%3DH", album.clone()),
            ("nori://share?t=a&i=al1&n=Blue&u=https%3A%2F%2Fapp.nori.fm%2Fshare%23t%3Da%26i%3Dal2%26n%3DRed", album.clone()),
            (&*format!("nori://share?t=a&i=al1&n=Blue&u={}", nori_remote::encode(&long)), album),
            // No item is named.
            ("nori://share?t=x&i=al1&n=Blue", None),
            ("nori://share?t=&i=al1&n=Blue", None),
            ("nori://share?i=al1&n=Blue", None),
            ("nori://share?t=a&i=&n=Blue", None),
            ("nori://share?t=a&n=Blue", None),
            ("nori://share?t=a&i=al1", None),
            ("nori://share?t=a&i=al1&n=%20", None),
            ("nori://share?t=a&i=al1&n=%ff", None),
            ("nori://share?t=a&i=%zz&n=Blue", None),
            (&*format!("nori://share?t=a&i={}&n=Blue", "i".repeat(ID_MOST + 1)), None),
            ("nori://share", None),
            ("nori://jam?t=a&i=al1&n=Blue", None),
            ("https://app.nori.fm/share?t=a&i=al1&n=Blue", None),
            ("https://app.nori.fm/help?next=/share#t=a&i=al1&n=Blue", None),
            ("https://app.nori.fm/jam#t=a&i=al1&n=Blue", None),
            ("https://music.example/share/Ab1", None),
            ("ftp://app.nori.fm/share#t=a&i=al1&n=Blue", None),
            ("hello", None),
            ("", None),
        ];
        for (link, parsed) in cases {
            assert_eq!(Shared::parse(link), parsed, "{link}");
            assert_eq!(is_share_link(link), parsed.is_some(), "{link}");
        }
        assert!(!crate::remote::is_invite("nori://share?t=a&i=al1&n=Blue") && !is_share_link("nori://jam?s=https%3A%2F%2Fsync.example&k=K&h=H"));
        let long_name = Shared::parse(&format!("nori://share?t=a&i=al1&n={}", "n".repeat(NAME_MOST * 3))).unwrap();
        assert_eq!(long_name.name.len(), NAME_MOST);
        assert_eq!(
            shared_elsewhere("nori://share?t=a&i=al1&n=Blue&u=https%3A%2F%2Fm.example%2Fs"),
            Some(SharedAt::Elsewhere { name: "Blue".into(), public: Some("https://m.example/s".into()) })
        );
        assert_eq!(shared_elsewhere("hello"), None);
    }

    const ALBUM: &str = r#"{"subsonic-response":{"status":"ok","album":{"id":"al1","name":"Blue","song":[{"id":"s1","title":"All I Want","albumId":"al1"}]}}}"#;
    const MISSING: &str = r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"data not found"}}}"#;

    #[test]
    fn a_nori_link_opens_what_the_library_holds() {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let at = |link: &str| block(c.clone().shared_at(link.into()));
        let here = |kind: ShareKind, id: &str, name: &str| Some(SharedAt::Here { source: None, kind, id: id.into(), name: name.into() });
        let elsewhere = |name: &str, public: Option<&str>| Some(SharedAt::Elsewhere { name: name.into(), public: public.map(Into::into) });

        wire.answer(ALBUM);
        assert_eq!(
            at("https://app.nori.fm/share#t=a&i=al1&n=%20blue&u=https%3A%2F%2Fm.example%2Fs"),
            here(ShareKind::Album, "al1", "Blue"),
            "case and space aside, the name is its own"
        );
        assert!(wire.asked().last().unwrap().contains("getAlbum") && wire.asked().last().unwrap().contains("id=al1"));
        assert_eq!(
            at("nori://share?t=a&i=al1&n=Court%20and%20Spark&u=https%3A%2F%2Fm.example%2Fs"),
            elsewhere("Court and Spark", Some("https://m.example/s")),
            "another library's album of the same id"
        );

        wire.answer(r#"{"subsonic-response":{"status":"ok","song":{"id":"s1","title":"All I Want","album":"Blue","albumId":"al1"}}}"#);
        assert_eq!(at("nori://share?t=s&i=s1&n=All%20I%20Want"), here(ShareKind::Album, "al1", "Blue"), "a song shows on its album");
        wire.answer(r#"{"subsonic-response":{"status":"ok","song":{"id":"s2","title":"Loose"}}}"#);
        assert_eq!(at("nori://share?t=s&i=s2&n=Loose"), elsewhere("Loose", None), "a song without an album has no page");

        wire.answer(r#"{"subsonic-response":{"status":"ok","playlist":{"id":"p1","name":"Road","entry":[]}}}"#);
        assert_eq!(at("nori://share?t=p&i=p1&n=Road"), here(ShareKind::Playlist, "p1", "Road"));

        let name = format!("{} tour", "音".repeat(NAME_MOST - 1));
        let long = Shared::new(ShareKind::Playlist, "p2", &name, None).unwrap();
        wire.answer(&serde_json::json!({"subsonic-response":{"status":"ok","playlist":{"id":"p2","name":name,"entry":[]}}}).to_string());
        assert_eq!(at(&long.app_link()), here(ShareKind::Playlist, "p2", &name));

        wire.answer(MISSING);
        assert_eq!(at("nori://share?t=a&i=al9&n=Hejira&u=https%3A%2F%2Fm.example%2Fs"), elsewhere("Hejira", Some("https://m.example/s")));
        wire.fail(FailureKind::Connect);
        assert_eq!(at("nori://share?t=a&i=al8&n=Hejira"), elsewhere("Hejira", None), "a server out of reach holds nothing to open");
        assert_eq!(at("https://music.example/share/Ab1"), None, "the server's own link is no nori link");
    }

    const PUBLIC: &str = "https://music.example/nd/share/Ab1";

    /// A Navidrome share's page as it serves it, playing `tracks` (`{token, title}`).
    fn share_page(title: &str, tracks: &[(String, &str)]) -> String {
        let tracks: Vec<_> = tracks.iter().map(|(token, title)| serde_json::json!({ "id": token, "title": title, "artist": "Ana", "album": "Rivers", "updatedAt": "2026-05-14T20:48:09.834Z", "duration": 200.7 })).collect();
        let info = serde_json::json!({ "id": "Ab1", "description": "", "downloadable": true, "tracks": tracks }).to_string();
        format!(
            r#"<!DOCTYPE html><html><head><meta property="og:url" content="{PUBLIC}"><meta property="og:title" content="{title}">
            <meta property="og:image" content="https://music.example/nd/share/img/pic.t.k?size=300"><meta property="og:image:width" content="300">
            <script>window.__APP_CONFIG__ = "{{\"baseURL\":\"\"}}"</script><script>
              window.__SHARE_INFO__ = {}
            </script></head></html>"#,
            serde_json::to_string(&info).unwrap()
        )
    }

    fn token(song: &str, made: u32) -> String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        format!("h.{}.s{made}", URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{made},"id":"{song}","iss":"ND","sid":"Ab1"}}"#)))
    }

    #[test]
    fn a_public_song_never_falls_back_to_the_profile_or_an_unrelated_address() {
        let (c, wire) = client(NetProfile { url: "https://library.example".into(), ..Default::default() });
        let id = crate::ItemKey::own(nori_model::shared_song(PUBLIC, "s1"));
        assert!(c.resolve_now(&id).is_none());
        assert!(c.resolve(id.clone(), true, crate::transport::Network::Unmetered).is_none());
        for path in [
            "file:///tmp/song",
            "https://other.example/nd/share/s/s1",
            "https://music.example/share/s/s1",
            "https://music.example/nd/rest/stream?id=s1",
            "https://music.example/nd/share/s/s1?u=other",
            "https://music.example/nd/share/s/../s1",
            "https://music.example/nd/share/s/s2",
        ] {
            c.session().register(vec![Song { path: Some(path.into()), ..Song::only_key(id.clone()) }]);
            assert!(c.resolve_playback(&id).is_none(), "{path}");
        }
        for base in ["file:///tmp", "https://user:password@music.example", "https://music.example?u=other"] {
            let link = format!("{base}/share/Ab1");
            assert!(block(c.shared_songs(&link)).is_err());
            let id = nori_model::shared_song(&link, "s1");
            assert!(stream_of(&id, Some(format!("{base}/share/s/s1"))).is_none());
        }
        assert!(wire.sent.lock().is_empty());
    }

    /// A link to what no source of the profile holds opens the songs its public link plays, as a list of its
    /// own that is no part of the library; each plays from its own address, whatever the profile.
    #[test]
    fn a_nori_link_plays_from_its_public_link() {
        let id = format!("share:{PUBLIC}");
        let link = format!("nori://share?t=p&i=p9&n=Road&u={}", nori_remote::encode(&format!("{PUBLIC}/?x=1#top")));
        let here = Some(SharedAt::Here { source: None, kind: ShareKind::Playlist, id: id.clone(), name: "Road".into() });
        let page = share_page("Road &amp; River", &[(token("s1", 5), "One"), (token("s2", 5), "Two"), ("no\"token".into(), "Bad")]);
        let (own, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let (member, theirs) = client(NetProfile { url: "http://a".into(), ..Default::default() });
        let (group, wide) = client(NetProfile::default());
        group.core.configure_profile(crate::settings::SavedServer { id: "g".into(), kind: crate::settings::ServerKind::Group, members: vec!["a".into()], ..Default::default() }).unwrap();
        group.core.source_added("a".into(), member).unwrap();
        for (what, c, wires) in [("a server", &own, vec![&wire]), ("a group", &group, vec![&wide, &theirs])] {
            wires.iter().for_each(|w| {
                w.route("getPlaylist", MISSING);
                w.route(PUBLIC, &page);
            });
            assert_eq!(block(c.clone().shared_at(link.clone())), here, "{what}");
            let asked = |w: &&std::sync::Arc<crate::client::tests::Fake>| w.sent.lock().iter().filter(|e| e.url == PUBLIC && e.headers.is_empty()).count();
            assert_eq!(wires.iter().map(asked).sum::<usize>(), 1, "{what}: asked once, with nothing of the profile's");

            let mut pages = Vec::new();
            block(c.clone().read_each_playlist(id.clone(), crate::sources::PlaylistAt::Source { source: None }, |p| pages.push(p))).unwrap();
            assert_eq!(wires.iter().map(asked).sum::<usize>(), 1, "{what}: opened from the answer it was looked up with");
            let [Page::PlaylistPage { v }] = &pages[..] else { panic!("{what}: {pages:?}") };
            assert_eq!((v.playlist.name.as_str(), v.playlist.owner.as_deref(), v.playlist.song_count, v.playlist.duration), ("Road & River", Some("music.example"), Some(2), 400), "{what}");
            assert_eq!((v.playlist.read_only, v.playlist.starred), (Some(true), None), "{what}: nothing the account keeps");
            assert_eq!(v.playlist.cover_art.as_deref(), Some("https://music.example/nd/share/img/pic.t.k?size={size}"), "{what}");
            let songs: Vec<_> = v.songs.iter().map(|s| (s.id.clone(), s.title.as_str(), s.path.clone())).collect();
            let song = |n: &str, title| (format!("{id}#{n}"), title, Some(format!("https://music.example/nd/share/s/{}", token(n, 5))));
            assert_eq!(songs, [song("s1", "One"), song("s2", "Two")], "{what}");
            assert_eq!(v.songs[0].line, "Ana", "{what}: its row says who plays it");
            let cover = c.core.cover_address(v.songs[0].cover_art.clone().unwrap(), 320);
            assert_eq!(cover, Some(format!("https://music.example/nd/share/img/{}?size=320", token("s1", 5))), "{what}");

            c.core.session.register(v.songs.clone());
            let first = crate::Keyed::key(&v.songs[0]);
            let plays = c.resolve(first.clone(), false, crate::transport::Network::Unmetered).unwrap();
            assert_eq!(Some(&plays.url), v.songs[0].path.as_ref(), "{what}");
            assert!(plays.key.starts_with(&first.id) && !plays.key.contains(&token("s1", 5)), "{what}: kept under the song, whose address may change: {}", plays.key);
            let held: i64 = c.core.db.lock().query_row("SELECT count(*) FROM items", [], |r| r.get(0)).unwrap();
            assert_eq!(held, 0, "{what}: not in the library's index");
        }
        let rules = own.core.rules();
        let song = Song { id: format!("{id}#s1"), title: "One".into(), ..Default::default() };
        let menu = crate::menus::song_menu(song, false, false, crate::menus::SongDownload::None, false, true, rules.stars, rules.account, true, rules.playlists, true, true, false, None);
        use crate::menus::SongAction;
        assert_eq!(menu.into_iter().map(|m| m.action).collect::<Vec<_>>(), [SongAction::PlayNext, SongAction::AddToQueue, SongAction::Details]);
    }

    /// Nobody signed in, a link's songs play over a profile of no source, which is no account of the user's:
    /// it goes when the visit is over or another is signed in to.
    #[test]
    fn a_visitor_plays_a_link_without_an_account() {
        let settings = crate::settings_store::Settings::new();
        settings.open("").unwrap();
        let link = format!("https://app.nori.fm/share#t=s&i=s1&n=One&u={}", nori_remote::encode(PUBLIC));
        assert!(visit(&settings, "nori://share?t=s&i=s1&n=One").is_none(), "a link that carries no public one");
        let visitor = visit(&settings, &link).expect("a visitor's profile");
        assert_eq!((visitor.name.as_str(), settings.prefs(|p| p.active_server().map(|s| s.id.clone()))), ("music.example", Some(visitor.id.clone())));
        assert!(visit(&settings, &link).is_none(), "one is in use");

        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        wire.route(PUBLIC, &share_page("One", &[(token("s1", 5), "One")]));
        c.core.configure_profile(visitor.clone()).unwrap();
        let rules = c.core.rules();
        assert!(!rules.asks && !rules.account && rules.sections.is_empty() && rules.settings.contains(&crate::settings_pages::SettingsPart::ServerOptions), "no library, and it may sign in: {rules:?}");
        assert!(matches!(block(c.clone().shared_at(link.clone())), Some(SharedAt::Here { kind: ShareKind::Playlist, .. })));
        assert_eq!(c.core.library_waits(), Some(crate::providers::LibraryWait::Profile), "its Home and Library offer adding a profile");
        assert!(block(c.read_now(crate::cache_policy::Read::Ping)).is_ok(), "no server of its own to be out of reach");
        c.core.configure_profile(crate::settings::SavedServer { id: "own".into(), url: "http://nd".into(), ..Default::default() }).unwrap();
        assert_eq!(c.core.library_waits(), None);

        assert_eq!((visit_over(&settings), visit_over(&settings)), (Some(visitor.id), None));
        assert_eq!(settings.prefs(|p| (p.servers.len(), p.active_server_id.clone())), (0, String::new()));
        visit(&settings, &link).unwrap();
        let account = crate::settings::SavedServer { id: "a".into(), url: "http://nd".into(), ..Default::default() };
        let saved = |p: &crate::settings::StoredPrefs| (p.servers.iter().map(|s| s.id.clone()).collect::<Vec<_>>(), p.active_server_id.clone());
        settings.update(|p| p.servers.insert(0, account.clone()));
        assert!(visit_over(&settings).is_some());
        assert_eq!(settings.prefs(saved), (vec!["a".to_string()], "a".to_string()), "one saved meanwhile is in use then");
        settings.update(|p| (p.servers, p.active_server_id) = Default::default());
        visit(&settings, &link).unwrap();
        settings.change(|p| crate::providers::profile_activated(p.clone(), account.clone()));
        assert_eq!(settings.prefs(|p| p.servers.iter().map(|s| s.id.clone()).collect::<Vec<_>>()), ["a"]);
    }

    #[test]
    fn a_public_link_that_plays_nothing_opens_in_a_browser() {
        let gone = share_page("Gone", &[]);
        for (what, page) in [("another service's page", "<html><title>Hi</title></html>"), ("a share of nothing", gone.as_str()), ("a page cut short", "window.__SHARE_INFO__ = \"{\\\"tracks")] {
            let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
            wire.route("getAlbum", MISSING);
            wire.route(PUBLIC, page);
            let at = block(c.clone().shared_at(format!("nori://share?t=a&i=al9&n=Gone&u={}", nori_remote::encode(PUBLIC))));
            assert_eq!(at, Some(SharedAt::Elsewhere { name: "Gone".into(), public: Some(PUBLIC.into()) }), "{what}");
        }
    }

    /// The page a link leads to opens from the answer the link was looked up with. A failed lookup is not
    /// kept, a matching page is taken at any age, and the offline index stands in for a server out of reach.
    #[test]
    fn a_nori_links_page_is_asked_for_once() {
        let playlist = r#"{"subsonic-response":{"status":"ok","playlist":{"id":"p1","name":"Road","entry":[{"id":"s1","title":"All I Want"}]}}}"#;
        for (link, answer, read) in [
            ("nori://share?t=p&i=p1&n=Road", playlist, Read::PlaylistById { id: "p1".into() }),
            ("nori://share?t=a&i=al1&n=Blue", ALBUM, Read::AlbumById { id: "al1".into() }),
        ] {
            let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
            let found = || matches!(block(c.clone().shared_at(link.into())), Some(SharedAt::Here { .. }));
            wire.answer(MISSING);
            assert!(!found(), "{link}: not on the server");
            wire.answer(answer);
            let before = wire.asked().len();
            assert!(found(), "{link}: there by now");
            let mut pages = Vec::new();
            block(c.clone().read_each_in(None, read.clone(), |p| pages.push(p))).unwrap();
            assert!(matches!(&pages[..], [Page::AlbumPage { .. } | Page::PlaylistPage { .. }]), "{pages:?}");
            assert_eq!(wire.asked().len() - before, 1, "{link}: requests to look it up and show it");

            c.core.db.lock().execute("UPDATE cache SET ts=0", []).unwrap();
            assert!(found(), "{link}: a page kept long ago");
            assert_eq!(wire.asked().len() - before, 1, "{link}: opened without asking");

            let mut renamed = Shared::parse(link).unwrap();
            let answer = answer.replace(&renamed.name, "New name");
            renamed.name = "New name".into();
            wire.answer(&answer);
            assert_eq!(
                block(c.clone().shared_at(renamed.app_link())),
                Some(SharedAt::Here { source: None, kind: renamed.kind, id: renamed.id, name: renamed.name }),
                "{link}: renamed since the page was kept"
            );
            block(c.clone().read_each_in(None, read, |_| {})).unwrap();
            assert!(!found(), "{link}: the old name no longer matches");
            assert_eq!(wire.asked().len() - before, 2, "{link}: one refresh to look up and show the renamed page");

            c.core.db.lock().execute("UPDATE cache SET ts=0", []).unwrap();
            wire.answer(&answer);
            assert!(!found(), "{link}: the refreshed name must still match the link");
            assert_eq!(wire.asked().len() - before, 3, "{link}: rechecked the stale name");
        }

        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let album = crate::Album { id: "al1".into(), name: "Blue".into(), ..Default::default() };
        let song = crate::Song { id: "s1".into(), album_id: Some("al1".into()), ..Default::default() };
        crate::db::index(&mut c.core.db.lock(), &[], &[album], &[song]).unwrap();
        wire.fail(FailureKind::Connect);
        let at = block(c.clone().shared_at("nori://share?t=a&i=al1&n=Blue".into()));
        assert!(matches!(at, Some(SharedAt::Here { .. })), "out of reach, in the offline index");
    }

    #[test]
    fn a_group_opens_a_nori_link_in_the_member_that_holds_it() {
        let (_dir, group, a, b) = crate::sources::tests::saved_group();
        a.answer(MISSING);
        b.answer(ALBUM);
        let at = block(group.clone().shared_at("nori://share?t=a&i=al1&n=Blue".into()));
        assert_eq!(at, Some(SharedAt::Here { source: Some("b".into()), kind: ShareKind::Album, id: "al1".into(), name: "Blue".into() }));
    }

    #[test]
    fn the_sheet_makes_a_nori_link_or_the_servers_own() {
        let dir = nori_testdir::TempDir::new("share-sheet");
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        c.settings().open(&dir.join("settings.db").to_string_lossy()).unwrap();
        let share = |in_nori: bool| {
            block(c.clone().share(None, ShareKind::Album, "al1".into(), "Blue".into(), ShareSet { lasts: ShareLasts::Week, downloadable: true, in_nori }))
        };
        let made = r#"{"subsonic-response":{"status":"ok","shares":{"share":[{"url":"https://music.example/share/Ab1"}]}}}"#;
        assert!(c.share_in_nori(), "on until the sheet turns it off");

        wire.answer(made);
        assert_eq!(share(true).unwrap(), "https://app.nori.fm/share#t=a&i=al1&n=Blue&u=https%3A%2F%2Fmusic.example%2Fshare%2FAb1");
        assert!(wire.asked().last().unwrap().contains("createShare"));
        // Navidrome with sharing off.
        wire.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":0,"message":"Not implemented"}}}"#);
        assert_eq!(share(true).unwrap(), "https://app.nori.fm/share#t=a&i=al1&n=Blue", "a nori link needs no public one");
        wire.fail(FailureKind::Connect);
        assert!(share(true).is_err(), "a server out of reach is said, not papered over with a lesser link");

        wire.answer(made);
        assert_eq!(share(false).unwrap(), "https://music.example/share/Ab1", "off: the server's link, as before");
        assert!(!c.share_in_nori(), "the sheet opens as it was left");
        wire.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":0,"message":"Not implemented"}}}"#);
        assert!(share(false).is_err());

        c.settings().change(|p| crate::settings::StoredPrefs { sync_server: Some("https://sync.example/nori/".into()), ..p.clone() });
        wire.answer(made);
        assert!(share(true).unwrap().starts_with("https://sync.example/nori/share#t=a&i=al1"), "a sync server of one's own serves the page");
        assert!(c.share_in_nori());
    }
}

