//! Cover prefetching (downloads, queue neighbours), cover URLs and cache keys. Prefetches use the same
//! URLs the UI requests, so a warmed cover is a cache hit.

use crate::client::Client;
use crate::providers::Login;
use crate::Core;

/// Row and card size. Shared because servers render each requested size on demand (over 1 s each).
pub(crate) const ROW: u32 = 320;
/// Player, notification and lock screen size.
pub(crate) const FULL: u32 = 800;

const SIZES: [u32; 2] = [ROW, FULL];

/// The rendition to fetch for a cover drawn `px` square: the row size up to it, else the full size.
/// The client decodes the rendition to its own size, so every view of a cover shares one of two
/// downloads (and the disk cache keeps two files per cover, not one per view size).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn cover_rendition(px: u32) -> u32 {
    if px <= ROW {
        ROW
    } else {
        FULL
    }
}

/// The smaller renditions of a cover, the larger first, which stand in while the one for a view of `px`
/// comes: a list's tile for the head of the page it opens. A tile has none: a larger one waits on no
/// more than it does.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn cover_stand_ins(px: u32) -> Vec<u32> {
    let own = cover_rendition(px);
    SIZES.into_iter().rev().filter(|&s| s < own).collect()
}

/// Whether cover id `id` (up to the next `&`) is an octo-fiesta provider's ([`crate::is_provider_id`]).
fn provider_cover_id(id: &str) -> bool {
    crate::is_provider_id(id.split('&').next().unwrap_or(id))
}

/// Cover sizes, URL parts and cache budgets, read once by the client, which builds URLs itself from
/// [`Core::cover_prefixes`].
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct CoverRules {
    pub row: u32,
    pub card: u32,
    pub full: u32,
    /// Appended to the signed `getCoverArt` prefix: `&id=<encoded>` then `&size=`.
    pub id_param: String,
    pub size_param: String,
    /// Memory share for decoded covers, and the disk cache size.
    pub memory_share: f64,
    pub disk_bytes: u64,
    /// Share of that memory kept while the app is not visible.
    pub hidden_share: f64,
    /// In a cover id of another source ([`crate::Keyed::of_source`]): what comes before it is the
    /// cover's id, what comes after names the source whose prefix it takes.
    pub source_mark: String,
}

/// What the cover addresses of one of a profile's sources (`source`, None: its own) start with, the
/// cover's id and size appended; None where the core makes each one ([`Core::cover_address`]).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct CoverPrefix {
    pub source: Option<String>,
    pub prefix: Option<String>,
}

/// Of the sizes an image server keeps ready, `ready`, the smallest at least `size`, so no picture is
/// softer than its size asks; the largest when `size` is past them all; `size` itself when the server
/// makes any size.
pub(crate) fn ready_size(ready: &[u32], size: u32) -> u32 {
    let at_least = ready.iter().copied().filter(|&r| r >= size).min();
    at_least.or_else(|| ready.iter().copied().max()).unwrap_or(size)
}

/// `cover` with its size filled in, when it is an address already (a plugin's, whatever the profile's
/// provider): `{size}` in it takes the size.
pub(crate) fn own_address(cover: &str, size: u32) -> Option<String> {
    cover.contains(ADDRESS_MARK).then(|| cover.replace(SIZE_HOLE, &size.to_string()))
}

/// The address of the picture `profile`'s circle shows at `size` px: the one the user picked, kept under
/// `data_dir`, while its icon is that picture; its account's while its icon is its letter; None for a glyph,
/// for a letter without a picture, and for a picture still on its way from another device.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_picture(data_dir: String, profile: crate::settings::SavedServer, size: u32) -> Option<String> {
    profile_picture_in(std::path::Path::new(&data_dir), &profile, size)
}

/// Resolve the picture without copying a saved profile or its credentials.
pub fn profile_picture_in(data_dir: &std::path::Path, profile: &crate::settings::SavedServer, size: u32) -> Option<String> {
    match profile.icon {
        crate::settings::ProfileIcon::Picture => crate::pictures::profile_picture_path(data_dir, profile).filter(|p| p.exists()).map(|p| crate::local::cover_address(&p.to_string_lossy())),
        crate::settings::ProfileIcon::Letter => profile.picture.as_deref().and_then(|p| own_address(p, size)),
        _ => None,
    }
}

const ADDRESS_MARK: &str = "://";
const SIZE_HOLE: &str = "{size}";

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn cover_rules() -> CoverRules {
    CoverRules {
        row: ROW,
        card: ROW,
        full: FULL,
        id_param: "&id=".into(),
        size_param: "&size=".into(),
        memory_share: 0.15,
        disk_bytes: 256 * 1024 * 1024,
        hidden_share: 0.25,
        source_mark: crate::ItemKey::SOURCE_MARK.into(),
    }
}

/// A cover id at one size.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct CoverWant {
    pub id: String,
    pub size: u32,
}

/// `arts` at both sizes, deduplicated, provider covers skipped, at most `cap` covers.
pub(crate) fn cover_wants(arts: Vec<String>) -> Vec<CoverWant> {
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut out = Vec::new();
    for art in arts.iter().filter(|a| !provider_cover_id(&crate::cover_id(a))) {
        if seen.insert(art.as_str()) {
            out.extend(SIZES.iter().map(|&size| CoverWant { id: art.clone(), size }));
        }
    }
    out
}

/// The covers a profile keeps for its downloads, so they have artwork offline: the profile they are kept
/// for, and their addresses.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct DownloadCovers {
    pub owner: String,
    pub urls: Vec<String>,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// The covers of every song downloaded or waiting to be: what the profile keeps, and nothing else.
    pub fn download_covers(&self) -> crate::Result<DownloadCovers> {
        Ok(DownloadCovers { owner: self.id.clone(), urls: self.cover_urls(self.downloads_covers()?) })
    }

    /// The URL of cover `id` at `size` px: its own when it is an address already (a plugin's song
    /// played elsewhere, in a jam or on a device this one controls), filled with the size the
    /// provider's image server keeps ready for `size` ([`ready_size`]), else as the provider of the source
    /// it names ([`crate::Keyed::of_source`]) makes it. None for a source the profile does not have.
    pub fn cover_address(&self, id: String, size: u32) -> Option<String> {
        self.cover_address_for(&id, size)
    }

    /// What the cover addresses of each of the profile's sources start with: its own first, then each
    /// other source's. A client builds a cover's URL from the prefix of the source its id names
    /// ([`CoverRules::source_mark`]).
    pub fn cover_prefixes(&self) -> Vec<CoverPrefix> {
        let own = CoverPrefix { source: None, prefix: self.cover_prefix() };
        std::iter::once(own).chain(self.others().into_iter().map(|(id, c)| CoverPrefix { source: Some(id), prefix: c.core.cover_prefix() })).collect()
    }
}

impl Core {
    /// Resolve a row's cover without copying its key or source.
    pub fn cover_address_for(&self, id: &str, size: u32) -> Option<String> {
        if id.starts_with("file://") && self.rules.read().asks {
            return None;
        }
        let (own, source) = crate::ItemKey::parts(id);
        let hosted = self.provider.read().hosted;
        if let Some(source) = source {
            match self.source(source) {
                Some(member) => return member.core.cover_address_for(own, size),
                // A paired player may have no copy of this group member.
                // HTTPS artwork is self-contained. Never treat a foreign file
                // path or an opaque server id as an address on this device.
                None if own.starts_with("https://") => return own_address(own, size),
                // A member of the host's group, which the host finds by the whole name.
                None if hosted => {}
                None => return None,
            }
        }
        let provider = self.provider();
        let address = own_address(own, ready_size(provider.cover_sizes(), size));
        Some(address.unwrap_or_else(|| provider.cover_address(self, if hosted { id } else { own }, size)))
    }

    /// The addresses of `arts` at both sizes ([`cover_wants`]).
    pub(crate) fn cover_urls(&self, arts: Vec<String>) -> Vec<String> {
        let mut urls: Vec<String> = cover_wants(arts).into_iter().filter_map(|w| self.cover_address(w.id, w.size)).collect();
        // An address with no size in it is the same at every size.
        urls.dedup();
        urls
    }

    /// Cover `id`'s address for a view of `px` ([`cover_rendition`]), and the addresses of the renditions
    /// that stand in while it comes ([`cover_stand_ins`]), but not its own again (a provider's picture
    /// of one size only). None for a source the profile does not have.
    pub fn cover_addresses(&self, id: &str, px: u32) -> Option<(String, Vec<String>)> {
        let own = self.cover_address_for(id, cover_rendition(px))?;
        let stand_ins = cover_stand_ins(px).into_iter().filter_map(|s| self.cover_address_for(id, s)).filter(|a| *a != own).collect();
        Some((own, stand_ins))
    }
}

/// Queue positions to prefetch around `index`, nearest first: the skip targets `previous` and `next`
/// (media3 indexes, -1 for none), then outwards both ways up to `ahead` steps (`ahead` 0: only
/// `previous`). In range, excluding `index`, deduplicated.
pub(crate) fn cover_neighbours(index: i32, previous: i32, next: i32, ahead: i32, len: u32) -> Vec<u32> {
    let ahead = ahead.max(0);
    let mut around = vec![previous, next];
    for d in 2..=ahead {
        around.push(index + d);
        around.push(index - d);
    }
    around.truncate(if ahead == 0 { 1 } else { ahead as usize * 2 });
    let mut out: Vec<u32> = Vec::with_capacity(around.len());
    for p in around {
        if p != index && p >= 0 && (p as u32) < len && !out.contains(&(p as u32)) {
            out.push(p as u32);
        }
    }
    out
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Upcoming songs' covers a phone fetches ahead: as many as songs are prepared ahead on this network.
    pub fn covers_ahead(&self) -> i32 {
        self.settings().in_effect(|p| nori_player::queue::precache_count(self.metered(), p.songs_ahead_wifi, p.songs_ahead_mobile)) as i32
    }
}

/// Covers to colour and prefetch around the current song.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct CoversAround {
    /// The current cover then the skip targets' (provider covers included), for colour extraction.
    pub near: Vec<String>,
    /// Prefetches: [`cover_wants`] of [`cover_neighbours`].
    pub wants: Vec<CoverWant>,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// [`CoversAround`] over the queue; positions are media3 indexes, -1 for none.
    pub fn covers_around(&self, index: i32, previous: i32, next: i32, ahead: i32) -> CoversAround {
        // Only the ids asked about are looked at, not the whole queue.
        let session = &self.session;
        session.playlist(|p| {
            let ids = p.ids();
            around(ids.len() as u32, |i| session.cover_art(&ids[i as usize]), index, previous, next, ahead)
        })
    }
}

/// [`CoversAround`] for a queue of `len`, `art` giving position `i`'s cover.
fn around(len: u32, art: impl Fn(u32) -> Option<String>, index: i32, previous: i32, next: i32, ahead: i32) -> CoversAround {
    let at = |i: u32| (i < len).then(|| art(i)).flatten();
    let current = u32::try_from(index).ok().and_then(at);
    let near = current.into_iter().chain(cover_neighbours(index, previous, next, 1, len).into_iter().filter_map(at)).collect();
    let wants = cover_wants(cover_neighbours(index, previous, next, ahead, len).into_iter().filter_map(at).collect());
    CoversAround { near, wants }
}

/// `base` without scheme, trailing slash or `/rest`.
fn host_of(base: &str) -> &str {
    let base = base.trim().trim_end_matches('/');
    let base = base.strip_suffix("/rest").unwrap_or(base);
    base.split_once("://").map_or(base, |(_, rest)| rest)
}

/// Auth and protocol query params on Subsonic's getCoverArt requests.
const SIGNATURE: [&str; 8] = ["u", "t", "s", "p", "apiKey", "v", "c", "f"];

/// Whether cover URL `url` is a provider's ([`provider_cover_id`]); such covers are not cached since they
/// change once the item is downloaded. Allocation-free (Android calls it per cover via `@FastNative`).
pub fn is_provider_cover(url: &str) -> bool {
    url.starts_with("nori-jam://") || url.match_indices("&id=").any(|(at, mark)| provider_cover_id(&url[at + mark.len()..]))
}

/// What the cover loader (nori-covers) fetches through and keys covers by: the platform's transport,
/// which may come after the loader opens (Android opens it on the main thread, before its HTTP client
/// exists), and the servers' second addresses, so a cover cached through one address is found through
/// the other.
#[derive(Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct CoverNet {
    /// The open guest, if any. Its thumbnails stay in memory and leave with the session.
    pub(crate) guest: parking_lot::Mutex<std::sync::Weak<Client>>,
    transport: std::sync::Mutex<Option<std::sync::Arc<dyn crate::transport::Transport>>>,
    transport_set: std::sync::Condvar,
    /// (alt host, primary host) pairs.
    alike: std::sync::RwLock<Vec<(String, String)>>,
    /// The open profiles, the last opened last: whose login a server refused with a cover.
    clients: std::sync::RwLock<Vec<std::sync::Weak<Client>>>,
}

/// How often a cover is asked for anew whose server locked the account, unlocked it, and locked it again.
const RELOCKED: usize = 4;

/// How long a cover fetch waits for [`CoverNet::set_transport`] at startup.
const TRANSPORT_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

#[cfg_attr(feature = "ffi", uniffi::export)]
impl CoverNet {
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new() -> std::sync::Arc<CoverNet> {
        std::sync::Arc::default()
    }

    /// Sets the transport covers are fetched through.
    pub fn set_transport(&self, transport: std::sync::Arc<dyn crate::transport::Transport>) {
        *self.transport.lock().unwrap_or_else(|e| e.into_inner()) = Some(transport);
        self.transport_set.notify_all();
    }
}

impl CoverNet {
    /// Fetching through `transport` from the start.
    pub fn over(transport: std::sync::Arc<dyn crate::transport::Transport>) -> std::sync::Arc<CoverNet> {
        let net = CoverNet::new();
        net.set_transport(transport);
        net
    }

    /// Covers at the addresses of `client`'s profile are asked for with its login.
    pub(crate) fn serves(&self, client: &std::sync::Arc<Client>) {
        let mut clients = self.clients.write().unwrap_or_else(|e| e.into_inner());
        clients.retain(|c| c.strong_count() > 0);
        clients.push(std::sync::Arc::downgrade(client));
    }

    fn client(&self, url: &str) -> Option<std::sync::Arc<Client>> {
        let clients = self.clients.read().unwrap_or_else(|e| e.into_inner()).clone();
        crate::providers::subsonic::server::signed_for(clients.iter().rev().filter_map(std::sync::Weak::upgrade), url)
    }

    /// Registers `alt` as another address of `primary` for [`CoverNet::key_parts`].
    pub fn alike(&self, primary: &str, alt: &str) {
        let (p, a) = (host_of(primary), host_of(alt));
        if a.is_empty() || p.is_empty() || a == p {
            return;
        }
        let mut alike = self.alike.write().unwrap_or_else(|e| e.into_inner());
        alike.retain(|(x, _)| x != a);
        alike.push((a.to_string(), p.to_string()));
    }

    /// Feeds the primary host, path and query to `part` without allocating. Only Subsonic covers omit
    /// [`SIGNATURE`] since other sites can use those parameters for the image's version or size.
    pub fn key_parts(&self, url: &str, part: impl FnMut(&[u8])) {
        self.cover_key(url, false, part);
    }

    /// Older downloads omitted Subsonic's parameters on every site. Returns true only when that
    /// key differs from the current one. It can stand in for several versions of a picture.
    pub fn previous_key_parts(&self, url: &str, part: impl FnMut(&[u8])) -> bool {
        self.cover_key(url, true, part)
    }

    fn cover_key(&self, url: &str, previous: bool, mut part: impl FnMut(&[u8])) -> bool {
        let (head, query) = url.split_once('?').unwrap_or((url, ""));
        let subsonic = head.ends_with("/rest/getCoverArt") || head.ends_with("/rest/getCoverArt.view");
        let signature = |pair: &str| SIGNATURE.contains(&pair.split_once('=').map_or(pair, |(k, _)| k));
        if previous && (subsonic || query.is_empty() || !query.split('&').any(signature)) {
            return false;
        }
        let (base, path) = match head.find("/rest/") {
            Some(i) => (&head[..i], &head[i..]),
            // Another site's image (a provider's own): its path names it.
            None => {
                let host = head.find("://").map_or(0, |s| s + 3);
                head[host..].find('/').map_or((head, ""), |p| head.split_at(host + p))
            }
        };
        let host = host_of(base);
        {
            let alike = self.alike.read().unwrap_or_else(|e| e.into_inner());
            part(alike.iter().find(|(a, _)| a == host).map_or(host, |(_, p)| p.as_str()).as_bytes());
        }
        part(path.as_bytes());
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            if (subsonic || previous) && signature(pair) {
                continue;
            }
            part(b"&");
            part(pair.as_bytes());
        }
        true
    }

    /// The transport, waiting up to [`TRANSPORT_WAIT`] for [`CoverNet::set_transport`].
    fn transport(&self) -> Result<std::sync::Arc<dyn crate::transport::Transport>, crate::transport::TransportError> {
        let set = self.transport.lock().unwrap_or_else(|e| e.into_inner());
        let (set, _) = self.transport_set.wait_timeout_while(set, TRANSPORT_WAIT, |t| t.is_none()).unwrap_or_else(|e| e.into_inner());
        set.clone().ok_or_else(|| crate::transport::TransportError::Failed { kind: crate::transport::FailureKind::Other, detail: Some("no transport for covers".into()) })
    }
}

#[async_trait::async_trait]
impl crate::transport::Transport for CoverNet {
    /// Waits while the server has the account locked; one that stays so is too busy (429).
    async fn get(&self, url: String, timeout_ms: u32) -> Result<crate::transport::TransportResponse, crate::transport::TransportError> {
        for _ in 0..RELOCKED {
            match self.unless_locked(&url, timeout_ms).await? {
                Some(answer) => return Ok(answer),
                None if self.unlocked(&url).await => {}
                None => break,
            }
        }
        Ok(crate::transport::TransportResponse { status: 429, body: Vec::new(), headers: Vec::new() })
    }

    async fn send(&self, request: crate::transport::Exchange) -> Result<crate::transport::TransportResponse, crate::transport::TransportError> {
        self.transport()?.send(request).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> crate::transport::Network {
        self.transport().map_or(crate::transport::Network::Unmetered, |t| t.network())
    }
}

impl CoverNet {
    /// The cover at `url`, or None while its server has the account locked: worth asking for again once
    /// [`CoverNet::unlocked`].
    pub async fn unless_locked(&self, url: &str, timeout_ms: u32) -> Result<Option<crate::transport::TransportResponse>, crate::transport::TransportError> {
        if url.starts_with("nori-jam://") {
            let client = self.guest.lock().upgrade();
            let body = match client {
                Some(client) => client.jam_cover_asked(url).await.map_err(|e| crate::transport::TransportError::Failed { kind: crate::transport::FailureKind::Connect, detail: Some(e.to_string()) })?,
                None => None,
            };
            return Ok(Some(crate::transport::TransportResponse { status: if body.is_some() { 200 } else { 404 }, body: body.unwrap_or_default(), headers: Vec::new() }));
        }
        let client = self.client(url);
        // Each would count as one more wrong login.
        if client.as_ref().is_some_and(|c| c.core().signed_out()) {
            return Ok(Some(crate::transport::TransportResponse { status: 200, body: crate::providers::subsonic::server::LOGIN_REFUSED.to_vec(), headers: Vec::new() }));
        }
        let sent = nori_time::Instant::now();
        let answer = self.transport()?.get(url.to_string(), timeout_ms).await?;
        let Some(client) = client.filter(|c| c.may_be_locked(&answer.body)) else { return Ok(Some(answer)) };
        match client.login_since(sent).await {
            Login::Locked => Ok(None),
            Login::Refused => Ok(Some(answer)),
            // The lock has just ended.
            Login::Taken => self.transport()?.get(url.to_string(), timeout_ms).await.map(Some),
        }
    }

    /// Waits until the server of the cover at `url` takes the login again; false when the account stays locked
    /// longer than a lock lasts.
    pub async fn unlocked(&self, url: &str) -> bool {
        match self.client(url) {
            Some(c) => c.login_past_lock(nori_time::Instant::now()).await != Login::Locked,
            None => true,
        }
    }
}

/// Writes cover `id`'s URL at `size` into `out` (cleared): `prefix` (`Core::url_prefix`), then the id
/// escaped like Android's `Uri.encode` (not `api::encode`, which differs on `!'()*`), then the size.
/// Twin of `Library.coverUrl` (Library.kt).
pub fn cover_url_into(out: &mut String, prefix: &str, id: &str, size: i32) {
    use std::fmt::Write;
    out.clear();
    out.push_str(prefix);
    out.push_str("&id=");
    uri_encode(out, id);
    out.push_str("&size=");
    let _ = write!(out, "{size}");
}

/// Android's `Uri.encode`: keeps alphanumerics and `_-!.~'()*`, percent-encodes other UTF-8 bytes.
fn uri_encode(out: &mut String, s: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || "_-!.~'()*".contains(c) {
            out.push(c);
        } else {
            let mut utf8 = [0u8; 4];
            for &b in c.encode_utf8(&mut utf8).as_bytes() {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 15) as usize] as char);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A circle shows the picture picked while that is its icon, read from where it is kept; its account's
    /// beside its letter; nothing for a face.
    #[test]
    fn a_profile_circle_shows_its_picture() {
        use crate::settings::{profile_with_icon, profile_with_picture, ProfileIcon, SavedServer};
        let account = SavedServer { picture: Some("https://p.example/{size}.jpg".into()), ..SavedServer::default() };
        let picked = profile_with_picture(account.clone(), "a-1.png".into());
        let dir = nori_testdir::TempDir::new("profile-picture");
        let data = dir.path().to_string_lossy().into_owned();
        assert_eq!(profile_picture(data.clone(), picked.clone(), 64), None, "synced, and its file is yet to come");
        crate::pictures::keep_picture_file(dir.path(), "a-1.png", b"png").unwrap();
        let address = profile_picture(data, picked, 64).unwrap();
        assert_eq!(crate::local::cover_path(&address).map(std::path::PathBuf::from), Some(dir.path().join("pictures").join("a-1.png")));
        assert_eq!(profile_picture("/data".into(), account.clone(), 64).as_deref(), Some("https://p.example/64.jpg"));
        assert_eq!(profile_picture("/data".into(), profile_with_icon(account, ProfileIcon::Sing), 64), None);
    }

    #[test]
    fn downloads_keep_the_covers_of_every_song_queued_or_done_and_no_others() {
        let core = crate::Core::new(String::new(), "profile-1".into(), Default::default()).unwrap();
        core.configure(crate::ServerConfig { url: "http://m".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        let song = |id: &str, art: &str| crate::Song { id: id.into(), title: id.into(), cover_art: Some(art.into()), ..Default::default() };
        let songs: Vec<crate::Song> = (0..=600).map(|n| song(&format!("s{n}"), &format!("al-{n}"))).collect();
        core.download_queue(songs.clone()).unwrap();
        core.download_settle(vec![crate::ItemKey::own("s0")], vec![true]).unwrap();
        core.download_remove(crate::ItemKey::own("s1")).unwrap();
        let kept = core.download_covers().unwrap();
        assert_eq!(kept.owner, "profile-1");
        let ids = |urls: &[String]| urls.iter().filter(|u| u.ends_with("size=320")).map(|u| u.split("&id=").nth(1).unwrap().split('&').next().unwrap().to_string()).collect::<std::collections::BTreeSet<_>>();
        let mut want: std::collections::BTreeSet<String> = (0..=600).map(|n| format!("al-{n}")).collect();
        want.remove("al-1");
        assert_eq!(ids(&kept.urls), want);
        assert_eq!(kept.urls.len(), want.len() * SIZES.len());
    }

    #[test]
    fn cover_keys() {
        let core = crate::Core::new(String::new(), "t".into(), Default::default()).unwrap();
        core.configure(crate::ServerConfig { url: "http://m".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        let urls = core.cover_urls(["al 1", "ext-2", "al 1"].map(String::from).to_vec());
        let prefix = core.url_prefix("getCoverArt");
        assert_eq!(urls, [format!("{prefix}&id=al%201&size=320"), format!("{prefix}&id=al%201&size=800")]);
        assert_eq!(core.cover_address("al 1".into(), 320).unwrap(), urls[0]);
        // A plugin's cover is its own address on any profile (a YouTube song on a device this one controls).
        assert_eq!(core.cover_address("https://yt.example/c=w{size}-h{size}".into(), 320).unwrap(), "https://yt.example/c=w320-h320");
        assert_eq!(core.cover_urls(vec!["https://yt.example/plain.jpg".into()]), ["https://yt.example/plain.jpg"], "one address, whatever the size");

        let foreign = |id: &str| crate::ItemKey { id: id.into(), source: Some("other-device".into()) }.text().into_owned();
        assert_eq!(core.cover_address(foreign("https://yt.example/c=w{size}"), 320).as_deref(), Some("https://yt.example/c=w320"));
        assert_eq!(core.cover_address(foreign("file:///private/cover.jpg"), 320), None);
        assert_eq!(core.cover_address(foreign("album-42"), 320), None);

        // Cover key ignores signature and address.
        let core = crate::Core::new(String::new(), "t".into(), Default::default()).unwrap();
        core.configure(crate::ServerConfig { url: "https://keys.example".into(), user: "u".into(), password: "one".into(), ..Default::default() }).unwrap();
        let before = core.cover_address("pl-6b2d_65f0".into(), 320).unwrap();
        core.configure(crate::ServerConfig { url: "https://keys.example".into(), user: "u".into(), password: "two".into(), ..Default::default() }).unwrap();
        let after = core.cover_address("pl-6b2d_65f0".into(), 320).unwrap();
        assert_ne!(before, after);
        assert_eq!(key(&before), key(&after));
        assert_eq!(key(&before), b"keys.example/rest/getCoverArt&id=pl-6b2d_65f0&size=320");
        assert_ne!(key(&before), key(&core.cover_address("pl-6b2d_65f0".into(), 800).unwrap()));
        assert_ne!(key(&before), key(&core.cover_address("al-1".into(), 320).unwrap()));
        let net = CoverNet::default();
        let key = |url: &str| {
            let mut out = Vec::new();
            net.key_parts(url, |p| out.extend_from_slice(p));
            out
        };
        net.alike("http://keys.lan:4533/", "https://keys.example");
        assert_eq!(key("http://keys.lan:4533/rest/getCoverArt?u=a&t=x&s=y&id=al-1&size=320"), key("https://keys.example/rest/getCoverArt?u=b&id=al-1&size=320"));
        assert_eq!(key("https://keys.example/music/rest/getCoverArt.view?u=a&s=x&id=al-1"), key("https://keys.example/music/rest/getCoverArt.view?u=b&s=y&id=al-1"));
        assert_ne!(key("https://other.example/rest/getCoverArt?id=al-1&size=320"), key("https://keys.example/rest/getCoverArt?id=al-1&size=320"));
        // A station's revised logo and a plugin's larger rendition each need their own file.
        assert_ne!(key("https://radio.example/apple-touch-icon.png?v=4&w=1"), key("https://radio.example/apple-touch-icon.png?v=5&w=1"));
        let (large, stand_ins) = core.cover_addresses("https://img.example/rest/image?s={size}", FULL).unwrap();
        assert_ne!(key(&large), key(&stand_ins[0]));
        // Images named by their path, not a query.
        assert_ne!(key("https://yt3.googleusercontent.com/abc=w320-h320-l90-rj"), key("https://yt3.googleusercontent.com/def=w320-h320-l90-rj"));
        assert_ne!(key("https://yt3.googleusercontent.com/abc=w320-h320-l90-rj"), key("https://yt3.googleusercontent.com/abc=w800-h800-l90-rj"));
    }

    #[test]
    fn the_smallest_ready_size_at_least_the_one_wanted_is_fetched() {
        for (ready, size, want) in [(&[226, 544, 1200][..], 320, 544), (&[226, 544, 1200], 800, 1200), (&[1200, 226, 544], 544, 544), (&[226, 544, 1200], 200, 226), (&[226, 544, 1200], 5000, 1200), (&[], 320, 320)] {
            assert_eq!(ready_size(ready, size), want, "{ready:?} for {size}");
        }
    }

    #[test]
    fn a_cover_stands_in_at_its_other_rendition() {
        let core = crate::Core::new(String::new(), "t".into(), Default::default()).unwrap();
        core.configure(crate::ServerConfig { url: "http://m".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        let at = |size| core.cover_address("al 1".into(), size).unwrap();
        assert_eq!(core.cover_addresses("al 1", 1080), Some((at(FULL), vec![at(ROW)])), "a page's head: its tile's");
        assert_eq!(core.cover_addresses("al 1", 160), Some((at(ROW), Vec::new())), "a tile: none");
        assert_eq!(core.cover_addresses("https://yt.example/plain.jpg", 1080).unwrap().1, Vec::<String>::new(), "one size only: nothing stands in");
    }

    #[test]
    fn every_view_size_shares_one_of_the_two_renditions() {
        for px in [1, 80, 264, ROW] {
            assert_eq!(cover_rendition(px), ROW, "{px}");
        }
        for px in [ROW + 1, 440, 544, FULL, 2400] {
            assert_eq!(cover_rendition(px), FULL, "{px}");
        }
    }

    #[test]
    fn cover_wants_dedup() {
        let arts = ["a", "ext-1", "b", "a", "pl-deezer-2", "c"].map(String::from).to_vec();
        let w = cover_wants(arts);
        assert_eq!(w.iter().map(|w| (w.id.as_str(), w.size)).collect::<Vec<_>>(), [("a", 320), ("a", 800), ("b", 320), ("b", 800), ("c", 320), ("c", 800)]);
    }

    #[test]
    fn provider_cover_detection() {
        for (url, provider) in [
            ("https://m.example/rest/getCoverArt.view?u=a&t=b&s=c&id=ext-deezer-song-1&size=320", true),
            ("https://m.example/rest/getCoverArt.view?u=a&id=pl-deezer-12&size=800", true),
            // Navidrome's own playlists.
            ("https://m.example/rest/getCoverArt.view?u=a&id=pl-6b2d0c1e-5f7a-4e21-9d3c-0a1b2c3d4e5f_65f0a1b2&size=800", false),
            ("https://m.example/rest/getCoverArt.view?u=a&id=pl-abcdefab-5f7a_0&size=800", false),
            ("&id=pl-12", false),
            ("https://m.example/rest/getCoverArt.view?u=a&id=al-3&size=320", false),
            ("https://m.example/rest/getCoverArt.view?id=ext-1", false),
            ("https://m.example/ext-1?xid=ext-2", false),
            ("&id=pl-", false),
            ("&id=pl-qobuz-7&size=320", true),
            ("&id=p", false),
            ("", false),
        ] {
            assert_eq!(is_provider_cover(url), provider, "{url}");
        }
    }

    fn key(url: &str) -> Vec<u8> {
        let mut out = Vec::new();
        CoverNet::default().key_parts(url, |p| out.extend_from_slice(p));
        out
    }

    #[test]
    fn near_covers_wanted() {
        assert_eq!(cover_neighbours(5, 4, 6, 3, 100), [4, 6, 7, 3, 8, 2]);
        // Shuffle: skip targets anywhere, steps still from the current song.
        assert_eq!(cover_neighbours(5, 40, 12, 2, 100), [40, 12, 7, 3]);
        assert_eq!(cover_neighbours(5, 4, 6, 1, 100), [4, 6]);
        assert_eq!(cover_neighbours(5, 4, 6, 0, 100), [4]);
        assert_eq!(cover_neighbours(0, -1, 1, 3, 3), [1, 2]);
        assert_eq!(cover_neighbours(1, 0, 0, 2, 2), [0]);

        // Around lists near and wants.
        let arts: Vec<Option<String>> = ["a", "b", "c", "ext-d", "b"].iter().map(|s| Some(s.to_string())).chain([None]).collect();
        let r = around(arts.len() as u32, |i| arts[i as usize].clone(), 1, 0, 2, 3);
        assert_eq!(r.near, ["b", "a", "c"]);
        assert_eq!(r.wants.iter().map(|w| (w.id.as_str(), w.size)).collect::<Vec<_>>(), [("a", 320), ("a", 800), ("c", 320), ("c", 800), ("b", 320), ("b", 800)]);
        assert_eq!(around(0, |_| unreachable!(), -1, -1, -1, 2), CoversAround { near: vec![], wants: vec![] });
    }

}
