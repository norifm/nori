//! A link to a song, album or playlist: the public one made by the server it is kept on, and nori's own,
//! which opens the item in nori where the library has it and carries the public one for where it has not.

use std::sync::Arc;

use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::CoreError;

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
fn public_address(address: &str) -> Option<String> {
    if address.len() > PUBLIC_MOST || address.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let url = url::Url::parse(address).ok()?;
    if is_share_link(address) || nori_remote::is_invite(address) || nori_sync::is_pairing_code(address.into()) {
        return None;
    }
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|h| !h.is_empty())).then(|| address.to_string())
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
        (!id.is_empty() && id.len() <= ID_MOST && !name.is_empty()).then(|| Shared { kind, id: id.into(), name: name.into(), public: public.and_then(public_address) })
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
    /// In the open profile's library: the album (a song's own) or playlist `id` of `source` to show,
    /// named `name` there.
    Here { source: Option<String>, kind: ShareKind, id: String, name: String },
    /// Not in it: the item's name to say so with, and the public link to open instead when it has one.
    Elsewhere { name: String, public: Option<String> },
}

/// Where nori link `link` leads with no profile open: nowhere here. None for a link that is none.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn shared_elsewhere(link: &str) -> Option<SharedAt> {
    Shared::parse(link).map(|s| SharedAt::Elsewhere { name: s.name, public: s.public })
}

/// Whether a library's `name` is the one a link carries: links are retyped and libraries retagged, so
/// case and the space around it do not count.
fn same_name(name: &str, shared: &str) -> bool {
    link_name(name).to_lowercase() == shared.trim().to_lowercase()
}

impl Client {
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
    /// the item, else elsewhere. None for a link that is none.
    pub async fn shared_at(self: Arc<Self>, link: String) -> Option<SharedAt> {
        let shared = Shared::parse(&link)?;
        let own = (!self.core.is_group()).then(|| (None, self.clone()));
        for (source, client) in own.into_iter().chain(self.core.others().into_iter().map(|(id, c)| (Some(id), c))) {
            if let Some((kind, id, name)) = client.shared_page(&shared).await {
                return Some(SharedAt::Here { source, kind, id, name });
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

