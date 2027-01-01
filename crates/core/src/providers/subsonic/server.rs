//! The server under a Subsonic profile: its signed URLs, address choice and fallback, music folder
//! scoping, writes and their offline queue, and the library walk.

use std::sync::atomic::Ordering;

use nori_time::{Duration, Instant};
use rusqlite::{params, OptionalExtension};

use super::lockout::{self, Known, Login, Meant, LOCK, LOCK_ASKED};
use super::{rows, wire};
use crate::db::items::{album_changes, compared, AlbumChange, Kept};
use crate::client::{blank, pairs, Client, NetResult, Starrable, Unsent, Write};
use crate::transport::{self, FailureKind, NetError, Outcome, Transport};
use crate::providers::local::{SyncProgress, SyncUnit};
use crate::providers::{jellyfin, LibraryState, SYNCED_AT};
use crate::{api, browse, settings, Core, IngestStats, Result, ServerConfig, ServerInfo};

/// Ping timeout for the first address before falling back to the second.
pub(in crate::providers) const ADDRESS_PROBE_MS: u32 = 2_500;
/// How much longer the first address has once the second answered.
const ADDRESS_GRACE_MS: u32 = 400;

/// Tries the server puts off before a queued write is dropped, counted [`TRY_SPACING_MS`] apart.
const MOST_TRIES: i64 = 10;
const TRY_SPACING_MS: i64 = 3_600_000;
/// Age at which a queued write the server puts off is dropped: Last.fm refuses scrobbles older than this.
const OLDEST_MS: i64 = 14 * 86_400_000;

/// The waits before a page of the library walk that was lost on its way is asked for again. A walk begins
/// at the first page, so on a poor network a large library would otherwise never be read whole. Android's
/// OkHttp sends an answer dropped on a used connection once more by itself, at once and with no wait.
const PAGE_WAITS: [Duration; 3] = if cfg!(test) { [Duration::ZERO; 3] } else { [Duration::from_millis(500), Duration::from_secs(2), Duration::from_secs(5)] };
/// How long after it was first asked for a page is still asked for again: one more try after a read
/// timeout, so a server gone silent does not keep a phone awake.
const PAGE_PATIENCE: Duration = Duration::from_secs(40);

/// Those of [`Client::subsonic_sync_changed`], for all it asks together: the walk is there to go on with.
const CHANGED_WAITS: &[Duration] = PAGE_WAITS.split_at(2).0;
/// Songs a request of the walk reads, as [`Client::subsonic_sync_changed`] judges what one costs.
const WALK_PAGE: usize = if cfg!(test) { 1 } else { 500 };

/// The queued write sent without an answer, by its row: the server may have it.
const UNSURE: &str = "pending.unsure";

/// Replaces the play queue the server keeps for the account.
const SAVE_QUEUE: &str = "savePlayQueue";
pub(crate) const DELETE_PLAYLIST: &str = "deletePlaylist";

/// Longer requests are POSTed as a form (OpenSubsonic's `formPost`, which Navidrome takes): proxies
/// refuse long URLs with 414, some from 4 KB.
const LONGEST_URL: usize = 2_000;

/// The endpoints that take `musicFolderId`.
const FOLDERED: [&str; 7] = ["getAlbumList2", "getArtists", "search3", "getRandomSongs", "getStarred2", "getSongsByGenre", "getIndexes"];

impl ServerConfig {
    /// The server these settings sign requests for.
    pub(super) fn server(&self) -> api::Server {
        let auth = match (&self.api_key, self.legacy_auth) {
            (Some(k), _) if !k.is_empty() => api::Auth::ApiKey(k),
            (_, true) => api::Auth::Legacy { user: &self.user, password: &self.password },
            _ => api::Auth::Token { user: &self.user, password: &self.password },
        };
        api::Server::with(&self.url, auth)
    }
}

/// A queued Subsonic star or unstar identifies the kind by the parameter name alone.
const STAR_PARAMS: [(Starrable, &str); 3] = [(Starrable::Song, "id"), (Starrable::Album, "albumId"), (Starrable::Artist, "artistId")];

/// The endpoint and parameters of a write; None for a saved playlist, which Subsonic doesn't keep (its
/// playlists are the account's own or shared).
pub(super) fn request(w: Write) -> Option<(&'static str, Vec<(String, String)>)> {
    let playlist = |key: &str, value: String, song_key: &str, songs: Vec<String>| {
        std::iter::once((key.into(), value)).chain(songs.into_iter().map(|song| (song_key.into(), song))).collect::<Vec<_>>()
    };
    Some(match w {
        Write::Star { kind, id, on } => {
            let param = STAR_PARAMS.into_iter().find_map(|(item, key)| (item == kind).then_some(key))?;
            (if on { "star" } else { "unstar" }, vec![(param.into(), id)])
        }
        Write::CreatePlaylist { name, song_ids } => ("createPlaylist", playlist("name", name, "songId", song_ids)),
        Write::AddToPlaylist { id, song_ids } => ("updatePlaylist", playlist("playlistId", id, "songIdToAdd", song_ids)),
        Write::RemoveFromPlaylist { id, index } => ("updatePlaylist", vec![("playlistId".into(), id), ("songIndexToRemove".into(), index.to_string())]),
        Write::RenamePlaylist { id, name } => ("updatePlaylist", vec![("playlistId".into(), id), ("name".into(), name)]),
        // `createPlaylist` with a playlist's id replaces its songs.
        Write::ReplacePlaylist { id, song_ids } => ("createPlaylist", playlist("playlistId", id, "songId", song_ids)),
        Write::DeletePlaylist { id } => (DELETE_PLAYLIST, vec![("id".into(), id)]),
        Write::CreateRadio { name, stream_url } => ("createInternetRadioStation", vec![("name".into(), name), ("streamUrl".into(), stream_url)]),
        Write::DeleteRadio { id } => ("deleteInternetRadioStation", vec![("id".into(), id)]),
        Write::Scrobble { id, submission, time_ms } => {
            let mut p = vec![("id".into(), id), ("submission".into(), submission.to_string())];
            if let Some(t) = time_ms {
                p.push(("time".into(), t.to_string()));
            }
            ("scrobble", p)
        }
        Write::SaveQueue { ids, current, position_ms } => {
            let mut p: Vec<_> = ids.into_iter().map(|id| ("id".into(), id)).collect();
            if let Some(c) = current {
                p.push(("current".into(), c));
            }
            p.push(("position".into(), position_ms.to_string()));
            (SAVE_QUEUE, p)
        }
    })
}

async fn ask(transport: &dyn Transport, server: &api::Server, endpoint: &str, timeout_ms: u32) -> NetResult<()> {
    answer(transport, server, endpoint, timeout_ms).await.0
}

/// Whether `server` answers `endpoint` without an error, and the name it gives.
async fn answer(transport: &dyn Transport, server: &api::Server, endpoint: &str, timeout_ms: u32) -> (NetResult<()>, String) {
    match transport::get(transport, server.url(endpoint, &[]), timeout_ms).await {
        Ok(body) => wire::login_reply(&body),
        Err(e) => (Err(e), String::new()),
    }
}

async fn ping(transport: &dyn Transport, server: &api::Server, timeout_ms: u32) -> NetResult<()> {
    ask(transport, server, "ping", timeout_ms).await
}

/// Signs in to `server`. Refused only while the account is locked, it waits the lock out ([`lockout`]): until
/// then the server's answer says nothing of this login. `password`: the user and password, but not for a key.
async fn sign_in(transport: &dyn Transport, server: &api::Server, password: Option<&(String, String)>) -> NetResult<()> {
    let (said, name) = takes_login(transport, server).await;
    let Err(refusal) = said else { return Ok(()) };
    if !refuses_login(&refusal) {
        return Err(refusal);
    }
    let meant = match password.filter(|_| name.eq_ignore_ascii_case("navidrome") && locks(&refusal)) {
        Some(password) => lockout::meant(transport, server, password).await,
        None => None,
    };
    let wait = match meant {
        Some(Meant::Wrong) => None,
        // Asked until the lock ends.
        Some(Meant::Right) => Some((LOCK, LOCK_ASKED)),
        // Perhaps a wrong one: asked once it ended, as each try would count.
        Some(Meant::Busy) => Some((LOCK, LOCK)),
        Some(Meant::PerhapsKey) | None => lockout::left(server).filter(|_| locks(&refusal)).map(|left| (left, left)),
    };
    if let Some((left, every)) = wait {
        crate::alog::info("the account is locked for wrong logins; signing in once that ends");
        let asked = Instant::now();
        while asked.elapsed() < left {
            crate::sources::after(every).await;
            match takes_login(transport, server).await.0 {
                Err(e) if refuses_login(&e) => {}
                said => return said,
            }
        }
    }
    lockout::refused(server);
    Err(if meant == Some(Meant::Right) { TOO_MANY } else { refusal })
}

/// Subtidal answers `ping` publicly. Its private endpoint also reports a missing Tidal session
/// (code 0). Other servers may lack this endpoint, so only a login refusal counts there.
async fn takes_login(transport: &dyn Transport, server: &api::Server) -> (NetResult<()>, String) {
    let pinged = answer(transport, server, "ping", 0).await;
    if pinged.0.is_err() {
        return pinged;
    }
    let private = answer(transport, server, LOGIN_ASKED, 0).await;
    if pinged.1.eq_ignore_ascii_case("subtidal") || private.0.as_ref().is_err_and(refuses_login) {
        private
    } else {
        pinged
    }
}

/// The endpoint that says whether the server takes the login: small, and never public.
const LOGIN_ASKED: &str = "getMusicFolders";

/// Endpoints a server may answer whatever the login: only a refusal says something of it.
const PUBLIC: [&str; 2] = ["ping", "getOpenSubsonicExtensions"];

/// How often a request is sent anew that found the account locked, unlocked, and locked again.
const RELOCKED: usize = 4;

/// A song or a cover refused before a lock ended is heard of within this after.
const JUST_UNLOCKED: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 2_000 });

// Keep request timestamps ordered even when a test pauses the account lock's expiry.
#[cfg(test)]
thread_local! {
    static LOCK_NOW: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

fn lock_elapsed(since: Instant) -> Duration {
    #[cfg(test)]
    if let Some(now) = LOCK_NOW.get() {
        return now.saturating_duration_since(since);
    }
    since.elapsed()
}

/// Covers the browser could not load, reported within this of each other, are one page's.
const COVERS_FAILED: Duration = Duration::from_secs(1);

/// The one of `clients` whose server `url` is at: with two accounts on it, the one `url` signs in as.
pub(crate) fn signed_for(clients: impl Iterator<Item = std::sync::Arc<Client>>, url: &str) -> Option<std::sync::Arc<Client>> {
    let mut at: Vec<_> = clients.filter(|c| c.serves(url)).collect();
    let signs = at.iter().position(|c| url.contains(c.core.server.read().login()));
    (!at.is_empty()).then(|| at.swap_remove(signs.unwrap_or(0)))
}

/// The longest answer looked into for a refused login: an error is a line, a page is far longer.
const LONGEST_REFUSAL: usize = 4096;

/// How long a server that refuses the login is left alone before one request tries it again. Navidrome refuses
/// even the right password for 20 s after five wrong ones ([`lockout`]), so signing in again would wait or fail
/// while pages, covers and songs went on asking.
const LOGIN_REST: std::time::Duration = std::time::Duration::from_secs(10);

/// A refused login, as a server says it: what a request gets that is not sent ([`LOGIN_REST`]).
pub(crate) const LOGIN_REFUSED: &[u8] = br#"{"subsonic-response":{"status":"failed","error":{"code":40,"message":"signed out"}}}"#;

/// Whether `e` is the server refusing the login: a wrong user, password or key, or a way of signing in it
/// doesn't take (Subsonic's errors 40 to 44).
fn refuses_login(e: &NetError) -> bool {
    matches!(e, NetError::Api { code: 40..=44, .. })
}

/// Whether `e` is the refusal Navidrome gives a login while the account is locked, and a wrong one.
fn locks(e: &NetError) -> bool {
    matches!(e, NetError::Api { code: 40, .. })
}

/// Whether `body`, short as an error is, refuses the login.
pub(crate) fn refusal(body: &[u8]) -> bool {
    body.len() <= LONGEST_REFUSAL && wire::parse(body).is_err_and(|e| refuses_login(&e.into()))
}

/// A lock that outlasts the wait, as another device goes on trying: the server is too busy for this login.
const TOO_MANY: NetError = NetError::Http { status: 429 };

/// Whether a server is there, by its answer to a ping: one that refuses the login is.
fn answers(said: &NetResult<()>) -> bool {
    matches!(said, Ok(()) | Err(NetError::Api { .. }))
}

/// Whether the `first` address answers. Both are asked: away from home a dead first one is not waited for
/// once the `second` has answered, but for a moment more, as the first is the better one where both do.
async fn first_answers(transport: &dyn Transport, first: &api::Server, second: &api::Server) -> bool {
    prefer_first(|timeout| ping(transport, first, timeout), ping(transport, second, ADDRESS_PROBE_MS)).await
}

pub(in crate::providers) async fn prefer_first<F: std::future::Future<Output = NetResult<()>>>(
    first: impl Fn(u32) -> F, second: impl std::future::Future<Output = NetResult<()>>,
) -> bool {
    use futures_util::future::{select, Either};
    let asked = std::pin::pin!(first(ADDRESS_PROBE_MS));
    match select(asked, std::pin::pin!(second)).await {
        Either::Left((said, _)) => answers(&said),
        Either::Right((said, asked)) if !answers(&said) => answers(&asked.await),
        Either::Right((_, asked)) => match select(asked, std::pin::pin!(first(ADDRESS_GRACE_MS))).await {
            Either::Left((said, _)) | Either::Right((said, _)) => answers(&said),
        },
    }
}

/// Verifies a profile before it is kept, opening nothing: signs in at its address, else `alt_url`. On error 41
/// (no token auth) tries legacy auth and returns true if that worked.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub async fn login_check(transport: std::sync::Arc<dyn Transport>, config: ServerConfig, alt_url: String) -> NetResult<bool> {
    let legacy_possible = !config.legacy_auth && config.api_key.as_deref().unwrap_or("").is_empty();
    match login_attempt(&*transport, &config, &alt_url).await {
        Ok(()) => Ok(false),
        Err(NetError::Api { code: 41, .. }) if legacy_possible => {
            login_attempt(&*transport, &ServerConfig { legacy_auth: true, ..config }, &alt_url).await?;
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

/// The account an API key signs in as (OpenSubsonic `tokenInfo`), asked at the address, else `alt_url`;
/// None without a key, for a guest's, or when the server doesn't say.
pub(crate) async fn key_owner(transport: &dyn Transport, config: &ServerConfig, alt_url: &str) -> Option<String> {
    let key = config.api_key.as_deref().unwrap_or_default();
    if key.is_empty() || nori_remote::is_guest_key(key) {
        return None;
    }
    let server = config.server();
    let ask = |server: api::Server| async move { wire::key_owner(&transport::get(transport, server.url("tokenInfo", &[]), 0).await.ok()?).ok().flatten() };
    match ask(server.clone()).await {
        None if !blank(alt_url) => ask(server.rebased(alt_url)).await,
        owner => owner,
    }
}

async fn login_attempt(transport: &dyn Transport, config: &ServerConfig, alt_url: &str) -> NetResult<()> {
    let server = config.server();
    let password = config.api_key.as_deref().is_none_or(blank).then(|| (config.user.clone(), config.password.clone()));
    let first = sign_in(transport, &server, password.as_ref()).await;
    match first {
        Err(primary) if !blank(alt_url) => match sign_in(transport, &server.rebased(alt_url), password.as_ref()).await {
            Err(NetError::Transport { .. }) if !matches!(primary, NetError::Transport { .. }) => Err(primary),
            alternate => alternate,
        },
        result => result,
    }
}

/// Whether every row of `kind` in the index is one of `listed`.
fn only_holds(c: &rusqlite::Connection, kind: crate::db::ItemKind, listed: &std::collections::HashSet<String>) -> rusqlite::Result<bool> {
    let mut st = c.prepare_cached("SELECT id FROM items WHERE server=sid() AND kind=?1")?;
    let mut rows = st.query([kind])?;
    while let Some(row) = rows.next()? {
        if !listed.contains(row.get_ref(0)?.as_str()?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the network failed a request, which may pass: not a rule or a login that refuses it again.
fn lost_on_its_way(e: &NetError) -> bool {
    use FailureKind::*;
    matches!(e, NetError::Transport { kind: UnknownHost | Connect | NoRoute | Timeout | Interrupted | ProxyUnreachable | ProxyNoRoute | Io, .. })
}

fn stream_params(id: String, max_bit_rate: u32, format: String) -> Vec<(String, String)> {
    let mut p = vec![("id".to_string(), id)];
    if max_bit_rate > 0 {
        p.push(("maxBitRate".into(), max_bit_rate.to_string()));
    }
    if !format.is_empty() {
        p.push(("format".into(), format));
    }
    p
}

/// Song `id`'s stream at saved `profile`'s server at most `kbps` (0: as it is), signed with its account.
pub(crate) fn own_stream_url(profile: &crate::settings::SavedServer, id: String, kbps: u32) -> String {
    crate::server_config(profile).server().url("stream", &stream_params(id, kbps, String::new()))
}

/// Cover `id` at saved `profile`'s server, signed with its account.
pub(crate) fn own_cover_url(profile: &crate::settings::SavedServer, id: &str, size: u32) -> String {
    crate::server_config(profile).server().url("getCoverArt", &[("id".to_string(), id.to_string()), ("size".to_string(), size.to_string())])
}

/// A write queued while the server was unreachable.
pub(crate) struct PendingCall {
    pub row_id: i64,
    pub endpoint: String,
    params: PendingParams,
    /// The parameters as stored, which tell this write from a later one of the same row number.
    packed: Vec<u8>,
    queued_ms: i64,
}

/// Store the operation itself when a request depends on the current session or playlist order.
pub enum PendingParams {
    Form(Vec<(String, String)>),
    Row { playlist: String, edit: nori_model::RowEdit },
    Jellyfin(Write),
}

impl PendingCall {
    fn clear_uncertainty(c: &rusqlite::Connection, row_id: i64) -> Result<()> {
        c.execute("DELETE FROM kv WHERE server=sid() AND key=?1 AND value=?2", params![UNSURE, row_id.to_string()])?;
        Ok(())
    }

    fn deleted_playlist(&self) -> Option<&str> {
        let PendingParams::Form(params) = &self.params else { return None };
        deleted_playlist_id(&self.endpoint, params)
    }

    fn star_kind(&self) -> Option<Starrable> {
        match &self.params {
            PendingParams::Jellyfin(Write::Star { kind, .. }) => Some(*kind),
            PendingParams::Form(params) if matches!(self.endpoint.as_str(), "star" | "unstar") => {
                let [(key, _)] = params.as_slice() else { return None };
                STAR_PARAMS.into_iter().find_map(|(kind, name)| (name == key).then_some(kind))
            }
            _ => None,
        }
    }

    /// Another client may have finished this write and reused its row number while we waited.
    /// Compare the original stored parameters in the transaction applying the reply.
    fn still_pending(&self, c: &rusqlite::Connection) -> Result<bool> {
        Ok(c.prepare_cached("SELECT 1 FROM pending WHERE server=sid() AND rowid=?1 AND endpoint=?2 AND params=?3 AND queued_ms=?4")?
            .exists(params![self.row_id, self.endpoint, self.packed, self.queued_ms])?)
    }
}

/// Identifies the import being deleted across account switches and ID reuse. A marker left by an interrupted
/// process neither hides the import on restart nor asks the server to delete it again.
struct PlaylistDelete<'a> {
    core: &'a Core,
    marker: String,
}

impl PlaylistDelete<'_> {
    fn confirmed(&self, c: &rusqlite::Connection) -> Result<()> {
        if let Some(id) = crate::db::kv_get(c, &self.marker)? {
            crate::imported::forget(c, false, &id)?;
        }
        Ok(())
    }
}

impl Drop for PlaylistDelete<'_> {
    fn drop(&mut self) {
        if let Err(e) = crate::db::kv_delete(&self.core.db.lock(), &self.marker) {
            crate::alog::info(&format!("clearing a playlist deletion: {e}"));
        }
    }
}

/// The exact pair stored by pending_add for this playlist.
pub(crate) fn delete_playlist_params(id: &str) -> Vec<u8> {
    crate::db::pack(&[("id", id)]).expect("a string pair")
}

pub(in crate::providers) fn deleted_playlist_id<'a>(endpoint: &str, params: &'a [(String, String)]) -> Option<&'a str> {
    match params {
        [(key, id)] if endpoint == DELETE_PLAYLIST && key == "id" => Some(id),
        _ => None,
    }
}

impl Core {
    fn server_account(&self) -> Result<Option<String>> {
        Ok(crate::db::kv_get(&self.db.lock(), "server")?)
    }

    fn delete_account_changed(&self, endpoint: &str, account: Option<&str>) -> Result<bool> {
        Ok(endpoint == DELETE_PLAYLIST && self.server_account()?.as_deref() != account)
    }

    /// The profile can change accounts while the server is answering. Row numbers can be reused too.
    fn apply_reply<T>(&self, account: Option<&str>, apply: impl FnOnce(&rusqlite::Connection) -> Result<T>) -> Result<Option<T>> {
        let mut c = self.db.lock();
        let tx = c.transaction()?;
        if crate::db::kv_get(&tx, "server")?.as_deref() != account {
            return Ok(None);
        }
        let result = apply(&tx)?;
        tx.commit()?;
        Ok(Some(result))
    }

    /// Mark each request separately. Another client can finish replaying the same delete and
    /// remove the pending row before this request gets its answer.
    fn playlist_delete_marker(c: &rusqlite::Connection, id: &str) -> Result<Option<String>> {
        Ok(c.query_row(
            "INSERT INTO kv(server, key, value)
             SELECT server, 'import.deleting.' || hex(randomblob(16)), id FROM imported_playlists
             WHERE server=sid() AND mixed=0 AND id=?1 RETURNING key",
            [id], |r| r.get(0),
        ).optional()?)
    }

    fn begin_playlist_delete(&self, id: Option<&str>) -> Result<(Option<String>, Option<PlaylistDelete<'_>>)> {
        let Some(id) = id else { return Ok((None, None)) };
        let mut c = self.db.lock();
        let tx = c.transaction()?;
        let account = crate::db::kv_get(&tx, "server")?;
        let marker = Self::playlist_delete_marker(&tx, id)?;
        tx.commit()?;
        Ok((account, marker.map(|marker| PlaylistDelete { core: self, marker })))
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Sets the server; returns the normalised base url. Clears the library when the profile now points
    /// at another server or user.
    pub fn configure(&self, config: ServerConfig) -> Result<String> {
        let s = config.server();
        self.serves(&format!("{}|{}", s.base, config.user))?;
        let base = s.base.clone();
        // Without tokenInfo, two API keys can have the same empty username.
        // Compare them in memory only. Password changes keep the same user.
        let retired = {
            let mut server = self.server.write();
            let changed = server.login().strip_prefix("apiKey=") != s.login().strip_prefix("apiKey=");
            let retired = changed.then(|| self.take_stars());
            *server = s;
            retired
        };
        drop(retired);
        self.install_kind(settings::ServerKind::Subsonic)?;
        *self.server_said.lock() = ServerInfo::default();
        let key = config.api_key.unwrap_or_default();
        self.set_rules(browse::profile_rules(nori_remote::is_guest_key(&key)));
        let secret = match (key.is_empty(), nori_remote::is_guest_key(&key)) {
            (true, _) => Some(crate::Secret::Password(config.password)),
            (false, false) => Some(crate::Secret::Key),
            (false, true) => None,
        };
        *self.account.write() = secret.map(|secret| crate::Account { user: config.user, secret });
        Ok(base)
    }
}

impl Core {
    /// Signed url of `endpoint` without parameters, for callers appending `&id=..` per row.
    pub(crate) fn url_prefix(&self, endpoint: &str) -> String {
        self.server.read().url(endpoint, &[])
    }

    /// `max_bit_rate` 0 and empty `format` mean the original file. A transcode comes without a length:
    /// with `estimateContentLength`, Navidrome cuts one that comes out larger than its estimate.
    pub(super) fn stream_url(&self, id: String, max_bit_rate: u32, format: String) -> String {
        self.server.read().url("stream", &stream_params(id, max_bit_rate, format))
    }

    /// Points requests at another address of the same server (LAN vs WAN) without touching the index.
    fn use_address(&self, url: String) {
        self.server.write().base = if self.kind() == settings::ServerKind::Jellyfin {
            crate::providers::jellyfin::base(&url)
        } else {
            crate::api::normalize(&url)
        };
    }

    /// Validates any response; used for ping and for calls with no payload.
    pub(crate) fn parse_status(&self, body: Vec<u8>) -> Result<ServerInfo> {
        let said = wire::parse(&body)?.server();
        self.heard_from_server(said.clone());
        Ok(said)
    }

    /// Library sync: indexes a search3 page; how many of each it lists, and the index rows it filled.
    pub(crate) fn ingest_search(&self, body: Vec<u8>) -> Result<(IngestStats, Vec<i64>)> {
        let f = wire::found(&body)?;
        let mut db = self.db.lock();
        // Once any page changes the index, only a completed walk can vouch for it again.
        // Keep the summary so an interrupted walk still waits for an unmetered retry.
        crate::db::kv_delete(&db, SYNCED_AT)?;
        let rows = self.index_page(&mut db, &f.artists, &f.albums, &f.songs)?;
        Ok((IngestStats { artists: f.artists.len() as u32, albums: f.albums.len() as u32, songs: f.songs.len() as u32, ..Default::default() }, rows))
    }

    pub(crate) fn pending_add(&self, endpoint: &str, params: &[(String, String)]) -> Result<i64> {
        self.pending_store(endpoint, None, params)
    }

    pub(crate) fn pending_row(&self, playlist: &str, edit: &nori_model::RowEdit) -> Result<i64> {
        self.pending_store(rows::ROW, Some(playlist), edit)
    }

    pub(in crate::providers) fn pending_jellyfin(&self, write: &Write) -> Result<i64> {
        self.pending_store(jellyfin::CHANGE, None, write)
    }

    /// Each saved play queue is complete and replaces those still waiting.
    fn pending_store(&self, endpoint: &str, playlist: Option<&str>, params: &(impl serde::Serialize + ?Sized)) -> Result<i64> {
        let mut c = self.db.lock();
        let tx = c.transaction()?;
        let row = Self::pending_insert(&tx, endpoint, playlist, params)?;
        if endpoint == SAVE_QUEUE {
            // Only once the new row has its number: a replay may be sending the old one, and takes out the row
            // of that number when it is done.
            tx.execute("DELETE FROM pending WHERE server=sid() AND endpoint=?1 AND rowid<?2", params![endpoint, row])?;
        }
        tx.commit()?;
        Ok(row)
    }

    fn pending_insert(c: &rusqlite::Connection, endpoint: &str, playlist: Option<&str>, params: &(impl serde::Serialize + ?Sized)) -> Result<i64> {
        c.execute("INSERT INTO pending(server, endpoint, params, playlist, queued_ms) VALUES(sid(), ?1, ?2, ?3, ?4)", params![endpoint, crate::db::pack(params)?, playlist, crate::db::now_ms()])?;
        let row_id = c.last_insert_rowid();
        // An older version may have left a retry marker when this row number was last used.
        PendingCall::clear_uncertainty(c, row_id)?;
        Ok(row_id)
    }

    /// The server put off a queued write at `now`: counts a try (one an hour at most, so an outage behind
    /// a proxy that answers every request with 502 costs one) and drops the write once it is spent. Whether
    /// it was dropped.
    fn pending_put_off(c: &rusqlite::Connection, p: &PendingCall, now: i64) -> Result<bool> {
        if !p.still_pending(c)? {
            return Ok(false);
        }
        let row_id = p.row_id;
        c.execute("UPDATE pending SET tries=tries+1, tried_ms=?2 WHERE server=sid() AND rowid=?1 AND ?2-tried_ms>=?3", params![row_id, now, TRY_SPACING_MS])?;
        let dropped = c.execute("DELETE FROM pending WHERE server=sid() AND rowid=?1 AND (tries>=?2 OR ?3-queued_ms>=?4)", params![row_id, MOST_TRIES, now, OLDEST_MS])? > 0;
        if dropped {
            PendingCall::clear_uncertainty(c, p.row_id)?;
        }
        Ok(dropped)
    }

    fn pending_count(&self) -> Result<u32> {
        Ok(self.db.lock().query_row("SELECT count(*) FROM pending WHERE server=sid() AND typeof(params)='blob'", [], |r| r.get(0))?)
    }

    pub(crate) fn pending_any(&self) -> Result<bool> {
        Ok(self.db.lock().query_row("SELECT EXISTS(SELECT 1 FROM pending WHERE server=sid() AND typeof(params)='blob')", [], |r| r.get(0))?)
    }

    #[cfg(test)]
    pub(crate) fn pending_list(&self) -> Result<Vec<PendingCall>> {
        self.pending_for(self.server_account()?.as_deref())
    }

    /// Check the account in the same snapshot as the writes, including on later batches.
    fn pending_for(&self, account: Option<&str>) -> Result<Vec<PendingCall>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached(
            "SELECT rowid, endpoint, params, playlist, queued_ms FROM pending WHERE server=sid() AND typeof(params)='blob'
             AND (SELECT value FROM kv WHERE server=sid() AND key='server') IS ?1 ORDER BY rowid LIMIT 200",
        )?;
        Ok(crate::db::read_rows(&mut st, [account], "queued writes", &mut |r| {
            let endpoint: String = r.get(1)?;
            let params = match endpoint.as_str() {
                rows::ROW => PendingParams::Row { playlist: r.get(3)?, edit: crate::db::unpack(r, 2)? },
                jellyfin::CHANGE => PendingParams::Jellyfin(crate::db::unpack(r, 2)?),
                _ => PendingParams::Form(crate::db::unpack(r, 2)?),
            };
            Ok(PendingCall { row_id: r.get(0)?, endpoint, params, packed: r.get(2)?, queued_ms: r.get(4)? })
        })?)
    }

    fn pending_done(c: &rusqlite::Connection, p: &PendingCall, deleted: Option<&PlaylistDelete<'_>>) -> Result<bool> {
        // A success still confirms deletion if another client already dropped the request as missing.
        if let Some(delete) = deleted {
            delete.confirmed(c)?;
        }
        if !p.still_pending(c)? {
            return Ok(false);
        }
        c.execute("DELETE FROM pending WHERE server=sid() AND rowid=?1", [p.row_id])?;
        // Replay stops at the first uncertain write. While this row is still
        // pending, a marker for any later row must be stale (older databases
        // could reuse an expired row number before the app was upgraded).
        crate::db::kv_delete(c, UNSURE)?;
        Ok(true)
    }
}

impl Core {
    /// The index's starred songs, each with its album.
    fn starred_songs(&self) -> rusqlite::Result<std::collections::HashMap<String, Option<String>>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached("SELECT id, album_id FROM items WHERE server=sid() AND kind=2 AND starred=1")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }
}

impl Client {
    /// Walks the whole library into the offline index, a search3 page at a time, then drops what the
    /// server no longer lists; how many of each it listed. A page with nothing new ends the walk.
    pub(crate) async fn subsonic_sync(&self, songs: Option<u32>, progress: &(dyn Fn(Option<SyncProgress>) + Sync)) -> NetResult<IngestStats> {
        // How many songs it listed, of those the server said it has. The server counts its whole library,
        // with no count for each music folder: reading only some, there's no count to read toward.
        let revision = self.folder_revision.load(Ordering::Acquire);
        let of = songs.filter(|_| self.profile.read().music_folder_ids.is_empty());
        let read = |n: u32| Some(SyncProgress { read: of.map_or(n, |of| n.min(of)), of, unit: SyncUnit::Songs });
        progress(read(0));
        let page = crate::browse::library_sizes().sync_page;
        let n = page.to_string();
        let mut total = IngestStats::default();
        let mut kept = std::collections::HashSet::new();
        let mut offset = 0;
        loop {
            let o = offset.to_string();
            let p = vec![
                ("query".into(), String::new()),
                ("songCount".into(), n.clone()),
                ("songOffset".into(), o.clone()),
                ("albumCount".into(), n.clone()),
                ("albumOffset".into(), o.clone()),
                ("artistCount".into(), n.clone()),
                ("artistOffset".into(), o),
            ];
            let page_body = self.fetch_page("search3", p, offset > 0, &mut PAGE_WAITS.into_iter()).await?;
            // sync_source will restart at page zero. Never prune from two different libraries.
            if revision != self.folder_revision.load(Ordering::Acquire) {
                return Ok(total);
            }
            let (seen, rows) = self.core.ingest_search(page_body)?;
            if seen.songs == 0 && seen.albums == 0 && seen.artists == 0 {
                self.core.prune_index(&kept)?;
                return Ok(total);
            }
            // Nothing new: the server ignores the offset, so what it no longer lists is unknown.
            if rows.iter().all(|row| kept.contains(row)) {
                return Ok(total);
            }
            total = IngestStats { artists: total.artists + seen.artists, albums: total.albums + seen.albums, songs: total.songs + seen.songs, ..Default::default() };
            progress(read(total.songs));
            kept.extend(rows);
            offset += page;
        }
    }

    /// Brings the index up to a library that `holds` other than it did without reading every song: all album
    /// and artist records, then the songs of the albums whose record differs from the index's, that have
    /// fewer songs there than their record says, or that hold a song starred or unstarred. The rest of a song's record that its album's does not show (a title, a
    /// rating) stays as it was.
    ///
    /// True only where the index then has the very albums and artists the server lists, and as many songs as
    /// it counts and as its albums say they have. Else (anything gone, a library that changes meanwhile, more
    /// than half the requests of a walk) false, with nothing written: only [`Client::subsonic_sync`] drops
    /// what is gone. Navidrome alone, whose album pages give the records its search does.
    pub(super) async fn subsonic_sync_changed(&self, holds: &str) -> NetResult<bool> {
        let songs: usize = holds.split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let page = crate::browse::library_sizes().sync_page as usize;
        let size = self.core.index_size()?;
        let lists = size.albums.max(size.artists) as usize / page + 1;
        let most = (songs / WALK_PAGE / 2).saturating_sub(lists);
        // Fewer songs than here: some were removed, which only a walk finds. The server counts all its music folders.
        if most < 2 || songs < size.songs as usize || !self.profile.read().music_folder_ids.is_empty() {
            return Ok(false);
        }
        let mut waits = CHANGED_WAITS.iter().copied();
        let mut listed = [std::collections::HashSet::new(), std::collections::HashSet::new()];
        let mut artists = Vec::new();
        // The albums to read, and those only played since, of which as many are read as there is room for:
        // the others keep their old record, so the next sync finds them.
        let (mut changed, mut played) = (std::collections::BTreeSet::new(), Vec::new());
        for offset in (0..).step_by(page) {
            let (n, o) = (page.to_string(), offset.to_string());
            let p = vec![("query".into(), String::new()), ("songCount".into(), "0".into()), ("songOffset".into(), "0".into()), ("albumCount".into(), n.clone()), ("albumOffset".into(), o.clone()), ("artistCount".into(), n), ("artistOffset".into(), o)];
            let Some(found) = wire::navidrome_found(&self.fetch_page("search3", p, true, &mut waits).await?)? else { return Ok(false) };
            let last = found.artists.len() < page && found.albums.len() < page;
            let db = self.core.db.lock();
            let others: Vec<_> = found.artists.into_iter().filter(|a| !a.is_provider()).collect();
            listed[0].extend(others.iter().map(|a| a.id.clone()));
            let kept = compared(&db, &others)?;
            artists.extend(others.into_iter().zip(kept).filter(|(_, kept)| *kept != Kept::Same).map(|(a, _)| a));
            let albums: Vec<_> = found.albums.into_iter().filter(|a| !a.is_provider()).collect();
            listed[1].extend(albums.iter().map(|a| a.id.clone()));
            let changes = album_changes(&db, &albums)?;
            drop(db);
            for (a, change) in albums.into_iter().zip(changes) {
                match change {
                    AlbumChange::Same => {}
                    AlbumChange::Plays => played.push(a.id),
                    AlbumChange::Refresh => drop(changed.insert(a.id)),
                }
            }
            if changed.len() > most {
                return Ok(false);
            }
            if last {
                break;
            }
        }
        let starred = wire::starred_songs(&self.fetch_page("getStarred2", Vec::new(), true, &mut waits).await?)?;
        let starred: std::collections::HashMap<_, _> = starred.into_iter().filter(|s| !s.is_provider()).map(|s| (s.id, s.album_id)).collect();
        let had = self.core.starred_songs()?;
        let moved = starred.iter().filter(|(id, _)| !had.contains_key(*id)).chain(had.iter().filter(|(id, _)| !starred.contains_key(*id)));
        for (_, album) in moved {
            let Some(album) = album else { return Ok(false) };
            changed.insert(album.clone());
        }
        if changed.len() > most {
            return Ok(false);
        }
        played.retain(|id| !changed.contains(id));
        played.truncate(most - changed.len());
        let (mut albums, mut found) = (Vec::new(), Vec::new());
        for id in changed.into_iter().chain(played) {
            let body = self.fetch_page("getAlbum", vec![("id".into(), id.clone())], true, &mut waits).await?;
            let Some((album, songs)) = wire::album_songs(&body)?.filter(|(a, _)| a.id == id) else { return Ok(false) };
            albums.push(album);
            found.extend(songs);
        }
        // An album says how many songs it has with those deleted from it, so only the server's count tells. A song
        // gone leaves one too many here, and one that came changed its album's record.
        // All at once, so an app closed on the way leaves the index as it was.
        let mut db = self.core.db.lock();
        let new = compared(&db, &found)?.into_iter().filter(|k| *k == Kept::Missing).count();
        if crate::db::count(&db, crate::db::ItemKind::Song)? as usize + new != songs
            || !only_holds(&db, crate::db::ItemKind::Artist, &listed[0])?
            || !only_holds(&db, crate::db::ItemKind::Album, &listed[1])?
        {
            return Ok(false);
        }
        self.core.index_page(&mut db, &artists, &albums, &found)?;
        Ok(true)
    }

    /// [`Client::fetch`] for a page of the library walk, asked for again when it was lost on its way
    /// as `waits` say ([`PAGE_WAITS`]). A server out of reach is waited for only once it `answered` this walk. Any answer,
    /// a refusal too, is final.
    async fn fetch_page(&self, endpoint: &str, params: Vec<(String, String)>, answered: bool, waits: &mut (dyn Iterator<Item = Duration> + Send)) -> NetResult<Vec<u8>> {
        let asked = Instant::now();
        loop {
            let lost = match self.fetch(endpoint, params.clone()).await {
                Err(e) if lost_on_its_way(&e) && (answered || !e.nothing_sent()) => e,
                answer => return answer,
            };
            let wait = waits.next().filter(|_| asked.elapsed() < PAGE_PATIENCE && self.transport.network() != transport::Network::Offline);
            let Some(wait) = wait else { return Err(lost) };
            crate::sources::after(wait).await;
        }
    }

    /// The server's library now: its scan status, and the newest album. gonic dates an album by its
    /// files' creation, so files copied in or moved from another disk make a new newest album where the
    /// count of songs stays the same; a move on the same disk can go unseen until a refresh.
    pub(crate) async fn subsonic_library_state(&self) -> NetResult<(LibraryState, Option<u32>)> {
        let Some((scan, songs)) = wire::scan_summary(&self.fetch("getScanStatus", Vec::new()).await?)? else { return Ok((LibraryState::Scanning, None)) };
        let newest = wire::newest_album(&self.fetch("getAlbumList2", pairs(&[("type", "newest".into()), ("size", "1".into())])).await?)?;
        Ok((LibraryState::At { holds: format!("{songs} {newest}"), scanned: scan }, u32::try_from(songs).ok().filter(|&n| n > 0)))
    }

    /// `params` plus the music folders, for endpoints that take them.
    pub(crate) fn scoped(&self, endpoint: &str, mut params: Vec<(String, String)>) -> Vec<(String, String)> {
        if FOLDERED.contains(&endpoint) {
            params.extend(self.profile.read().music_folder_ids.iter().map(|id| ("musicFolderId".to_string(), id.clone())));
        }
        params
    }

    /// `timeout_ms` as in [`Transport::get`]. What the answer says of the login is kept ([`Client::login_heard`]),
    /// and a server that refuses it is asked only now and then ([`LOGIN_REST`]). Refused only while the account
    /// is locked, the request waits for its end; one limited in time doesn't.
    async fn get(&self, endpoint: &str, params: &[(String, String)], timeout_ms: u32, delete_account: Option<&str>) -> NetResult<Vec<u8>> {
        if !PUBLIC.contains(&endpoint) && self.login_rests() {
            return Ok(LOGIN_REFUSED.to_vec());
        }
        for _ in 0..RELOCKED {
            let sent = Instant::now();
            let answer = self.answered(endpoint, params, timeout_ms, delete_account).await;
            let Ok(body) = &answer else { return answer };
            // The old account's answer says nothing about the new login.
            if self.core.delete_account_changed(endpoint, delete_account)? {
                return answer;
            }
            match self.login_heard(endpoint, body, sent, timeout_ms == 0).await {
                // Refused by a lock that has ended. Another server's endpoint refuses for reasons of its own.
                Some(Login::Taken) if wire::from_navidrome(body) => {}
                Some(Login::Locked) => break,
                _ => return answer,
            }
        }
        Err(TOO_MANY)
    }

    /// An answer that goes against what is known of the login (refused, or accepted again) has the server
    /// asked about the login itself: one endpoint's own refusal signs nobody out. What came of a refusal, `waits`
    /// for a lock to end; None for any other answer.
    async fn login_heard(&self, endpoint: &str, body: &[u8], sent: Instant, waits: bool) -> Option<Login> {
        let refused = refusal(body);
        if (PUBLIC.contains(&endpoint) && !refused) || !self.has_login() {
            return None;
        }
        if refused == self.core.signed_out() {
            if refused {
                lockout::refused(&self.core.server.read());
            } else if wire::from_navidrome(body) {
                self.lock_over(sent);
            }
            return None;
        }
        let said = if waits { self.login_past_lock(sent).await } else { self.login_since(sent).await };
        refused.then_some(said)
    }

    /// Whether this profile signs in to a server: a jam guest has no login of its own.
    fn has_login(&self) -> bool {
        self.core.provider().subsonic_api() && self.core.rules().account
    }

    /// Whether the server refuses the login and was asked too lately to ask again; false lets one request by.
    fn login_rests(&self) -> bool {
        if !self.core.signed_out() {
            return false;
        }
        let mut tried = self.login_tried.lock();
        let rests = tried.is_some_and(|t| t.elapsed() < LOGIN_REST);
        if !rests {
            *tried = Some(Instant::now());
        }
        rests
    }

    /// What is known of the login since `sent`; that the account is locked, for as long as a lock lasts.
    fn login_known(&self, sent: Instant) -> Option<Login> {
        let known = self.login_known.lock();
        let k = known.as_ref().filter(|k| k.login == self.core.server.read().login())?;
        let holds = match k.said {
            Login::Locked => lock_elapsed(k.at) < LOCK,
            Login::Taken | Login::Refused => k.at >= sent,
        };
        holds.then_some(k.said)
    }

    fn login_learned(&self, server: &api::Server, said: Login, sure: bool) {
        let (mut known, at) = (self.login_known.lock(), Instant::now());
        let before = known.take().filter(|k| k.login == server.login());
        let ended = said == Login::Taken && before.as_ref().is_some_and(|k| k.said == Login::Locked);
        let unlocked = if ended { Some(at) } else { before.and_then(|k| k.unlocked) };
        *known = Some(Known { said, at, login: server.login().to_string(), sure, unlocked });
    }

    /// A request `sent` then was let in: a lock found before it has ended.
    fn lock_over(&self, sent: Instant) {
        let locked = self.login_known.lock().as_ref().is_some_and(|k| k.said == Login::Locked && k.at <= sent);
        if locked {
            let server = self.core.server.read().clone();
            self.login_learned(&server, Login::Taken, true);
        }
    }

    /// Whether a lock ended within `lately`: what was refused then was refused for it.
    fn unlocked_within(&self, lately: Duration) -> bool {
        self.login_known.lock().as_ref().is_some_and(|k| k.unlocked.is_some_and(|at| lock_elapsed(at) < lately))
    }

    /// Whether `body` refuses a login that may be right: Navidrome's lock answers alike.
    pub(crate) fn may_be_locked(&self, body: &[u8]) -> bool {
        self.has_login() && refusal(body) && wire::from_navidrome(body)
    }

    /// What the server makes of the login, for a request it refused that was `sent` then. Asked once however
    /// many requests of a page were refused together.
    pub(crate) async fn login_since(&self, sent: Instant) -> Login {
        if let Some(said @ Login::Locked) = self.login_known(sent) {
            return said;
        }
        let _one = self.login_asking.lock().await;
        match self.login_known(sent) {
            Some(said) => said,
            None => self.login_asked().await,
        }
    }

    /// [`Client::login_since`] once the account is no longer locked; [`Login::Locked`] when it stays so longer
    /// than a lock lasts. One request at a time asks for all.
    pub(crate) async fn login_past_lock(&self, sent: Instant) -> Login {
        let started = Instant::now();
        loop {
            let said = self.login_since(sent).await;
            // Once more after a lock's time, for one not asked about before ([`Known::sure`]).
            if said != Login::Locked || lock_elapsed(started) >= LOCK + LOCK_ASKED {
                return said;
            }
            let _one = self.login_asking.lock().await;
            if self.login_known(sent) != Some(Login::Locked) {
                continue;
            }
            // Those that waited for this one waited as long.
            if lock_elapsed(started) >= LOCK + LOCK_ASKED {
                return said;
            }
            crate::sources::after(LOCK_ASKED).await;
            if self.login_known.lock().as_ref().is_some_and(|k| !k.sure) {
                continue;
            }
            let server = self.core.server.read().clone();
            if !ask(&*self.transport, &server, LOGIN_ASKED, 0).await.is_err_and(|e| refuses_login(&e)) {
                crate::alog::info("the account is no longer locked");
                self.login_learned(&server, Login::Taken, true);
            }
        }
    }

    /// Asks the server about the login now; as last known while it can't be reached. Called under
    /// `login_asking`.
    async fn login_asked(&self) -> Login {
        let server = self.core.server.read().clone();
        let out = self.core.signed_out();
        let mut sure = true;
        let said = match answer(&*self.transport, &server, LOGIN_ASKED, 0).await {
            (Ok(()), _) => Login::Taken,
            (Err(e), name) if refuses_login(&e) => {
                let password = self.core.account.read().as_ref().and_then(crate::Account::login).filter(|_| name.eq_ignore_ascii_case("navidrome") && !out && locks(&e));
                let meant = match password {
                    Some(password) => lockout::meant(&*self.transport, &server, &password).await,
                    None => None,
                };
                sure = !matches!(meant, Some(Meant::Busy | Meant::PerhapsKey));
                // Refused still after a lock's time.
                let waited = self.login_known.lock().as_ref().is_some_and(|k| k.said == Login::Locked && !k.sure && k.login == server.login());
                match meant {
                    Some(Meant::PerhapsKey) if waited => Login::Refused,
                    Some(Meant::Right | Meant::Busy | Meant::PerhapsKey) => Login::Locked,
                    Some(Meant::Wrong) | None => Login::Refused,
                }
            }
            (Err(_), _) => {
                let said = if out { Login::Refused } else { Login::Taken };
                self.login_learned(&server, said, true);
                return said;
            }
        };
        self.login_learned(&server, said, sure);
        let refused = said == Login::Refused;
        *self.login_tried.lock() = refused.then(Instant::now);
        match said {
            Login::Refused if out => lockout::refused(&server),
            Login::Refused => lockout::refused_all(&server),
            Login::Locked => crate::alog::info("the server refuses the right login: the account is locked for a moment"),
            Login::Taken => {}
        }
        self.core.set_signed_out(refused);
        said
    }

    /// What the server that serves `url` makes of the login of its profile (this one, or a group's member): why
    /// it would not serve a song. Asked of it now, unless it was lately ([`LOGIN_REST`]). Doesn't wait for a
    /// lock to end; one that just has still explains the refusal. Boxed so the engine, which awaits it, doesn't
    /// compile the check again.
    pub fn login_at<'a>(&'a self, url: &'a str) -> futures_util::future::BoxFuture<'a, Login> {
        Box::pin(async move {
            let Some(c) = self.serving(url).filter(|c| c.has_login()) else { return Login::Taken };
            let said = if c.login_rests() { Login::Refused } else { c.login_since(Instant::now()).await };
            match said {
                Login::Refused => lockout::refused(&c.core.server.read()),
                Login::Taken if c.unlocked_within(JUST_UNLOCKED) => return Login::Locked,
                _ => {}
            }
            said
        })
    }

    /// The server that serves `url` would not serve a cover, for a client whose covers don't come through
    /// [`crate::covers::CoverNet`]. True once it is worth loading again: it was refused only while the account
    /// was locked, which this waits out.
    pub async fn cover_failed(&self, url: &str) -> bool {
        let Some(c) = self.serving(url).filter(|c| c.has_login()) else { return false };
        if c.core.signed_out() {
            lockout::refused(&c.core.server.read());
            return false;
        }
        let now = Instant::now();
        // A page's covers fail together, and are reported one by one.
        let lately = now.checked_sub(COVERS_FAILED).unwrap_or(now);
        match c.login_since(lately).await {
            Login::Locked => c.login_past_lock(now).await == Login::Taken,
            Login::Taken => c.unlocked_within(JUST_UNLOCKED),
            Login::Refused => false,
        }
    }

    /// Whether `url` is at one of this profile's addresses.
    pub(crate) fn serves(&self, url: &str) -> bool {
        let p = self.profile.read();
        let mut addresses = [&p.url, &p.alt_url].into_iter().filter(|a| !blank(a)).map(|a| api::normalize(a));
        addresses.any(|a| url.strip_prefix(&a).is_some_and(|rest| rest.starts_with('/')))
    }

    /// This profile's client, or its group's member's, whose server `url` is at.
    fn serving(&self, url: &str) -> Option<std::sync::Arc<Client>> {
        if self.serves(url) {
            return self.me.upgrade();
        }
        signed_for(self.core.all_sources().into_iter().map(|(_, c)| c), url)
    }

    async fn answered(&self, endpoint: &str, params: &[(String, String)], timeout_ms: u32, delete_account: Option<&str>) -> NetResult<Vec<u8>> {
        if !self.core.provider().subsonic_api() {
            return Err(crate::providers::nowhere(endpoint));
        }
        let url = self.core.server.read().url(endpoint, params);
        let post = url.len() > LONGEST_URL;
        let url = if post { self.core.server.read().url(endpoint, &[]) } else { url };
        // Check the signed request on every attempt, including retries after a login check.
        if self.core.delete_account_changed(endpoint, delete_account)? {
            return Err(NetError::Transport { kind: FailureKind::Interrupted, detail: None });
        }
        if !post {
            return transport::get(&*self.transport, url, timeout_ms).await;
        }
        transport::post_form(&*self.transport, url, api::form(params), timeout_ms).await
    }

    pub(crate) async fn supports_playback_reports(&self) -> NetResult<bool> {
        // Ordinary library reads and ping already identify recent Navidrome servers.
        // A proxy can still refuse the endpoint, handled on the first report.
        {
            let info = self.core.server_said.lock();
            if !info.server_type.is_empty() && !info.open_subsonic {
                return Ok(false);
            }
            if info.server_type.eq_ignore_ascii_case("navidrome")
                && super::sharing::version(&info.server_version).is_some_and(|v| v >= (0, 64, 2)) {
                return Ok(true);
            }
        }
        let body = self.fetch("getOpenSubsonicExtensions", vec![]).await?;
        Ok(wire::playback_reports(&body)?)
    }

    pub(crate) async fn report_playback(&self, id: &str, state: &str, ms: i64, pace: f32) -> NetResult<()> {
        // Only the queue decides when to submit a listen, including after offline playback.
        let mut params = pairs(&[
            ("mediaType", "song".into()), ("mediaId", id.into()), ("state", state.into()),
            ("positionMs", ms.max(0).to_string()), ("ignoreScrobble", "true".into()),
        ]);
        if pace != 1.0 {
            params.push(("playbackRate".into(), pace.to_string()));
        }
        wire::parse(&self.fetch("reportPlayback", params).await?)?;
        Ok(())
    }

    /// One request, retried once through the other address on an I/O failure (not a metered refusal:
    /// the other address is the same server under the same rule).
    pub(crate) async fn fetch(&self, endpoint: &str, params: Vec<(String, String)>) -> NetResult<Vec<u8>> {
        self.send(endpoint, &self.scoped(endpoint, params), true, 0).await
    }

    /// [`Client::fetch`] limited to `timeout_ms` ([`Transport::get`]); one not `repeatable` is retried
    /// only when nothing of it was sent.
    pub(super) async fn send(&self, endpoint: &str, params: &[(String, String)], repeatable: bool, timeout_ms: u32) -> NetResult<Vec<u8>> {
        // Jam cleanup deletes its temporary playlist directly, outside subsonic_write.
        let account = if endpoint == DELETE_PLAYLIST { self.core.server_account()? } else { None };
        self.send_for(endpoint, params, repeatable, timeout_ms, account.as_deref()).await
    }

    async fn send_for(&self, endpoint: &str, params: &[(String, String)], repeatable: bool, timeout_ms: u32, delete_account: Option<&str>) -> NetResult<Vec<u8>> {
        // Navidrome defaults to submission=true. Keep the explicit flag in
        // queued writes and on other servers, including provider proxies.
        let by_default = endpoint == "scrobble" && self.core.server_said.lock().server_type.eq_ignore_ascii_case("navidrome")
            && !params.iter().any(|(k, v)| k == "id" && v.starts_with("ext-"));
        let shorter: Vec<_>;
        let params = if by_default {
            shorter = params.iter().filter(|(k, v)| k != "submission" || v != "true").cloned().collect();
            shorter.as_slice()
        } else {
            params
        };
        self.address_chosen().await;
        match self.get(endpoint, params, timeout_ms, delete_account).await {
            Err(e) if e.outcome() != Outcome::Refused && (repeatable || e.nothing_sent()) && !matches!(e, NetError::Transport { kind: FailureKind::Metered, .. }) => {
                // Never retry the old account's delete through the new account's address.
                if self.core.delete_account_changed(endpoint, delete_account)? || !self.choose_address().await {
                    return Err(e);
                }
                self.get(endpoint, params, timeout_ms, delete_account).await
            }
            r => r,
        }
    }

    /// Sends one change to a Subsonic server, or queues it (reported as success) while the server is
    /// unreachable. Behind queued changes it is queued too, so the server gets them in order. A change
    /// that must not reach the server twice is queued only when the failure shows nothing was sent.
    pub(super) async fn subsonic_write(&self, w: Write) -> NetResult<()> {
        let repeatable = w.repeatable();
        let Some((endpoint, params)) = request(w) else { return Err(crate::providers::nowhere("place for a saved playlist")) };
        if self.core.pending_any()? {
            return self.queue_behind(|| self.core.pending_add(endpoint, &params)).await;
        }
        let deleted = deleted_playlist_id(endpoint, &params);
        let (account, deletion) = self.core.begin_playlist_delete(deleted)?;
        let account = account.as_deref();
        let sent = self.send_for(endpoint, &params, repeatable, 0, account).await;
        if let Err(e) = self.write_status(endpoint, &params, sent) {
            if !e.nothing_sent() && !(repeatable && self.outcome_of(&e).await != Outcome::Refused) {
                return Err(e);
            }
            if deleted.is_some() {
                self.core.apply_reply(account, |c| Core::pending_insert(c, endpoint, None, &params))?;
            } else {
                self.core.pending_add(endpoint, &params)?;
            }
        } else if let Some(delete) = deletion.as_ref() {
            self.core.apply_reply(account, |c| delete.confirmed(c))?;
        }
        Ok(())
    }

    pub(super) async fn send_write(&self, endpoint: &str, params: &[(String, String)], repeatable: bool) -> NetResult<()> {
        self.write_status(endpoint, params, self.send(endpoint, params, repeatable, 0).await)
    }

    /// What `e`, a write's failure, says of it ([`NetError::outcome`]). A refusal that does not speak Subsonic
    /// counts only from a server that is there: a proxy whose server is down answers 404 to everything.
    pub(super) async fn outcome_of(&self, e: &NetError) -> Outcome {
        if !self.core.provider().subsonic_api() {
            return e.outcome();
        }
        match (e.outcome(), e) {
            // Too long whoever says so.
            (Outcome::Refused, NetError::Http { status: 413 | 414 }) => Outcome::Refused,
            (Outcome::Refused, NetError::Http { .. } | NetError::Transport { .. }) => {
                match self.get("ping", &[], 0, None).await.and_then(|body| Ok(self.core.parse_status(body)?)) {
                    Ok(_) | Err(NetError::Api { .. }) => Outcome::Refused,
                    Err(_) => Outcome::Offline,
                }
            }
            (outcome, _) => outcome,
        }
    }

    /// Queues a change behind those waiting and sends them all; how the server refused this one, if it did.
    pub(crate) async fn queue_behind(&self, enqueue: impl FnOnce() -> Result<i64>) -> NetResult<()> {
        let row = {
            let _replaying = self.replaying.lock();
            enqueue()?
        };
        self.replay(Some(row)).await?.map_or(Ok(()), Err)
    }

    /// Sends queued change `p`. One the server would make twice is first looked for there when an earlier
    /// try got no answer.
    async fn send_queued(&self, p: &mut PendingCall, account: Option<&str>) -> NetResult<()> {
        let provider = self.core.provider();
        let own = provider.subsonic_api();
        let params = match &mut p.params {
            PendingParams::Form(params) if own => &*params,
            params => {
                let sent = match params {
                    PendingParams::Row { playlist, edit } if own => self.row_sent(playlist, edit).await,
                    params => provider.send_pending(self, &p.endpoint, params).await,
                };
                if let (Err(_), PendingParams::Row { edit, .. }) = (&sent, &p.params) {
                    let packed = crate::db::pack(edit)?;
                    if packed != p.packed {
                        self.core.apply_reply(account, |c| {
                            if p.still_pending(c)? {
                                c.execute("UPDATE pending SET params=?1 WHERE server=sid() AND rowid=?2", params![packed, p.row_id])?;
                                p.packed = packed;
                            }
                            Ok(())
                        })?;
                    }
                }
                return sent;
            }
        };
        let twice = rows::made_twice(&p.endpoint, params);
        if twice && self.core.kv_get(UNSURE) == Some(p.row_id.to_string()) && self.already_taken(&p.endpoint, params).await? {
            return Ok(());
        }
        let mut reply = self.get(&p.endpoint, params, 0, account).await;
        // A reconnect can leave the same interface addresses. Like a live favorite, retry
        // once if the other address wins. Other queued edits may not be safe to repeat.
        if matches!(p.endpoint.as_str(), "star" | "unstar")
            && matches!(&reply, Err(NetError::Transport { kind, .. }) if !matches!(kind, FailureKind::Metered | FailureKind::Other))
            && !blank(&self.profile.read().alt_url)
            && self.core.server_account()?.as_deref() == account
            && self.choose_address().await
            && self.core.server_account()?.as_deref() == account
        {
            reply = self.get(&p.endpoint, params, 0, account).await;
        }
        let sent = self.write_status(&p.endpoint, params, reply);
        if matches!(&sent, Err(e) if twice && !e.nothing_sent() && e.outcome() != Outcome::Refused) {
            if let Err(e) = self.core.apply_reply(account, |c| {
                if p.still_pending(c)? {
                    crate::db::kv_put(c, UNSURE, &p.row_id.to_string())?;
                }
                Ok(())
            }) {
                crate::alog::info(&format!("{UNSURE} could not be kept: {e}"));
            }
        }
        sent
    }

    /// A refusal to change an existing playlist is final for that write.
    fn write_status(&self, endpoint: &str, params: &[(String, String)], response: NetResult<Vec<u8>>) -> NetResult<()> {
        let result = response.and_then(|body| self.core.parse_status(body).map(drop).map_err(NetError::from));
        match result {
            Err(NetError::Api { code: 50, .. } | NetError::Http { status: 403 })
                if matches!(endpoint, "updatePlaylist" | DELETE_PLAYLIST)
                    || (endpoint == "createPlaylist" && params.iter().any(|(key, _)| key == "playlistId")) => Err(NetError::PlaylistReadOnly),
            result => result,
        }
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Pings the first address briefly and uses the second if it does not answer. Called on foreground,
    /// after failures, and on the second address once the device's networks changed. Returns whether the
    /// address changed.
    ///
    /// A group has no address of its own: each member's is chosen.
    pub async fn choose_address(&self) -> bool {
        if self.core.is_group() {
            return self.members_addressed().await;
        }
        let (url, alt) = {
            let p = self.profile.read();
            (p.url.clone(), p.alt_url.clone())
        };
        if blank(&alt) {
            return false;
        }
        let nets = (self.nets.lock())();
        let first_answers = if self.core.kind() == settings::ServerKind::Jellyfin {
            crate::providers::jellyfin::first_answers(&*self.transport, &url, &alt).await
        } else {
            let (first, second) = (self.core.server.read().rebased(&url), self.core.server.read().rebased(&alt));
            first_answers(&*self.transport, &first, &second).await
        };
        *self.chosen_on.lock() = Some(nets);
        self.core.use_address(if first_answers { url } else { alt });
        let changed = self.second.swap(!first_answers, Ordering::Relaxed) == first_answers;
        if changed {
            self.transport.address_changed();
        }
        changed
    }

    /// The changes made here the server has not taken; a group's, its members'.
    pub fn unsent(&self) -> NetResult<Unsent> {
        if self.core.is_group() {
            return self.members_unsent();
        }
        Ok(Unsent { waiting: self.core.pending_count()?, dropped: self.dropped.load(Ordering::Relaxed) })
    }

    /// Replays the profile's queued server writes and direct scrobbles. A group's direct
    /// accounts share one queue on the group, while each member owns its server writes.
    pub async fn flush_pending(&self) -> NetResult<()> {
        // A self-hosted server may still be unreachable when direct accounts are back online.
        let (writes, scrobbles) = futures_util::future::join(self.flush_writes(), self.retry_scrobbles()).await;
        scrobbles?;
        writes
    }
}

impl Client {
    /// Chooses the address before the first request, and again once the device's networks changed: a home
    /// address asked from elsewhere answers nothing until its connecting times out, 10 s later. Requests
    /// made meanwhile wait for the one choice.
    pub(in crate::providers) async fn address_chosen(&self) {
        if blank(&self.profile.read().alt_url) || self.chosen_on.lock().as_ref() == Some(&(self.nets.lock())()) {
            return;
        }
        let _one = self.choosing.lock().await;
        if self.chosen_on.lock().as_ref() != Some(&(self.nets.lock())()) {
            self.choose_address().await;
        }
    }

    /// Boxed: a member's choice is the same function as the group's.
    fn members_addressed(&self) -> futures_util::future::BoxFuture<'_, bool> {
        let members = self.core.all_sources();
        Box::pin(async move { futures_util::future::join_all(members.iter().map(|(_, c)| c.choose_address())).await.contains(&true) })
    }

    pub(crate) async fn flush_writes(&self) -> NetResult<()> {
        if self.core.is_group() {
            return self.members_flushed().await;
        }
        self.replay(None).await.map(drop)
    }

    /// Replay in order, dropping refused writes and stopping at the first temporary failure.
    /// A concurrent replay returns immediately. The running one picks up any new writes.
    /// Returns how the server refused the caller's write, when this replay sent it.
    /// That write is the caller's to report, not counted as dropped.
    async fn replay(&self, mut asked: Option<i64>) -> NetResult<Option<NetError>> {
        use crate::client::Replay;
        {
            let mut state = self.replaying.lock();
            if !matches!(*state, Replay::Idle) {
                // A flush may be the only notice that the network came back during a request.
                // Merely queuing another edit should not retry a failing server.
                if asked.is_none() {
                    *state = Replay::FlushRequested;
                }
                return Ok(None);
            }
            *state = Replay::Running;
        }
        /// Release on cancellation or error unless the replay already ended under the lock.
        struct Done<'a>(&'a parking_lot::Mutex<Replay>, bool);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                if self.1 {
                    *self.0.lock() = Replay::Idle;
                }
            }
        }
        let mut done = Done(&self.replaying, true);
        let account = self.core.server_account()?;
        let mut refused = None;
        let mut failed = false;
        loop {
            let queued = {
                let mut state = self.replaying.lock();
                // Consume overlapping flushes together or release ownership atomically.
                if failed && !matches!(*state, Replay::FlushRequested) {
                    (*state, done.1) = (Replay::Idle, false);
                    return Ok(refused);
                }
                let queued = self.core.pending_for(account.as_deref())?;
                if queued.is_empty() {
                    (*state, done.1) = (Replay::Idle, false);
                    return Ok(refused);
                }
                *state = Replay::Running;
                failed = false;
                queued
            };
            // Subsonic replay uses get directly. Choose only for members with work, before
            // checking the account again, since a probe can outlast a profile change.
            if self.core.provider().subsonic_api() {
                self.address_chosen().await;
            }
            for mut p in queued {
                if self.core.server_account()? != account {
                    return Ok(refused);
                }
                let deletion = if let Some(id) = p.deleted_playlist() {
                    // A second client may have finished this delete while we were
                    // sending an earlier row. Never start a new delete for an old batch.
                    let Some((pending, marker)) = self.core.apply_reply(account.as_deref(), |c| {
                        if !p.still_pending(c)? {
                            return Ok((false, None));
                        }
                        Ok((true, Core::playlist_delete_marker(c, id)?))
                    })? else {
                        return Ok(refused);
                    };
                    if !pending {
                        continue;
                    }
                    marker.map(|marker| PlaylistDelete { core: &self.core, marker })
                } else {
                    None
                };
                let sent = self.send_queued(&mut p, account.as_deref()).await;
                let refusal = match sent {
                    Ok(()) => None,
                    Err(e) => match self.outcome_of(&e).await {
                        Outcome::Offline => {
                            failed = true;
                            break;
                        }
                        Outcome::Later => {
                            let Some(dropped) = self.core.apply_reply(account.as_deref(), |c| Core::pending_put_off(c, &p, crate::db::now_ms()))? else {
                                return Ok(refused);
                            };
                            crate::alog::info(&format!("pending: {} put off ({e}){}", p.endpoint, if dropped { ", dropped" } else { "" }));
                            if dropped {
                                self.dropped.fetch_add(1, Ordering::Relaxed);
                            }
                            failed = true;
                            break;
                        }
                        Outcome::Refused => Some(e),
                    },
                };
                let caller = asked.take_if(|row| *row == p.row_id).is_some();
                let deleted = deletion.as_ref().filter(|_| refusal.is_none());
                let applied = self.core.apply_reply(account.as_deref(), |c| Core::pending_done(c, &p, deleted))?;
                // A profile switch invalidates the database change, but the caller still needs its error.
                if let Some(e) = refusal {
                    if caller {
                        refused = Some(e);
                    } else if applied == Some(true) {
                        crate::alog::info(&format!("pending: {} refused ({e}), dropped", p.endpoint));
                        self.dropped.fetch_add(1, Ordering::Relaxed);
                    }
                } else if !caller && applied == Some(true) {
                    // A refresh while the write waited could have cached the old favorites again.
                    // The caller's own write goes through Client::write_change on return.
                    if let Some(kind) = p.star_kind() {
                        self.star_moved(kind, None)?;
                    }
                }
                if applied.is_none() {
                    return Ok(refused);
                }
                // A flush during a successful send applies to the next row, if any.
                if matches!(*self.replaying.lock(), Replay::FlushRequested) {
                    break;
                }
            }
        }
    }

}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::client::tests::{block, client, two_addresses, Fake, OK};
    use crate::client::NetProfile;

    #[test]
    fn music_folder_where_foldered() {
        let (c, _) = client(NetProfile { url: "h".into(), music_folder_ids: vec!["3".into(), "5".into()], ..Default::default() });
        let folder = |id: &str| ("musicFolderId".to_string(), id.to_string());
        assert_eq!(c.scoped("search3", vec![]), vec![folder("3"), folder("5")]);
        assert!(c.scoped("getAlbum", vec![]).is_empty());
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        assert!(c.scoped("search3", vec![]).is_empty());
    }

    #[test]
    fn retries() {
        {
            let (c, fake) = client(two_addresses());
            fake.fail(FailureKind::Connect); // the request
            fake.fail(FailureKind::Timeout); // the ping to the first address
            fake.answer(OK); // the request again, through the second
            assert!(block(c.fetch("getGenres", vec![])).is_ok());
            let asked = fake.asked();
            assert!(asked[0].starts_with("http://lan:4533/rest/getGenres"));
            assert!(asked[1].starts_with("http://lan:4533/rest/ping"));
            assert_eq!(fake.asked.lock()[1].1, 2_500);
            assert!(asked[2].starts_with("https://wan.example/rest/getGenres"));
            assert!(c.on_second_address());
            assert_eq!(*fake.switched.lock(), 1);

            fake.answer(OK);
            assert!(block(c.choose_address()));
            assert!(!c.on_second_address());
            assert_eq!(*fake.switched.lock(), 2);
            fake.answer(OK);
            assert!(!block(c.choose_address()));
        }

        // Metered and other failures are not retried.
        {
            let (c, fake) = client(two_addresses());
            fake.fail(FailureKind::Metered);
            assert!(matches!(block(c.fetch("ping", vec![])), Err(NetError::Transport { kind: FailureKind::Metered, .. })));
            fake.fail(FailureKind::Other);
            assert!(block(c.fetch("ping", vec![])).is_err());
            assert_eq!(fake.asked().len(), 2);

            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            fake.fail(FailureKind::Connect);
            assert!(block(c.fetch("ping", vec![])).is_err());
            assert_eq!(fake.asked().len(), 1);
        }
    }

    #[test]
    fn http_error_status_vs_error_body() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answers.lock().push_back(Ok((502, vec![])));
        assert!(matches!(block(c.fetch("ping", vec![])), Err(NetError::Http { status: 502 })));
        fake.answers.lock().push_back(Ok((401, br#"{"subsonic-response":{"status":"failed","error":{"code":40,"message":"no"}}}"#.to_vec())));
        let body = block(c.fetch("ping", vec![])).unwrap();
        assert!(matches!(c.core.parse_status(body), Err(crate::CoreError::Api { code: 40, .. })));
        // A proxy's HTML error page reports its status, not a parse error.
        fake.answers.lock().push_back(Ok((522, b"<html><body>error code: 522</body></html>".to_vec())));
        assert!(matches!(block(c.fetch("ping", vec![])), Err(NetError::Http { status: 522 })));
    }

    const REFUSED: &str = r#"{"subsonic-response":{"status":"failed","error":{"code":40,"message":"Wrong username or password"}}}"#;
    const TAKEN: &str = r#"{"subsonic-response":{"status":"ok","musicFolders":{"musicFolder":[]}}}"#;

    fn saved(id: &str, url: &str) -> crate::settings::SavedServer {
        crate::settings::SavedServer { id: id.into(), url: url.into(), user: "ann".into(), password: "old".into(), ..Default::default() }
    }

    /// A login the server stops taking, and takes again, shows in the rules, which is all a client watches. One
    /// endpoint's refusal, or a ping answered whatever the login, says nothing of it.
    #[test]
    fn a_refused_login_signs_the_profile_out_until_the_server_takes_it() {
        #[derive(Default)]
        struct Told(parking_lot::Mutex<Vec<Vec<String>>>);
        impl crate::browse::RulesShown for Told {
            fn rules(&self, rules: crate::browse::ProfileRules) {
                self.0.lock().push(rules.signed_out);
            }
        }
        let (c, fake) = client(NetProfile { url: "http://h".into(), ..Default::default() });
        c.core.configure_profile(saved(&c.core.id, "http://h")).unwrap();
        let told = Arc::new(Told::default());
        c.core.watch_rules(Some(told.clone()));
        fake.route("getMusicFolders", TAKEN);
        fake.answer(REFUSED);
        block(c.fetch("getShares", vec![])).unwrap();
        assert!(c.core.rules().signed_out.is_empty(), "the server takes the login, this endpoint is closed to it");

        fake.unroute("getMusicFolders");
        fake.route("getMusicFolders", REFUSED);
        fake.route("getAlbumList2", REFUSED);
        block(c.fetch("getAlbumList2", vec![])).unwrap();
        assert_eq!(c.core.rules().signed_out, std::slice::from_ref(&c.core.id));
        let asked = fake.asked().len();
        let cover = |url: &str| block(crate::transport::Transport::get(&*c.covers, url.into(), 0));
        c.covers.set_transport(fake.clone());
        for _ in 0..3 {
            assert!(block(c.fetch("getAlbumList2", vec![])).is_ok_and(|b| wire::parse(&b).is_err_and(|e| refuses_login(&e.into()))));
            assert_eq!(cover("http://h/rest/getCoverArt?id=a").unwrap().body, LOGIN_REFUSED);
            assert_eq!(block(c.login_at("http://h/rest/stream?id=a")), Login::Refused);
        }
        assert_eq!(fake.asked().len(), asked, "a server that refuses the login is left alone");
        let _ = cover("http://h2/rest/getCoverArt?id=a");
        assert_eq!(fake.asked().len(), asked + 1, "another server's covers are not");
        let rested = || *c.login_tried.lock() = None;
        rested();
        block(c.fetch("getAlbumList2", vec![])).unwrap();
        block(c.fetch("getAlbumList2", vec![])).unwrap();
        assert_eq!(fake.asked().len(), asked + 2, "then one request tries it, and the login is not asked about again");
        fake.route("ping", r#"{"subsonic-response":{"status":"ok"}}"#);
        block(c.fetch("ping", vec![])).unwrap();
        assert!(c.core.signed_out(), "a ping is answered whatever the login");
        rested();
        fake.fail(FailureKind::Connect);
        assert!(block(c.fetch("getGenres", vec![])).is_err());
        assert!(c.core.signed_out(), "a server out of reach says nothing of it");

        fake.unroute("getMusicFolders");
        fake.route("getMusicFolders", TAKEN);
        rested();
        fake.answer(r#"{"subsonic-response":{"status":"ok","genres":{}}}"#);
        block(c.fetch("getGenres", vec![])).unwrap();
        assert!(c.core.rules().signed_out.is_empty());
        assert_eq!(*told.0.lock(), [vec![c.core.id.clone()], vec![]], "told once each way");
    }

    /// Navidrome refuses the new password too while the old one's requests have the account locked: signing in
    /// waits that out. The password it refused already, and one nobody's requests locked out, are answered at once.
    #[test]
    fn signing_in_waits_out_the_accounts_lock() {
        let (c, fake) = client(NetProfile { url: "http://locked".into(), ..Default::default() });
        let login = |user: &str, password: &str| ServerConfig { url: "http://locked/".into(), user: user.into(), password: password.into(), ..Default::default() };
        let sign_in = |config| {
            let asked = fake.asked().len();
            let answer = block(login_check(fake.clone(), config, String::new()));
            (answer.map_err(|e| refuses_login(&e)), fake.asked().len() - asked)
        };
        c.core.configure_profile(saved(&c.core.id, "http://locked")).unwrap();
        fake.route("/rest/", REFUSED);
        assert_eq!(sign_in(login("ann", "typo")), (Err(true), 1), "nothing locked it");
        block(c.fetch("getAlbumList2", vec![])).unwrap();
        assert!(c.core.signed_out());
        assert_eq!(sign_in(login("ann", "old")), (Err(true), 1), "refused already");
        assert_eq!(sign_in(login("bob", "new")), (Err(true), 1), "another account");
        assert_eq!(sign_in(login("Ann", "wrong")), (Err(true), 2), "asked again once the lock ended");
        assert_eq!(sign_in(login("ann", "new")), (Err(true), 1), "and it ended");

        for _ in 0..5 {
            assert!(!block(c.cover_failed("http://locked/rest/getCoverArt?id=a")));
        }
        fake.unroute("/rest/");
        for answer in [REFUSED, TAKEN, TAKEN] {
            fake.answer(answer);
        }
        assert_eq!(sign_in(login("ann", "newer")), (Ok(false), 3), "covers lock it too, and the new password is taken");
    }

    /// Navidrome with one account, whose password is `new`, and its lock (`auth_limiter.go`).
    struct Navidrome {
        wrong: parking_lot::Mutex<(u32, Option<Instant>)>,
        /// The other device keeps the account locked until the test lets it go.
        held: bool,
        /// How often it locks the account anew just as a page is asked for.
        relocks: parking_lot::Mutex<u32>,
        /// Its own API is asked too often too.
        busy: bool,
        /// What was asked of it, by endpoint, and whether it was refused.
        asked: parking_lot::Mutex<Vec<(String, bool)>>,
    }

    impl Navidrome {
        const LOCKED: Duration = Duration::from_millis(100);

        fn locked() -> Arc<Navidrome> {
            Arc::new(Self { held: true, ..Self::timed() })
        }

        fn timed() -> Navidrome {
            Navidrome { wrong: parking_lot::Mutex::new((5, None)), held: false, relocks: Default::default(), busy: false, asked: Default::default() }
        }

        fn login(password: &str) -> ServerConfig {
            ServerConfig { url: "http://nav".into(), user: "ann".into(), password: password.into(), ..Default::default() }
        }

        fn client(self: &Arc<Self>, password: &str) -> Arc<Client> {
            self.signed_in(password, false)
        }

        fn signed_in(self: &Arc<Self>, password: &str, legacy_auth: bool) -> Arc<Client> {
            let core = crate::Core::new(String::new(), "s".into(), Default::default()).unwrap();
            core.configure_profile(crate::settings::SavedServer { password: password.into(), legacy_auth, ..saved("s", "http://nav") }).unwrap();
            let c = Client::new(core, self.clone(), Default::default());
            c.covers.set_transport(self.clone());
            c.set_profile(NetProfile { url: "http://nav".into(), ..Default::default() });
            c
        }

        fn unlock(&self) {
            *self.wrong.lock() = (0, None);
        }

        fn times(&self, endpoint: &str) -> usize {
            self.asked.lock().iter().filter(|(e, _)| e == endpoint).count()
        }

        fn takes(&self, url: &str) -> bool {
            let mut wrong = self.wrong.lock();
            // Start the server's window at the first request, after client setup.
            if !self.held && wrong.1.get_or_insert_with(Instant::now).elapsed() >= Self::LOCKED {
                *wrong = (0, Some(Instant::now()));
            }
            if wrong.0 < 5 && !url.contains(LOGIN_ASKED) {
                let mut relocks = self.relocks.lock();
                if *relocks > 0 {
                    *relocks -= 1;
                    *wrong = (5, Some(Instant::now()));
                }
            }
            if wrong.0 >= 5 {
                return false;
            }
            let legacy = ServerConfig { legacy_auth: true, ..Self::login("new") };
            let right = url.contains(Self::login("new").server().login()) || url.contains(legacy.server().login());
            wrong.0 += u32::from(!right);
            right
        }
    }

    #[async_trait::async_trait]
    impl Transport for Navidrome {
        async fn get(&self, url: String, _: u32) -> std::result::Result<transport::TransportResponse, transport::TransportError> {
            let takes = self.takes(&url);
            self.asked.lock().push((url.split("/rest/").nth(1).unwrap().split('?').next().unwrap().into(), !takes));
            let body = match takes {
                true => r#"{"subsonic-response":{"status":"ok","type":"navidrome"}}"#,
                false => r#"{"subsonic-response":{"status":"failed","type":"navidrome","error":{"code":40,"message":"Wrong username or password"}}}"#,
            };
            Ok(transport::TransportResponse { status: 200, body: body.into(), headers: Vec::new() })
        }

        async fn send(&self, request: transport::Exchange) -> std::result::Result<transport::TransportResponse, transport::TransportError> {
            assert_eq!(request.url, "http://nav/auth/login");
            self.asked.lock().push(("login".into(), false));
            let (status, body) = match request.json.unwrap().contains(r#""password":"new""#) {
                _ if self.busy => (429, "Too Many Requests"),
                true => (200, r#"{"token":"t"}"#),
                false => (401, r#"{"error":"Invalid username or password"}"#),
            };
            Ok(transport::TransportResponse { status, body: body.into(), headers: Vec::new() })
        }

        fn address_changed(&self) {}

        fn network(&self) -> transport::Network {
            transport::Network::Unmetered
        }
    }

    /// Another device's wrong logins lock the account here too. The right login is not taken for a wrong one: what
    /// was asked for comes once the lock ends, and nobody is asked to sign in.
    #[test]
    fn an_account_locked_by_another_device_is_waited_for() {
        let nav = Navidrome::locked();
        let c = nav.client("new");
        let cover = "http://nav/rest/getCoverArt?".to_string() + Navidrome::login("new").server().login() + "&id=a";
        let song = cover.replace("getCoverArt", "stream");
        assert_eq!(block(c.login_at(&song)), Login::Locked, "a song is told at once");
        let locked = c.login_known.lock().as_ref().unwrap().at;
        LOCK_NOW.set(Some(locked + LOCK - Duration::from_millis(1)));
        let endpoints = ["getAlbumList2", "ping", "getOpenSubsonicExtensions", "getStarred2"];
        let page = futures_util::future::join_all(endpoints.map(|e| c.fetch(e, vec![])));
        let loaded = crate::transport::Transport::get(&*c.covers, cover.clone(), 0);
        let mut requests = std::pin::pin!(futures_util::future::join3(page, loaded, c.cover_failed(&cover)));
        // All requests see the refusal before any can recheck the login.
        let asking = block(c.login_asking.lock());
        assert_eq!(futures_util::FutureExt::now_or_never(c.login_at(&song)), Some(Login::Locked), "the cached lock answers without waiting");
        assert!(futures_util::FutureExt::now_or_never(requests.as_mut()).is_none());
        nav.unlock();
        drop(asking);
        let (pages, loaded, again) = block(requests);
        for endpoint in endpoints.into_iter().chain(["getCoverArt"]) {
            let refused: Vec<_> = nav.asked.lock().iter().filter(|(name, _)| name == endpoint).map(|(_, refused)| *refused).collect();
            assert_eq!(refused, [true, false], "{endpoint} was refused, then served");
        }
        assert!(pages.into_iter().all(|p| wire::parse(&p.unwrap()).is_ok()));
        assert!(wire::parse(&loaded.unwrap().body).is_ok());
        assert!(again, "a cover the browser asked for is worth loading again");
        assert!(!c.core.signed_out());
        assert_eq!(nav.times("login"), 1, "asked once for all of them");
        assert_eq!(nav.times("getMusicFolders"), 2, "one check found the lock and one saw it end for all requests");
        // A song refused just before the lock ended is asked for again.
        let unlocked = c.login_known.lock().as_ref().unwrap().unlocked.expect("the client saw the lock end");
        LOCK_NOW.set(Some(unlocked + JUST_UNLOCKED - Duration::from_millis(1)));
        assert_eq!(block(c.login_at(&song)), Login::Locked);
        LOCK_NOW.set(Some(unlocked + JUST_UNLOCKED));
        assert_eq!(block(c.login_at(&song)), Login::Taken);
        LOCK_NOW.set(None);
    }

    /// A like the server did not take while the account was locked is kept: it was no refusal of the like.
    #[test]
    fn a_like_waits_out_a_locked_account() {
        let nav = Navidrome::locked();
        let c = nav.client("new");
        let refused = NetError::Http { status: 404 };
        assert_eq!(block(c.outcome_of(&refused)), Outcome::Offline);
        nav.unlock();
        assert_eq!(block(c.outcome_of(&refused)), Outcome::Refused);
    }

    /// The other device goes on: a request refused again after a lock waits for the next one's end too.
    #[test]
    fn an_account_locked_again_is_waited_for_again() {
        let nav = Arc::new(Navidrome { relocks: parking_lot::Mutex::new(2), ..Navidrome::timed() });
        let c = nav.client("new");
        assert!(wire::parse(&block(c.fetch("getAlbumList2", vec![])).unwrap()).is_ok());
        *nav.relocks.lock() = 2;
        let cover = "http://nav/rest/getCoverArt?".to_string() + Navidrome::login("new").server().login() + "&id=a";
        assert!(wire::parse(&block(crate::transport::Transport::get(&*c.covers, cover, 0)).unwrap().body).is_ok());
        assert_eq!(*nav.relocks.lock(), 0);
        assert!(!c.core.signed_out());
    }

    /// Where Navidrome's own API can't tell (asked too often, or the password may be an API key) the login is left
    /// alone for as long as a lock lasts, as each try could lock the account anew, and is told from then on.
    #[test]
    fn a_login_that_may_be_wrong_rests_for_a_lock() {
        for (busy, legacy, password, taken) in [(true, false, "new", true), (false, true, "key", false), (false, true, "new", true)] {
            let nav = Arc::new(Navidrome { busy, ..Navidrome::timed() });
            let c = nav.signed_in(password, legacy);
            let page = block(c.fetch("getAlbumList2", vec![])).unwrap();
            assert_eq!((wire::parse(&page).is_ok(), c.core.signed_out()), (taken, !taken), "{password}, busy {busy}");
            assert!(nav.times("login") <= 2);
            assert!(taken || nav.wrong.lock().0 <= 2, "wrong logins sent: {}", nav.wrong.lock().0);
        }
        // Signing in: the wrong one is told as wrong.
        let nav = Arc::new(Navidrome { busy: true, ..Navidrome::timed() });
        assert!(!block(login_check(nav.clone(), Navidrome::login("new"), String::new())).unwrap());
        let nav = Arc::new(Navidrome { busy: true, ..Navidrome::timed() });
        assert!(block(login_check(nav.clone(), Navidrome::login("typo"), String::new())).is_err_and(|e| refuses_login(&e)));
        assert_eq!(nav.wrong.lock().0, 1, "tried once after the lock");
    }

    /// An answer let in ends what is known of a lock.
    #[test]
    fn an_answer_let_in_ends_the_lock() {
        let nav = Navidrome::locked();
        let c = nav.client("new");
        assert_eq!(block(c.login_since(Instant::now())), Login::Locked);
        nav.unlock();
        let (now, asked) = (Instant::now(), nav.times("getMusicFolders"));
        block(c.fetch("getAlbumList2", vec![])).unwrap();
        assert_eq!(nav.times("getMusicFolders"), asked);
        assert_eq!(c.login_known(now), Some(Login::Taken));
    }

    /// A password that is wrong signs out at once, locked or not, and signing in says which of the two it is.
    #[test]
    fn a_wrong_password_is_told_from_a_locked_account() {
        let nav = Navidrome::locked();
        let c = nav.client("old");
        block(c.fetch("getAlbumList2", vec![])).unwrap();
        assert!(c.core.signed_out());
        assert_eq!(nav.wrong.lock().0, 5, "without waiting for the lock");
        assert!(block(login_check(nav.clone(), Navidrome::login("typo"), String::new())).is_err_and(|e| refuses_login(&e)));
        assert_eq!(nav.wrong.lock().0, 5, "nor here");
        let mut right = std::pin::pin!(login_check(nav.clone(), Navidrome::login("new"), String::new()));
        assert!(futures_util::FutureExt::now_or_never(right.as_mut()).is_none());
        nav.unlock();
        assert!(!block(right).unwrap());
    }

    /// A device that never stops keeps the account locked: the page fails as the server's trouble, not the login's.
    #[test]
    fn an_account_that_stays_locked_fails_the_page_and_not_the_login() {
        let nav = Navidrome::locked();
        let c = nav.client("new");
        assert!(matches!(block(c.fetch("getAlbumList2", vec![])), Err(NetError::Http { status: 429 })));
        assert!(!c.core.signed_out());
        assert!(matches!(block(login_check(nav.clone(), Navidrome::login("new"), String::new())), Err(NetError::Http { status: 429 })));
    }

    /// An address that refuses the login is there: it is not left for the second.
    #[test]
    fn a_locked_account_keeps_the_first_address() {
        let nav = Navidrome::locked();
        let first = Navidrome::login("new").server();
        assert!(block(first_answers(&*nav, &first, &first.rebased("http://away"))));
    }

    /// A like made while the login is refused waits, and goes once the profile is signed in again.
    #[test]
    fn a_like_waits_for_the_login() {
        let (c, fake) = client(NetProfile { url: "http://h".into(), ..Default::default() });
        c.core.configure_profile(saved(&c.core.id, "http://h")).unwrap();
        fake.route("/rest/", REFUSED);
        block(c.write(Write::Star { kind: Starrable::Song, id: "s".into(), on: true })).unwrap();
        assert!(c.core.signed_out());
        assert_eq!(c.unsent().unwrap(), Unsent { waiting: 1, dropped: 0 });
        c.core.configure_profile(crate::settings::SavedServer { password: "new".into(), ..saved(&c.core.id, "http://h") }).unwrap();
        assert!(!c.core.signed_out(), "signed in again");
        fake.unroute("/rest/");
        fake.route("/rest/", TAKEN);
        block(c.flush_pending()).unwrap();
        assert_eq!(c.unsent().unwrap(), Unsent { waiting: 0, dropped: 0 });
    }

    /// A song the server would not serve asks about the login of the server it is at: a group's own, by its address.
    #[test]
    fn a_refused_song_asks_its_own_server() {
        let (g, _) = client(NetProfile::default());
        g.core.configure_profile(crate::settings::SavedServer { id: g.core.id.clone(), kind: crate::settings::ServerKind::Group, ..Default::default() }).unwrap();
        let member = |id: &str, url: &str, login: &str| {
            let fake = Arc::new(Fake::default());
            let core = crate::Core::new(String::new(), id.into(), Default::default()).unwrap();
            core.configure_profile(saved(id, url)).unwrap();
            let c = Client::new(core, fake.clone(), Default::default());
            c.set_profile(NetProfile { url: url.into(), ..Default::default() });
            fake.route("getMusicFolders", login);
            g.core.source_added(id.into(), c).unwrap();
        };
        member("a", "http://music", TAKEN);
        member("b", "http://music2/", REFUSED);
        assert_eq!(block(g.login_at("http://music/rest/stream?id=1")), Login::Taken);
        assert_eq!(block(g.login_at("https://elsewhere/song.mp3")), Login::Taken);
        assert!(g.core.rules().signed_out.is_empty());
        assert_eq!(block(g.login_at("http://music2/rest/stream?id=1")), Login::Refused);
        assert_eq!(g.core.rules().signed_out, ["b"], "the group says which of its servers to sign in to");
    }

    #[test]
    fn offline_writes() {
        {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            c.core.cache_put("page:playlist/1".into(), b"x".to_vec()).unwrap();
            fake.fail(FailureKind::UnknownHost);
            block(c.write(Write::AddToPlaylist { id: "1".into(), song_ids: vec!["a".into(), "b".into()] })).unwrap();
            fake.fail(FailureKind::UnknownHost);
            block(c.write(Write::Scrobble { id: "s".into(), submission: true, time_ms: Some(5) })).unwrap();
            assert_eq!(c.core.pending_list().unwrap().len(), 2);
            assert!(c.core.cache_get("page:playlist/1".into()).unwrap().is_some() && !c.core.cache_fresh("page:playlist/1".into(), 60_000).unwrap(), "stale even when queued, and still shown");

            // Online: the queue in order, then the new write; the rejected one is dropped.
            fake.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"gone"}}}"#);
            fake.answer(OK);
            fake.answer(OK);
            block(c.write(Write::Star { kind: Starrable::Album, id: "al".into(), on: true })).unwrap();
            let asked = fake.asked();
            assert!(asked[2].contains("/rest/updatePlaylist?") && asked[2].ends_with("&playlistId=1&songIdToAdd=a&songIdToAdd=b"));
            assert!(asked[3].contains("/rest/scrobble?") && asked[3].ends_with("&id=s&submission=true&time=5"));
            assert!(asked[4].contains("/rest/star?") && asked[4].ends_with("&albumId=al"));
            assert!(c.core.pending_list().unwrap().is_empty());
        }

        // Replay stops at network failure.
        {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            c.core.pending_add("star", &[]).unwrap();
            c.core.pending_add("unstar", &[]).unwrap();
            fake.fail(FailureKind::Timeout);
            block(c.flush_pending()).unwrap();
            assert_eq!(c.core.pending_list().unwrap().len(), 2);
            assert_eq!(fake.asked().len(), 1);
        }

        // Replays at once send each write once.
        {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            c.core.pending_add("scrobble", &[]).unwrap();
            *fake.pends.lock() = true;
            fake.answer(OK);
            fake.answer(OK);
            let (a, b) = block(futures_util::future::join(c.flush_pending(), c.flush_pending()));
            assert!(a.is_ok() && b.is_ok());
            assert_eq!(fake.asked().len(), 1);
            assert!(c.core.pending_list().unwrap().is_empty());
        }
    }

    #[test]
    fn edits_not_queued() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.fail(FailureKind::Timeout);
        assert!(block(c.write(Write::AddToPlaylist { id: "1".into(), song_ids: vec!["a".into()] })).is_err());
        fake.fail(FailureKind::Timeout);
        block(c.write(Write::Star { kind: Starrable::Song, id: "s".into(), on: true })).unwrap();
        let queued: Vec<String> = c.core.pending_list().unwrap().into_iter().map(|p| p.endpoint).collect();
        assert_eq!(queued, ["star"]);

        // Unsure edit not sent again elsewhere.
        let (c, fake) = client(two_addresses());
        fake.fail(FailureKind::Timeout);
        fake.fail(FailureKind::Timeout);
        fake.answer(OK);
        assert!(block(c.write(Write::AddToPlaylist { id: "1".into(), song_ids: vec!["a".into()] })).is_err());
        assert_eq!(fake.asked().len(), 1, "{:?}", fake.asked());

        // Rejected write errors and is not queued.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.cache_put("page:starred".into(), b"x".to_vec()).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"no"}}}"#);
        assert!(matches!(block(c.write(Write::Star { kind: Starrable::Song, id: "1".into(), on: false })), Err(NetError::Api { code: 70, .. })));
        assert!(c.core.pending_list().unwrap().is_empty());
        assert!(c.core.cache_get("page:starred".into()).unwrap().is_some());
    }

    #[test]
    fn playlist_permission_errors_refuse_the_change() {
        const FORBIDDEN: &str = r#"{"subsonic-response":{"status":"failed","error":{"code":50,"message":"User not authorised for operation."}}}"#;
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let add = Write::AddToPlaylist { id: "1".into(), song_ids: vec!["s1".into()] };
        for write in [
            add.clone(),
            Write::RemoveFromPlaylist { id: "1".into(), index: 0 },
            Write::RenamePlaylist { id: "1".into(), name: "Road".into() },
            Write::ReplacePlaylist { id: "1".into(), song_ids: vec!["s1".into()] },
            Write::DeletePlaylist { id: "1".into() },
        ] {
            fake.answer(FORBIDDEN);
            assert!(matches!(block(c.write(write)), Err(NetError::PlaylistReadOnly)));
        }
        fake.answers.lock().push_back(Ok((403, Vec::new())));
        assert!(matches!(block(c.write(add.clone())), Err(NetError::PlaylistReadOnly)));
        fake.answers.lock().push_back(Ok((403, br#"<?xml version="1.0"?><subsonic-response status="failed"><error code="50"/></subsonic-response>"#.to_vec())));
        assert!(matches!(block(c.write(Write::RenamePlaylist { id: "1".into(), name: "Road".into() })), Err(NetError::PlaylistReadOnly)), "an answer nori doesn't read keeps its status");
        fake.answer(FORBIDDEN);
        assert!(matches!(block(c.write(Write::CreatePlaylist { name: "Road".into(), song_ids: vec![] })), Err(NetError::Api { code: 50, .. })));
        assert!(c.core.pending_list().unwrap().is_empty());

        fake.fail(FailureKind::Connect);
        block(c.write(add)).unwrap();
        fake.answer(FORBIDDEN);
        fake.answer(OK);
        block(c.write(Write::Star { kind: Starrable::Song, id: "s1".into(), on: true })).unwrap();
        assert_eq!(c.unsent().unwrap().dropped, 1);
        assert!(c.core.pending_list().unwrap().is_empty(), "replay continues after the refused edit");

        // Behind a queued write, a refused edit says so as one sent at once does.
        c.core.pending_add("star", &[]).unwrap();
        fake.answer(OK);
        fake.answer(FORBIDDEN);
        assert!(matches!(block(c.write(Write::DeletePlaylist { id: "1".into() })), Err(NetError::PlaylistReadOnly)));
        assert_eq!(c.unsent().unwrap(), Unsent { waiting: 0, dropped: 1 }, "said, not counted as dropped");
    }

    /// A request a proxy refuses as it stands (too long, not there) is refused again however often it is
    /// sent: it is dropped from the queue rather than holding every later scrobble and star behind it.
    /// Refusals that pass (signed out at the proxy, too many requests) and server errors keep it.
    #[test]
    fn a_refused_write_does_not_hold_the_queue() {
        for (status, kept) in [(414, false), (404, false), (413, false), (401, true), (403, true), (429, true), (502, true)] {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            c.core.pending_add("savePlayQueue", &[]).unwrap();
            c.core.pending_add("scrobble", &[]).unwrap();
            fake.answers.lock().push_back(Ok((status, b"<html>refused</html>".to_vec())));
            // The server is there, asked where the endpoint is not.
            for _ in 0..if status == 404 { 2 } else { 1 } {
                fake.answer(OK);
            }
            block(c.flush_pending()).unwrap();
            let left: Vec<String> = c.core.pending_list().unwrap().into_iter().map(|p| p.endpoint).collect();
            assert_eq!(left, if kept { vec!["savePlayQueue", "scrobble"] } else { vec![] }, "HTTP {status}");
            assert_eq!(c.unsent().unwrap(), if kept { Unsent { waiting: 2, dropped: 0 } } else { Unsent { waiting: 0, dropped: 1 } }, "HTTP {status}");
        }
        // Sent now, a refused write says so and is not queued.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answers.lock().push_back(Ok((414, b"<html>too long</html>".to_vec())));
        assert!(matches!(block(c.write(Write::Star { kind: Starrable::Song, id: "s".into(), on: true })), Err(NetError::Http { status: 414 })));
        assert!(c.core.pending_list().unwrap().is_empty());
    }

    /// A proxy whose server is down answers 404 to everything: nothing waiting is dropped, however long that
    /// lasts, and a change made meanwhile waits with it.
    #[test]
    fn a_404_from_a_proxy_without_its_server_drops_nothing() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let down = |times: usize| (0..times).for_each(|_| fake.answers.lock().push_back(Ok((404, b"404 page not found".to_vec()))));
        down(2);
        block(c.write(Write::Star { kind: Starrable::Song, id: "s".into(), on: true })).unwrap();
        c.core.pending_add("scrobble", &[]).unwrap();
        for _ in 0..30 {
            down(2);
            block(c.flush_pending()).unwrap();
        }
        assert_eq!(c.unsent().unwrap(), Unsent { waiting: 2, dropped: 0 });
        fake.answers.lock().clear();
        fake.answer(OK);
        fake.answer(OK);
        block(c.flush_pending()).unwrap();
        assert_eq!(c.unsent().unwrap(), Unsent { waiting: 0, dropped: 0 });
    }

    /// A write the server keeps putting off goes after ten tries an hour apart, or once two weeks old, so
    /// the ones behind it are sent. Being offline never counts.
    #[test]
    fn a_write_put_off_for_good_is_dropped() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.pending_add("savePlayQueue", &[]).unwrap();
        c.core.pending_add("scrobble", &[]).unwrap();
        let head = || c.core.pending_list().unwrap().first().map(|p| p.endpoint.clone());
        for _ in 0..20 {
            fake.answers.lock().push_back(Ok((502, vec![])));
            block(c.flush_pending()).unwrap();
            fake.fail(FailureKind::Connect);
            block(c.flush_pending()).unwrap();
        }
        assert_eq!(head().as_deref(), Some("savePlayQueue"), "an outage within the hour is one try");
        let row = c.core.pending_list().unwrap().remove(0);
        let now = crate::db::now_ms();
        for hour in 1..9 {
            Core::pending_put_off(&c.core.db.lock(), &row, now + hour * TRY_SPACING_MS).unwrap();
        }
        assert_eq!(head().as_deref(), Some("savePlayQueue"), "nine tries");
        Core::pending_put_off(&c.core.db.lock(), &row, now + 9 * TRY_SPACING_MS).unwrap();
        assert_eq!(head().as_deref(), Some("scrobble"), "the tenth drops it");

        let row = c.core.pending_list().unwrap().remove(0);
        Core::pending_put_off(&c.core.db.lock(), &row, row.queued_ms + OLDEST_MS - 1).unwrap();
        assert_eq!(head().as_deref(), Some("scrobble"), "a moment short of two weeks old");
        assert_eq!(c.unsent().unwrap(), Unsent { waiting: 1, dropped: 0 });
        c.core.db.lock().execute("UPDATE pending SET queued_ms=queued_ms-?1, tried_ms=0", [OLDEST_MS]).unwrap();
        fake.answers.lock().push_back(Ok((503, vec![])));
        block(c.flush_pending()).unwrap();
        assert_eq!(head(), None, "two weeks old");
        assert_eq!(c.unsent().unwrap(), Unsent { waiting: 0, dropped: 1 });
    }

    #[test]
    fn upgrading_with_a_reused_row_already_queued_still_creates_the_playlist() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        c.core.pending_add("star", &[("id".into(), "s1".into())]).unwrap();
        let second = c.core.pending_add("createPlaylist", &[("name".into(), "Trip".into()), ("songId".into(), "s2".into())]).unwrap();
        // Both rows were queued by an older version after an unrelated write expired.
        crate::db::kv_put(&c.core.db.lock(), UNSURE, &second.to_string()).unwrap();
        fake.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"other","name":"Trip","songCount":1}]}}}"#);
        fake.answer(OK);
        fake.answer(OK);
        block(c.flush_pending()).unwrap();
        let asked = fake.asked();
        assert_eq!(asked.len(), 2);
        assert!(asked[1].contains("/rest/createPlaylist?") && asked[1].ends_with("&songId=s2"));
        assert_eq!(c.unsent().unwrap().waiting, 0);
    }

    #[test]
    fn a_new_write_cannot_inherit_an_older_versions_retry_marker() {
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        let first = c.core.pending_add("star", &[]).unwrap();
        // An older version could expire the last row without clearing its marker.
        let reused = first + 1;
        crate::db::kv_put(&c.core.db.lock(), UNSURE, &reused.to_string()).unwrap();
        assert_eq!(c.core.pending_add("createPlaylist", &[("name".into(), "Trip".into())]).unwrap(), reused);
        assert_eq!(c.core.kv_get(UNSURE), None);
        crate::db::kv_put(&c.core.db.lock(), UNSURE, &reused.to_string()).unwrap();
        c.core.pending_add("star", &[]).unwrap();
        assert_eq!(c.core.kv_get(UNSURE), Some(reused.to_string()), "another row's marker still applies");
    }

    #[test]
    fn an_expired_write_leaves_no_doubt_about_a_reused_row() {
        for switch in [false, true] {
            let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
            let id = c.core.pending_add("createPlaylist", &[("name".into(), "Trip".into())]).unwrap();
            crate::db::kv_put(&c.core.db.lock(), UNSURE, &id.to_string()).unwrap();
            if switch {
                c.core.serves("http://s|another").unwrap();
            } else {
                let row = c.core.pending_list().unwrap().remove(0);
                assert!(Core::pending_put_off(&c.core.db.lock(), &row, row.queued_ms + OLDEST_MS).unwrap());
            }
            assert_eq!(c.core.pending_add("createPlaylist", &[("name".into(), "Trip".into())]).unwrap(), id);
            assert_eq!(c.core.kv_get(UNSURE), None);
        }
    }

    /// Offline, one saved play queue waits, the newest, behind the other changes; other profiles' stay. One
    /// that can't be written leaves what waited.
    #[test]
    fn a_saved_queue_replaces_the_one_waiting() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let save = |at: &str| c.core.pending_add(SAVE_QUEUE, &pairs(&[("id", "a".into()), ("position", at.into())]));
        let waiting = || c.core.pending_list().unwrap().into_iter().map(|p| {
            let PendingParams::Form(mut params) = p.params else { panic!("expected a form") };
            (p.endpoint, params.pop().unwrap().1)
        }).collect::<Vec<_>>();
        let row = |endpoint: &str, last: &str| (endpoint.to_string(), last.to_string());
        let sql = |sql: &str| c.core.db.lock().execute_batch(sql).unwrap();
        // Two left by an older version, and another profile's.
        sql(r#"INSERT INTO pending(server, endpoint, params) VALUES(sid(), 'savePlayQueue', '[["position","1"]]'), (sid(), 'savePlayQueue', '[["position","2"]]'), ('other', 'savePlayQueue', '[]')"#);
        c.core.pending_add("scrobble", &pairs(&[("id", "s".into())])).unwrap();
        save("3").unwrap();
        c.core.pending_add("star", &pairs(&[("id", "s".into())])).unwrap();
        save("4").unwrap();
        let kept = [row("scrobble", "s"), row("star", "s"), row(SAVE_QUEUE, "4")];
        assert_eq!(waiting(), kept);
        assert_eq!(c.unsent().unwrap(), Unsent { waiting: 3, dropped: 0 });
        assert_eq!(c.core.db.lock().query_row("SELECT count(*) FROM pending WHERE server='other'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);

        sql("CREATE TEMP TRIGGER broken BEFORE DELETE ON pending BEGIN SELECT RAISE(ABORT, 'broken'); END");
        assert!(save("5").is_err());
        assert_eq!(waiting(), kept, "the older one can't go");
        sql("DROP TRIGGER broken");
        let pages: i64 = c.core.db.lock().query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
        c.core.db.lock().query_row(&format!("PRAGMA max_page_count={pages}"), [], |r| r.get::<_, i64>(0)).unwrap();
        assert!(save(&"6".repeat(1 << 20)).is_err());
        assert_eq!(waiting(), kept, "a full disk");

        (0..3).for_each(|_| fake.answer(OK));
        block(c.flush_pending()).unwrap();
        let asked = fake.asked();
        assert!(asked.len() == 3 && asked[2].contains("/rest/savePlayQueue?") && asked[2].ends_with("&position=4"), "{asked:?}");
        assert_eq!(waiting(), []);
    }

    /// Queues saved while an older one is on its way: the newest is sent next, whatever became of that one.
    #[test]
    fn a_queue_saved_while_an_older_one_is_sent_is_sent_too() {
        for status in [200, 414, 502] {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            let save = |at: &str| c.core.pending_add(SAVE_QUEUE, &pairs(&[("position", at.into())])).unwrap();
            save("1");
            *fake.pends.lock() = true;
            fake.answers.lock().push_back(Ok((status, if status == 200 { OK.into() } else { vec![] })));
            fake.answer(OK);
            let saved_meanwhile = async {
                save("2");
                save("3");
            };
            block(futures_util::future::join(c.flush_pending(), saved_meanwhile)).0.unwrap();
            if status == 502 {
                assert_eq!(c.unsent().unwrap(), Unsent { waiting: 1, dropped: 0 });
                block(c.flush_pending()).unwrap();
            }
            let asked = fake.asked();
            assert!(asked.len() == 2 && asked[0].ends_with("&position=1") && asked[1].ends_with("&position=3"), "HTTP {status}: {asked:?}");
            assert_eq!(c.unsent().unwrap().waiting, 0, "HTTP {status}");
        }
    }

    #[test]
    fn a_long_queue_is_posted() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(OK);
        fake.answer(OK);
        let ids: Vec<String> = (0..300).map(|i| format!("song-{i}")).collect();
        block(c.write(Write::SaveQueue { ids: ids.clone(), current: Some("song-1".into()), position_ms: 5 })).unwrap();
        block(c.write(Write::SaveQueue { ids: ids[..2].to_vec(), current: None, position_ms: 0 })).unwrap();
        let sent = fake.sent.lock().clone();
        assert_eq!(sent.len(), 1, "the short one is a GET");
        assert!(sent[0].url.contains("/rest/savePlayQueue?u=u&t=") && sent[0].url.ends_with("&f=json"), "signed in the URL: {}", sent[0].url);
        let form = sent[0].form.as_deref().unwrap();
        assert!(form.starts_with("id=song-0&id=song-1&") && form.ends_with("&id=song-299&current=song-1&position=5"), "{form}");
        assert!(fake.asked()[1].ends_with("&id=song-0&id=song-1&position=0"));
    }

    #[test]
    fn a_portal_page_keeps_the_queue() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.pending_add("star", &[]).unwrap();
        fake.answer("<html>sign in</html>");
        block(c.flush_pending()).unwrap();
        assert_eq!(c.core.pending_list().unwrap().len(), 1);

        // Sent now, a write the portal answers is queued, not lost.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer("<html>sign in</html>");
        block(c.write(Write::Star { kind: Starrable::Song, id: "s".into(), on: true })).unwrap();
        assert_eq!(c.core.pending_list().unwrap().len(), 1);
    }

    #[test]
    fn a_star_leaves_other_lists_cached() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let keys = ["page:album/1", "page:albums/newest/20/0", "page:about/1", "page:artists", "page:playlists", "page:playlist/2"];
        for k in keys {
            c.core.cache_put(k.into(), b"x".to_vec()).unwrap();
        }
        fake.fail(FailureKind::Connect);
        block(c.write(Write::Star { kind: Starrable::Song, id: "s".into(), on: true })).unwrap();
        // Fresh within a day: written during the test however slow the machine, and not made stale.
        let kept: Vec<&str> = keys.into_iter().filter(|k| c.core.cache_fresh(k.to_string(), 86_400_000).unwrap()).collect();
        assert_eq!(kept, ["page:albums/newest/20/0", "page:about/1", "page:artists", "page:playlists"]);
    }

    #[test]
    fn star_playlist_now_playing() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.cache_put("page:starred".into(), b"x".to_vec()).unwrap();
        c.core.cache_put("page:playlists".into(), b"x".to_vec()).unwrap();
        for _ in 0..4 {
            fake.answer(OK);
        }
        block(c.write(Write::Star { kind: Starrable::Song, id: "s1".into(), on: true })).unwrap();
        assert!(!c.core.cache_fresh("page:starred".into(), 60_000).unwrap());
        block(c.write(Write::Star { kind: Starrable::Song, id: "s1".into(), on: false })).unwrap();
        block(c.write(Write::CreatePlaylist { name: "nori check".into(), song_ids: vec!["s1".into(), "s2".into()] })).unwrap();
        assert!(!c.core.cache_fresh("page:playlists".into(), 60_000).unwrap());
        block(c.read_now(crate::cache_policy::Read::NowPlaying { id: "s1".into() })).unwrap();
        let asked = fake.asked();
        assert!(asked[0].contains("/rest/star?") && asked[0].ends_with("&id=s1"), "{}", asked[0]);
        assert!(asked[1].contains("/rest/unstar?") && asked[1].ends_with("&id=s1"), "{}", asked[1]);
        assert!(asked[2].contains("/rest/createPlaylist?") && asked[2].contains("&name=nori") && asked[2].ends_with("&songId=s1&songId=s2"), "{}", asked[2]);
        assert!(asked[3].contains("/rest/scrobble?") && asked[3].ends_with("&id=s1&submission=false"), "{}", asked[3]);
        assert!(c.core.pending_list().unwrap().is_empty());
    }

    #[test]
    fn offline_alternate_keeps_primary_error() {
        let fake = Arc::new(Fake::default());
        for status in [401, 503] {
            fake.answers.lock().push_back(Ok((status, vec![])));
            fake.fail(FailureKind::Connect);
            assert!(matches!(block(login_check(fake.clone(), ServerConfig { url: "http://lan".into(), ..Default::default() }, "https://wan".into())), Err(NetError::Http { status: code }) if code == status));
        }
    }

    #[test]
    fn a_key_without_a_user_keeps_the_name_the_server_gives_it() {
        use crate::providers::Provider;
        let fake = Arc::new(Fake::default());
        let keyed = crate::settings::SavedServer { url: "http://nd".into(), api_key: "k".into(), ..Default::default() };
        fake.route("/rest/getMusicFolders", OK);
        fake.answer(OK);
        fake.answer(r#"{"subsonic-response":{"status":"ok","tokenInfo":{"username":"ana"}}}"#);
        assert_eq!(block(super::super::Subsonic::default().check(fake.clone(), keyed.clone())).unwrap().user, "ana");
        assert!(fake.asked()[2].starts_with("http://nd/rest/tokenInfo"), "{:?}", fake.asked());
        // A server without tokenInfo still signs in, naming no one.
        fake.answer(OK);
        fake.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":0,"message":"unknown endpoint"}}}"#);
        assert_eq!(block(super::super::Subsonic::default().check(fake.clone(), keyed)).unwrap().user, "");
    }

    /// Subtidal answers `ping` whatever the password. A server that fails or lacks the endpoint asked
    /// after it refuses no login.
    #[test]
    fn a_login_the_server_refuses_after_its_ping_is_not_kept() {
        let refused = |code: i32| format!(r#"{{"subsonic-response":{{"status":"failed","error":{{"code":{code},"message":"no"}}}}}}"#);
        let config = ServerConfig { url: "http://nas".into(), user: "u".into(), password: "typo".into(), ..Default::default() };
        let check = |folders: &str| {
            let fake = Arc::new(Fake::default());
            fake.route("/rest/ping", OK);
            fake.route("/rest/getMusicFolders", folders);
            block(login_check(fake, config.clone(), String::new()))
        };
        assert!(matches!(check(&refused(40)), Err(NetError::Api { code: 40, .. })));
        for folders in [OK, &refused(0), &refused(70), "<html>not found</html>"] {
            assert!(matches!(check(folders), Ok(false)), "{folders}");
        }
    }

    #[test]
    fn subtidal_needs_its_upstream_session_too() {
        let fake = Arc::new(Fake::default());
        fake.route("/rest/ping", r#"{"subsonic-response":{"status":"ok","type":"Subtidal"}}"#);
        fake.route("/rest/getMusicFolders", r#"{"subsonic-response":{"status":"failed","type":"Subtidal","error":{"code":0,"message":"Subtidal is not logged into Tidal. Open /setup on this server to sign in."}}}"#);
        let config = ServerConfig { url: "http://nas".into(), user: "u".into(), password: "p".into(), ..Default::default() };
        let login = || block(login_check(fake.clone(), config.clone(), String::new()));
        assert!(matches!(login(), Err(NetError::Api { code: 0, reason }) if reason.contains("/setup")));
        fake.unroute("/rest/getMusicFolders");
        fake.route("/rest/getMusicFolders", TAKEN);
        assert!(matches!(login(), Ok(false)));
    }

    #[test]
    fn login_and_probe() {
        let fake = Arc::new(Fake::default());
        let config = ServerConfig { url: "http://lan".into(), user: "u".into(), password: "p".into(), ..Default::default() };
        fake.route("/rest/getMusicFolders", OK);
        fake.fail(FailureKind::Connect);
        fake.answer(OK);
        assert!(!block(login_check(fake.clone(), config.clone(), "https://wan".into())).unwrap());
        assert!(fake.asked()[1].starts_with("https://wan/rest/ping"));

        let no_token = r#"{"subsonic-response":{"status":"failed","error":{"code":41,"message":"no token"}}}"#;
        fake.answer(no_token);
        fake.answer(OK);
        assert!(block(login_check(fake.clone(), config.clone(), String::new())).unwrap());
        assert!(fake.asked()[4].contains("/rest/ping") && fake.asked()[4].contains("&p=enc:70&"));

        fake.answer(no_token);
        let keyed = ServerConfig { api_key: Some("k".into()), ..config };
        assert!(matches!(block(login_check(fake.clone(), keyed, String::new())), Err(NetError::Api { code: 41, .. })));

        // Probe keeps second address.
        let (c, fake) = client(two_addresses());
        fake.fail(FailureKind::Timeout);
        assert!(block(c.choose_address()));
        *fake.pends.lock() = true;
        fake.fail(FailureKind::Timeout);
        let (_, during) = block(futures_util::future::join(c.choose_address(), async { c.core.url_prefix("stream") }));
        assert!(during.starts_with("https://wan.example/"), "{during}");
    }

    /// The first requests of an opening page wait for one choice of address, not each for a home address
    /// that answers nothing here until its connecting times out; at home the first address is asked at once.
    #[test]
    fn the_address_is_chosen_before_the_first_request() {
        let open = || {
            let (c, fake) = client(two_addresses());
            *c.chosen_on.lock() = None;
            *fake.pends.lock() = true;
            (c, fake)
        };
        let (c, fake) = open();
        fake.route("lan:4533/rest/ping", "");
        fake.route("wan.example", OK);
        block(futures_util::future::join(c.fetch("getGenres", vec![]), c.fetch("getArtists", vec![]))).0.unwrap();
        let asked = fake.asked();
        let on = |part: &str| asked.iter().filter(|u| u.contains(part)).count();
        assert_eq!((on("lan:4533/rest/getGenres"), on("lan:4533/rest/getArtists")), (0, 0), "{asked:?}");
        assert_eq!((on("wan.example/rest/getGenres"), on("wan.example/rest/getArtists"), on("wan.example/rest/ping")), (1, 1, 1), "one choice for both");

        let (c, fake) = open();
        fake.route("lan:4533", OK);
        fake.route("wan.example", OK);
        block(c.fetch("getGenres", vec![])).unwrap();
        block(c.fetch("getGenres", vec![])).unwrap();
        assert!(!c.on_second_address());
        assert_eq!(fake.asked().iter().filter(|u| u.contains("lan:4533/rest/ping")).count(), 1, "chosen once on a network");
    }

    thread_local! {
        static NETS: std::cell::RefCell<Vec<nori_remote::lan::Net>> = Default::default();
    }

    /// Puts this thread's device on the network of `ip`.
    fn join_network(ip: [u8; 4]) {
        NETS.with(|n| *n.borrow_mut() = vec![nori_remote::lan::Net { ip: ip.into(), prefix: 24 }]);
    }

    #[test]
    fn replay_chooses_the_address_only_for_waiting_writes() {
        let (c, fake) = client(two_addresses());
        *c.nets.lock() = || NETS.with(|n| n.borrow().clone());
        join_network([10, 0, 0, 5]);
        fake.answer(OK);
        block(c.choose_address());
        join_network([172, 20, 1, 9]);
        block(c.flush_pending()).unwrap();
        assert_eq!(fake.asked().len(), 1, "no probe for an empty queue");

        let queue = |endpoint| c.core.pending_add(endpoint, &[("id".into(), "s".into())]).unwrap();
        queue("star");
        fake.fail(FailureKind::Connect);
        fake.answer(OK);
        block(c.flush_pending()).unwrap();
        queue("unstar");
        fake.answer(OK);
        block(c.flush_pending()).unwrap();
        let asked = fake.asked();
        assert_eq!(asked.len(), 4, "{asked:?}");
        assert!(asked[1].starts_with("http://lan:4533/rest/ping?"));
        assert!(asked[2].starts_with("https://wan.example/rest/star?"));
        assert!(asked[3].starts_with("https://wan.example/rest/unstar?"));
        assert_eq!(c.unsent().unwrap().waiting, 0);
    }

    #[test]
    fn a_queued_favorite_can_switch_addresses_without_an_interface_change() {
        let (c, fake) = client(two_addresses());
        *c.nets.lock() = Vec::new;
        *c.chosen_on.lock() = Some(Vec::new());
        c.core.pending_add("star", &[("id".into(), "s".into())]).unwrap();
        fake.fail(FailureKind::Connect);
        fake.fail(FailureKind::Timeout);
        fake.answer(OK);
        block(c.flush_pending()).unwrap();
        let asked = fake.asked();
        assert_eq!(asked.len(), 3, "{asked:?}");
        assert!(asked[0].starts_with("http://lan:4533/rest/star?"));
        assert!(asked[1].starts_with("http://lan:4533/rest/ping?"));
        assert!(asked[2].starts_with("https://wan.example/rest/star?"));
        assert_eq!(c.unsent().unwrap().waiting, 0);
    }

    #[test]
    fn overlapping_flushes_retry_a_failed_request_once() {
        for recovered in [false, true] {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            c.core.pending_add("star", &[("id".into(), "s".into())]).unwrap();
            *fake.pends.lock() = true;
            fake.fail(FailureKind::Connect);
            if recovered {
                fake.answer(OK);
            }
            let reconnect = async {
                c.flush_pending().await.unwrap();
                c.flush_pending().await.unwrap();
            };
            block(futures_util::future::join(c.flush_pending(), reconnect)).0.unwrap();
            assert_eq!(fake.asked().len(), 2);
            assert_eq!(c.unsent().unwrap().waiting, u32::from(!recovered));
        }
    }

    #[test]
    fn the_first_address_is_tried_again_once_the_network_changes() {
        let (c, fake) = client(two_addresses());
        *c.nets.lock() = || NETS.with(|n| n.borrow().clone());
        join_network([10, 0, 0, 5]);
        fake.fail(FailureKind::Timeout);
        assert!(block(c.choose_address()));

        // On the same network the second address stays, with no ping.
        fake.answer(OK);
        assert!(block(c.fetch("getGenres", vec![])).is_ok());
        assert!(fake.asked().last().unwrap().starts_with("https://wan.example/rest/getGenres"));

        // Another network where the first still doesn't answer: one ping, then the second until it changes again.
        join_network([172, 20, 1, 9]);
        fake.fail(FailureKind::Timeout);
        fake.answer(OK);
        fake.answer(OK);
        assert!(block(c.fetch("getGenres", vec![])).is_ok());
        assert!(block(c.fetch("getGenres", vec![])).is_ok());
        let asked = fake.asked();
        assert!(asked[asked.len() - 3].starts_with("http://lan:4533/rest/ping"));
        assert!(asked[asked.len() - 2..].iter().all(|a| a.starts_with("https://wan.example/rest/getGenres")), "{asked:?}");

        // Home again: the first answers and takes the requests back.
        join_network([192, 168, 1, 30]);
        fake.answer(OK);
        fake.answer(OK);
        assert!(block(c.fetch("getGenres", vec![])).is_ok());
        let asked = fake.asked();
        assert!(asked[asked.len() - 2].starts_with("http://lan:4533/rest/ping"));
        assert!(asked[asked.len() - 1].starts_with("http://lan:4533/rest/getGenres"));
        assert!(!c.on_second_address());
        assert_eq!(*fake.switched.lock(), 2);
    }

    const EMPTY_PAGE: &str =r#"{"subsonic-response":{"status":"ok","searchResult3":{}}}"#;
    const SCANNING: &str = r#"{"subsonic-response":{"status":"ok","scanStatus":{"scanning":true,"count":2}}}"#;

    /// The server's answers to what its library is now: scanned, `newest` the album added last. It has no
    /// playlists.
    fn library_now(fake: &Fake, newest: &str) {
        fake.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[]}}}"#);
        fake.answer(r#"{"subsonic-response":{"status":"ok","scanStatus":{"scanning":false,"count":2}}}"#);
        fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","albumList2":{{"album":[{{"id":"{newest}","name":"N","created":"2026-12-09T17:27:45Z"}}]}}}}}}"#));
    }

    /// A library never synced is due on mobile data too, unless it is a large one.
    #[test]
    fn a_first_sync_does_not_wait_for_wifi() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[]}}}"#);
        fake.route("getAlbumList2", r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"al","name":"N"}]}}}"#);
        let holds = |count: u32| {
            fake.unroute("getScanStatus");
            fake.route("getScanStatus", &format!(r#"{{"subsonic-response":{{"status":"ok","scanStatus":{{"scanning":false,"count":{count}}}}}}}"#));
        };
        *fake.metered.lock() = true;
        holds(80_000);
        assert!(!block(c.sync_due()), "too much for mobile data");
        holds(2_000);
        assert!(block(c.sync_due()));
        fake.answer(EMPTY_PAGE);
        block(c.sync_automatic(false)).unwrap();
        assert!(!block(c.sync_due()));
        *fake.offline.lock() = true;
        let asked = fake.asked().len();
        assert!(!block(c.sync_due()));
        assert_eq!(fake.asked().len(), asked, "nothing asked offline");
    }

    /// A scan of the server that found nothing new does not have its whole library read again but once a
    /// day, unless a song would not play; a first sync cut short is due at once.
    #[test]
    fn a_scan_that_finds_nothing_reads_no_library_again() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[]}}}"#);
        let now = |count: u32, scan: &str, newest: &str| {
            for part in ["getScanStatus", "getAlbumList2"] {
                fake.unroute(part);
            }
            fake.route("getScanStatus", &format!(r#"{{"subsonic-response":{{"status":"ok","scanStatus":{{"scanning":false,"count":{count},"lastScan":"{scan}"}}}}}}"#));
            fake.route("getAlbumList2", &format!(r#"{{"subsonic-response":{{"status":"ok","albumList2":{{"album":[{{"id":"{newest}","name":"N"}}]}}}}}}"#));
        };
        now(1, "monday", "al");
        fake.fail(FailureKind::Timeout);
        assert!(block(c.sync_library()).is_err());
        block(c.sync_due());
        assert!(block(c.sync_due()), "never filled: not put off for an hour");
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"a","title":"x"}]}}}"#);
        fake.answer(EMPTY_PAGE);
        block(c.sync_library()).unwrap();
        let later = || crate::db::kv_delete(&c.core.db.lock(), "index.state_checked_ms").unwrap();
        let checked = c.core.db.lock().query_row("SELECT count(*) FROM kv WHERE key LIKE 'index.%'", [], |r| r.get::<_, i64>(0)).unwrap();
        assert!(checked >= 2, "the state and when it was synced");
        now(1, "tuesday", "al");
        later();
        assert!(!block(c.sync_due()), "scanned again, nothing new");
        assert!(block(c.sync_asked()), "the user asks for what is new: retagged files count");
        now(2, "tuesday", "al");
        later();
        assert!(block(c.sync_due()), "a song more");
        c.core.kv_put("index.synced_at", "1");
        now(1, "monday", "al");
        later();
        assert!(!block(c.sync_due()), "the same scan timestamp still rules out a change");
        now(1, "tuesday", "al");
        later();
        assert!(block(c.sync_due()), "once a day all the same");
    }

    #[test]
    fn a_null_scan_timestamp_still_reports_a_song_added_to_an_existing_album() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[]}}}"#);
        fake.route("getAlbumList2", r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"al","name":"N"}]}}}"#);
        fake.answer(r#"{"subsonic-response":{"status":"ok","scanStatus":{"scanning":false,"count":1,"lastScan":null}}}"#);
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"a","title":"x"}]}}}"#);
        fake.answer(EMPTY_PAGE);
        block(c.sync_library()).unwrap();

        fake.answer(r#"{"subsonic-response":{"status":"ok","scanStatus":{"scanning":false,"count":1,"lastScan":null}}}"#);
        assert!(!block(c.sync_asked()), "the recent index still matches");
        fake.answer(r#"{"subsonic-response":{"status":"ok","scanStatus":{"scanning":false,"count":2,"lastScan":null}}}"#);
        assert!(block(c.sync_asked()), "the song count changed");
    }

    #[test]
    fn a_sync_is_due_once_the_servers_library_changes() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let doubt = || c.core.session.error(crate::model::PlaybackError::Source, false, false);
        library_now(&fake, "al1");
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"a","title":"x"}]}}}"#);
        fake.answer(EMPTY_PAGE);
        block(c.sync_library()).unwrap();

        library_now(&fake, "al1");
        assert!(!block(c.sync_due()), "the library is as the index last synced it");
        let asked = fake.asked().len();
        assert!(!block(c.sync_due()));
        assert_eq!(fake.asked().len(), asked, "the server is asked at most once an hour");

        doubt();
        library_now(&fake, "al2");
        assert!(block(c.sync_due()), "a song failed: asked at once, and the newest album is another");

        doubt();
        fake.answer(SCANNING);
        assert!(!block(c.sync_due()), "a server still scanning is asked again later");

        // A sync while the server scans keeps no state: the next check finds the index behind.
        fake.answer(SCANNING);
        fake.answer(EMPTY_PAGE);
        block(c.sync_library()).unwrap();
        doubt();
        library_now(&fake, "al2");
        assert!(block(c.sync_due()));

        *fake.metered.lock() = true;
        doubt();
        let asked = fake.asked().len();
        assert!(!block(c.sync_due()), "a changed library waits off a metered network");
        assert_eq!(fake.asked().len(), asked);
    }

    /// A library synced before the index kept release dates (#502) has them filled in from the albums alone,
    /// once, though nothing changed on its server. Until then the server lists the albums by year.
    #[test]
    fn a_library_synced_without_release_dates_gets_them() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let album = |id: &str, month: u32| format!(r#"{{"id":"{id}","name":"{id}","year":2001,"releaseDate":{{"year":2001,"month":{month}}}}}"#);
        let listed = |albums: &[String]| format!(r#"{{"subsonic-response":{{"status":"ok","albumList2":{{"album":[{}]}}}}}}"#, albums.join(","));
        let (march, november) = (album("march", 3), album("november", 11));
        library_now(&fake, "march");
        fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","searchResult3":{{"album":[{march},{november}],"song":[{{"id":"s","title":"x"}}]}}}}}}"#));
        fake.answer(EMPTY_PAGE);
        fake.answer(&listed(std::slice::from_ref(&november)));
        block(c.sync_library()).unwrap();
        // As an older nori left it.
        crate::db::kv_delete(&c.core.db.lock(), "index.synced_dates").unwrap();
        c.core.db.lock().execute("UPDATE items SET release_date=NULL", []).unwrap();

        // The albums by year, and the requests made for them.
        let by_year = || {
            let (mut ids, asked) = (Vec::new(), fake.asked().len());
            let read = crate::cache_policy::Read::AlbumList { kind: browse::AlbumSort::ByYear, size: 50, offset: 0, genre: None };
            block(c.read_each(read, |p| ids = p.albums().into_iter().map(|a| a.id).collect())).unwrap();
            (ids.join(" "), fake.asked().len() - asked)
        };
        // Whether a sync is due an hour later, with `answers` after the server's unchanged state, and what was asked.
        let due = |answers: &[&str]| {
            crate::db::kv_delete(&c.core.db.lock(), "index.state_checked_ms").unwrap();
            library_now(&fake, "march");
            answers.iter().for_each(|a| fake.answer(a));
            let asked = fake.asked().len();
            let due = block(c.sync_due());
            // Discover's daily look at the playlists aside.
            (due, fake.asked()[asked + 2..].iter().filter(|a| !a.contains("getPlaylists")).cloned().collect::<Vec<_>>())
        };
        fake.answer(&listed(&[november.clone(), march.clone()]));
        assert_eq!(by_year(), ("november march".into(), 1), "the server's order");
        // As an older nori kept that page.
        c.core.db.lock().execute("UPDATE items SET release_date=NULL", []).unwrap();
        let (synced, asked) = due(&[&listed(&[march]), &listed(&[november]), &listed(&[])]);
        assert!(!synced && asked.len() == 3 && asked.iter().all(|a| a.contains("alphabeticalByName")), "the albums alone, a page at a time: {asked:?}");
        assert_eq!(by_year(), ("november march".into(), 0), "the index's order");
        assert_eq!(due(&[]), (false, Vec::new()), "once");
    }

    #[test]
    fn sync_drops_what_the_server_no_longer_has() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let sync = |page: &str| {
            library_now(&fake, "al1");
            fake.answer(page);
            fake.answer(EMPTY_PAGE);
            block(c.sync_library()).unwrap();
        };
        sync(r#"{"subsonic-response":{"status":"ok","searchResult3":{"album":[{"id":"al1","name":"Blue"},{"id":"al2","name":"Bluer"}],
            "song":[{"id":"a","title":"Blue one"},{"id":"b","title":"Blue two"}]}}}"#);
        assert_eq!(c.core.local_search("blue".into(), 10).unwrap().songs.len(), 2);
        sync(r#"{"subsonic-response":{"status":"ok","searchResult3":{"album":[{"id":"al1","name":"Blue"}],"song":[{"id":"a","title":"Blue one"}]}}}"#);
        let found = c.core.local_search("blue".into(), 10).unwrap();
        assert_eq!(found.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["a"]);
        assert_eq!(found.albums.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["al1"]);
        assert_eq!(c.core.index_size().unwrap().songs, 1);

        // A walk cut short drops nothing.
        library_now(&fake, "al1");
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"c","title":"Blue three"}]}}}"#);
        for _ in 0..=PAGE_WAITS.len() {
            fake.fail(FailureKind::Connect);
        }
        assert!(block(c.sync_library()).is_err());
        assert_eq!(c.core.index_size().unwrap().songs, 2);
        // So does an answer without its list (a proxy's status-only answer).
        library_now(&fake, "al1");
        fake.answer(r#"{"subsonic-response":{"status":"ok"}}"#);
        assert!(block(c.sync_library()).is_err());
        assert_eq!(c.core.index_size().unwrap().songs, 2);
    }

    /// Replacing a song in an older album can leave both the song count and the newest album unchanged.
    /// A server without a scan timestamp then gives no other hint that the old song still needs pruning.
    #[test]
    fn a_partial_refresh_is_retried_with_the_same_library_state() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let page = |id: &str| {
            library_now(&fake, "newest");
            fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","searchResult3":{{"song":[{{"id":"a","title":"Kept"}},{{"id":"{id}","title":"{id}"}}]}}}}}}"#));
        };
        page("removed");
        fake.answer(EMPTY_PAGE);
        block(c.sync_library()).unwrap();

        page("replacement");
        for _ in 0..=PAGE_WAITS.len() {
            fake.fail(FailureKind::Connect);
        }
        assert!(block(c.sync_library()).is_err());
        assert_eq!(c.core.index_size().unwrap().songs, 3, "the failed walk pruned nothing");
        *fake.metered.lock() = true;
        let asked = fake.asked().len();
        assert!(!block(c.sync_due()), "a retry waits for an unmetered network");
        assert_eq!(fake.asked().len(), asked);
        *fake.metered.lock() = false;
        library_now(&fake, "newest");
        assert!(block(c.sync_due()));
        page("replacement");
        fake.answer(EMPTY_PAGE);
        block(c.sync_automatic(false)).unwrap();
        assert_eq!(c.core.index_size().unwrap().songs, 2);
        assert!(c.core.local_search("removed".into(), 10).unwrap().songs.is_empty());
        library_now(&fake, "newest");
        assert!(!block(c.sync_asked()), "a complete walk can use the server summary again");
    }

    #[test]
    fn a_move_without_a_scan_timestamp_is_found_when_refreshing_an_old_index() {
        let (c, fake) = client(NetProfile { url: "h".into(), music_folder_ids: vec!["1".into(), "2".into()], ..Default::default() });
        let page = |id: &str| {
            library_now(&fake, "newest");
            fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","type":"gonic","searchResult3":{{"song":[{{"id":"a","title":"Kept"}},{{"id":"{id}","title":"Moved"}}]}}}}}}"#));
            fake.answer(EMPTY_PAGE);
        };
        page("old");
        block(c.sync_library()).unwrap();
        library_now(&fake, "newest");
        assert!(!block(c.sync_asked()), "a recent walk still counts");

        c.core.kv_put("index.synced_at", "1");
        crate::db::kv_delete(&c.core.db.lock(), "index.state_checked_ms").unwrap();
        library_now(&fake, "newest");
        assert!(!block(c.sync_due()), "an unchanged summary still suffices in the background");
        *fake.metered.lock() = true;
        library_now(&fake, "newest");
        assert!(!block(c.sync_asked()), "no extra walk on mobile data");
        *fake.metered.lock() = false;
        library_now(&fake, "newest");
        assert!(block(c.sync_asked()));
        page("new");
        block(c.sync_automatic(false)).unwrap();
        let moved = c.core.local_search("Moved".into(), 10).unwrap().songs;
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].id, "new");
    }

    /// A page lost on its way is asked for again, a few times; what another try would not change is not.
    #[test]
    fn a_lost_page_does_not_end_the_walk() {
        let walk = |before: u32, lost: &[FailureKind]| {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            let page = |id: u32| fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","searchResult3":{{"song":[{{"id":"{id}","title":"x"}}]}}}}}}"#));
            (0..before).for_each(page);
            lost.iter().for_each(|&kind| fake.fail(kind));
            page(before);
            fake.answer(EMPTY_PAGE);
            let songs = block(c.subsonic_sync(None, &|_| ())).ok().map(|total| total.songs);
            (songs, fake.asked().len() - before as usize)
        };
        use FailureKind::*;
        assert_eq!(walk(1, &[Interrupted, Connect, Timeout]), (Some(2), 5), "a burst, then the page and the empty one");
        assert_eq!(walk(1, &[Io; 4]), (None, 4));
        assert_eq!(walk(0, &[Interrupted]), (Some(1), 3));
        assert_eq!(walk(0, &[Connect]), (None, 1), "a server that is not there is said at once");
        for kind in [Metered, Other, Tls, ProxyLogin, Cleartext] {
            assert_eq!(walk(1, &[kind]), (None, 1), "{kind:?}");
        }

        // A refused login is asked about once more, by itself; the page is not.
        for (answer, asked) in [((503, ""), 1), ((401, ""), 1), ((200, REFUSED), 2)] {
            let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
            fake.answers.lock().push_back(Ok((answer.0, answer.1.into())));
            assert!(block(c.subsonic_sync(None, &|_| ())).is_err());
            assert_eq!(fake.asked().len(), asked, "{answer:?}");
        }

        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        *fake.offline.lock() = true;
        fake.fail(Interrupted);
        assert!(block(c.subsonic_sync(None, &|_| ())).is_err());
        assert_eq!(fake.asked().len(), 1, "no network to wait for");
    }

    /// A small Navidrome: the library as it is now, answered by every endpoint a sync asks.
    mod changed {
        use std::future::Future;
        use std::sync::Arc;

        use parking_lot::Mutex;
        use serde_json::{json, Value};

        use crate::client::tests::block;
        use crate::client::{Client, NetProfile};
        use crate::transport::{Exchange, FailureKind, Network, Transport, TransportError, TransportResponse};
        use crate::{Core, ServerConfig};

        #[derive(Clone)]
        struct Album {
            id: &'static str,
            day: u32,
            by: &'static str,
            /// Each song's id, artist and composer.
            songs: Vec<(String, &'static str, &'static str)>,
        }

        fn album(id: &'static str, day: u32, by: &'static str, songs: usize) -> Album {
            Album { id, day, by, songs: (0..songs).map(|n| (format!("{id}-{n}"), by, "")).collect() }
        }

        #[derive(Clone)]
        struct Library {
            albums: Vec<Album>,
            scan: u32,
            kind: &'static str,
            /// Whether the scan counts the songs.
            counts: bool,
            /// Appended to every title: tags changed.
            tag: &'static str,
            starred: Vec<&'static str>,
            /// The songs played, once each.
            played: Vec<&'static str>,
        }

        impl Library {
            fn song(&self, a: &Album, (id, artist, composer): &(String, &str, &str)) -> Value {
                let mut song = json!({"id": id, "title": format!("{id}{}", self.tag), "album": a.id, "albumId": a.id, "artist": artist, "artistId": artist, "duration": 100});
                song["artists"] = json!([{"id": artist, "name": artist}]);
                if !composer.is_empty() {
                    song["contributors"] = json!([{"role": "composer", "artist": {"id": composer, "name": composer}}]);
                }
                if self.played.contains(&id.as_str()) {
                    song["playCount"] = 1.into();
                    song["played"] = "2026-02-01T10:00:00Z".into();
                }
                self.sealed(&mut song);
                song
            }
            fn sealed(&self, item: &mut Value) {
                if self.starred.iter().any(|id| item["id"] == *id) {
                    item["starred"] = "2026-02-01T10:00:00Z".into();
                }
            }
            /// One song was once deleted from "mid": Navidrome counts it on in the album, though not in the library.
            fn album(&self, a: &Album) -> Value {
                let plays = a.songs.iter().filter(|s| self.played.contains(&s.0.as_str())).count();
                let mut album = json!({"id": a.id, "name": a.id, "playCount": plays, "artist": a.by, "artistId": a.by, "songCount": a.songs.len() + usize::from(a.id == "mid"), "created": format!("2026-01-{:02}T10:00:00.5Z", a.day)});
                self.sealed(&mut album);
                album
            }
            fn artist(&self, id: &str) -> Value {
                let mut artist = json!({"id": id, "name": id, "coverArt": format!("ar-{id}"), "albumCount": self.albums.iter().filter(|a| a.by == id).count()});
                self.sealed(&mut artist);
                artist
            }
            fn artists(&self) -> std::collections::BTreeSet<&str> {
                self.albums.iter().flat_map(|a| a.songs.iter().flat_map(|s| [s.1, s.2]).chain([a.by])).filter(|a| !a.is_empty()).collect()
            }
            fn answer(&self, endpoint: &str, q: &std::collections::HashMap<&str, &str>) -> Value {
                let page = |v: Vec<Value>, size: &str, offset: &str| {
                    let n = |k: &str| q.get(k).and_then(|n| n.parse::<usize>().ok());
                    v.into_iter().skip(n(offset).unwrap_or(0)).take(n(size).unwrap_or(10)).collect::<Vec<_>>()
                };
                match endpoint {
                    "getScanStatus" => {
                        let songs: usize = self.albums.iter().map(|a| a.songs.len()).sum();
                        json!({"scanStatus": {"scanning": false, "count": if self.counts { songs } else { 0 }, "lastScan": format!("scan {}", self.scan)}})
                    }
                    "getAlbumList2" => {
                        let mut albums = self.albums.clone();
                        match q["type"] {
                            "newest" => albums.sort_by_key(|a| std::cmp::Reverse(a.day)),
                            _ => albums.sort_by_key(|a| a.id),
                        }
                        json!({"albumList2": {"album": page(albums.iter().map(|a| self.album(a)).collect(), "size", "offset")}})
                    }
                    "search3" => json!({"searchResult3": {
                        "artist": page(self.artists().iter().map(|a| self.artist(a)).collect(), "artistCount", "artistOffset"),
                        "album": page(self.albums.iter().map(|a| self.album(a)).collect(), "albumCount", "albumOffset"),
                        "song": page(self.albums.iter().flat_map(|a| a.songs.iter().map(|s| self.song(a, s))).collect(), "songCount", "songOffset"),
                    }}),
                    "getAlbum" => {
                        let a = self.albums.iter().find(|a| a.id == q["id"]).unwrap();
                        let mut album = self.album(a);
                        album["song"] = a.songs.iter().map(|s| self.song(a, s)).collect();
                        json!({"album": album})
                    }
                    "getStarred2" => json!({"starred2": {"song": self.albums.iter().flat_map(|a| a.songs.iter().map(|s| self.song(a, s))).filter(|s| !s["starred"].is_null()).collect::<Vec<_>>()}}),
                    "getPlaylists" => json!({"playlists": {"playlist": []}}),
                    _ => json!({}),
                }
            }
        }

        type Change = fn(&mut Library);

        struct Server {
            library: Mutex<Library>,
            asked: Mutex<Vec<String>>,
            /// Answers lost from the next request of this endpoint on.
            lost: Mutex<(&'static str, usize)>,
            /// What changes once this endpoint was answered.
            then: Mutex<Option<(&'static str, Change)>>,
            /// Never answered.
            held: Mutex<&'static str>,
        }

        #[async_trait::async_trait]
        impl Transport for Server {
            async fn get(&self, url: String, _: u32) -> Result<TransportResponse, TransportError> {
                // What was played is looked up elsewhere too.
                let Some((_, asked)) = url.split_once("/rest/") else {
                    return Err(TransportError::Failed { kind: FailureKind::NoRoute, detail: None });
                };
                let (endpoint, query) = asked.split_once('?').unwrap();
                let endpoint = endpoint.trim_end_matches(".view");
                self.asked.lock().push(if query.contains("songCount=500") { "every song" } else { endpoint }.into());
                if *self.held.lock() == endpoint {
                    std::future::pending::<()>().await;
                }
                {
                    let mut lost = self.lost.lock();
                    if lost.0 == endpoint && lost.1 > 0 {
                        lost.1 -= 1;
                        return Err(TransportError::Failed { kind: FailureKind::Interrupted, detail: None });
                    }
                }
                let mut library = self.library.lock();
                let mut answer = library.answer(endpoint, &query.split('&').filter_map(|p| p.split_once('=')).collect());
                answer["status"] = "ok".into();
                answer["type"] = library.kind.into();
                if let Some((_, change)) = self.then.lock().take_if(|(at, _)| *at == endpoint) {
                    change(&mut library);
                }
                Ok(TransportResponse { status: 200, body: json!({"subsonic-response": answer}).to_string().into_bytes(), headers: Vec::new() })
            }
            async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> {
                self.get(request.url, request.timeout_ms).await
            }
            fn address_changed(&self) {}
            fn network(&self) -> Network {
                Network::Unmetered
            }
        }

        /// A client whose index holds a library whole, and its server.
        fn synced(folders: &[&str], had: Change) -> (Arc<Client>, Arc<Server>) {
            let mut library = Library { albums: vec![album("old", 1, "ann", 10), album("mid", 2, "bob", 2), album("new", 5, "ann", 2)], scan: 1, kind: "navidrome", counts: true, tag: "", starred: vec!["mid", "bob", "old-1"], played: vec!["old-2"] };
            had(&mut library);
            let server = Arc::new(Server { library: Mutex::new(library), asked: Default::default(), lost: Default::default(), then: Default::default(), held: Default::default() });
            let core = Core::new(String::new(), "t".into(), Arc::default()).unwrap();
            core.configure(ServerConfig { url: "http://h".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
            let c = Client::new(core, server.clone(), Default::default());
            c.set_profile(NetProfile { url: "http://h".into(), music_folder_ids: folders.iter().map(|f| f.to_string()).collect(), ..Default::default() });
            block(c.sync_library()).unwrap();
            (c, server)
        }

        impl Server {
            /// Whether the songs of the whole library were read.
            fn walked(&self) -> bool {
                self.asked.lock().iter().any(|a| a == "every song")
            }
        }

        fn changes(server: &Server, change: Change) {
            let mut library = server.library.lock();
            library.scan += 1;
            change(&mut library);
        }

        /// Looks whether a sync is due, as an app coming to the front an hour later, and syncs; whether it
        /// read the whole library, None where none was due.
        fn look(c: &Client, server: &Server, asked: bool) -> Option<bool> {
            crate::db::kv_delete(&c.core.db.lock(), "index.state_checked_ms").unwrap();
            server.asked.lock().clear();
            let due = if asked { block(c.sync_asked()) } else { block(c.sync_due()) };
            due.then(|| {
                block(c.sync_automatic(false)).unwrap();
                server.walked()
            })
        }

        /// Every index row with all its columns but the row's number, and what of it can be searched.
        fn rows(c: &Client) -> Vec<String> {
            let db = c.core.db.lock();
            let mut st = db.prepare("SELECT i.*, (SELECT count(*) FROM fts WHERE fts.rowid=i.rowid AND fts MATCH 'x* OR a* OR n*') AS found FROM items i").unwrap();
            let columns: Vec<usize> = (0..st.column_count()).filter(|&k| st.column_name(k).unwrap() != "rowid").collect();
            let mut rows: Vec<String> = st.query_map([], |r| Ok(columns.iter().map(|&k| format!("{:?}|", r.get::<_, rusqlite::types::Value>(k).unwrap())).collect())).unwrap().map(Result::unwrap).collect();
            rows.sort();
            rows
        }

        const NOTHING: Change = |_| ();

        #[test]
        fn unchanged_albums_on_a_page_add_no_sql_statements() {
            use rusqlite::trace::{TraceEvent, TraceEventCodes};
            use std::sync::atomic::{AtomicUsize, Ordering};
            static STATEMENTS: AtomicUsize = AtomicUsize::new(0);

            let statements = |had: Change| {
                let (c, server) = synced(&[], had);
                changes(&server, |l| l.albums.push(album("next", 6, "ann", 4)));
                STATEMENTS.store(0, Ordering::Relaxed);
                c.core.db.lock().trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(|event: TraceEvent| {
                    if matches!(event, TraceEvent::Stmt(_, sql) if sql.starts_with("SELECT") && sql.contains("FROM items")) {
                        STATEMENTS.fetch_add(1, Ordering::Relaxed);
                    }
                })).unwrap();
                assert_eq!(look(&c, &server, false), Some(false));
                c.core.db.lock().trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent)>).unwrap();
                let count = STATEMENTS.load(Ordering::Relaxed);
                let refreshed = rows(&c);
                block(c.sync_library()).unwrap();
                assert_eq!(refreshed, rows(&c));
                count
            };
            let few = statements(NOTHING);
            assert!(few > 0);
            let many = statements(|l| l.albums.extend("a b c d e f g h i j".split(' ').map(|id| album(id, 3, "ann", 10))));
            assert_eq!(many, few);
        }

        /// After each change the index is what a full read makes of it, and only what adds up is read by itself.
        #[test]
        fn a_sync_of_what_changed_leaves_the_index_as_a_full_one() {
            let one: Change = |l| l.albums.push(album("next", 6, "ann", 4));
            // What changed, the change, and whether the whole library is read.
            let cases: &[(&str, Change, bool)] = &[
                ("an album by someone known", one, false),
                ("one by someone new", |l| l.albums.push(album("next", 6, "cat", 4)), false),
                ("two", |l| l.albums.splice(1..1, [album("later", 8, "bob", 1), album("next", 6, "cat", 4)]).for_each(drop), false),
                ("a compilation and a composer", |l| {
                    let songs = vec![("c1".into(), "ann", ""), ("c2".into(), "dan", "eve"), ("c3".into(), "fay", "bob")];
                    l.albums.push(Album { id: "mix", day: 6, by: "various", songs });
                }, false),
                ("one with older files, dated before the newest", |l| l.albums.push(album("moved", 1, "ann", 4)), false),
                ("added in the same moment as the newest", |l| l.albums.insert(0, album("next", 5, "ann", 4)), false),
                ("songs in an old album and a new one", |l| {
                    l.albums[0].songs.push(("old-90".into(), "ann", ""));
                    l.albums.push(album("next", 6, "ann", 4));
                }, false),
                ("hearts put on", |l| { l.starred.extend(["new-0", "new", "ann"]); l.albums.push(album("next", 6, "ann", 4)) }, false),
                ("hearts taken off", |l| { l.starred.clear(); l.albums.push(album("next", 6, "ann", 4)) }, false),
                ("songs played elsewhere", |l| { l.played.extend(["old-3", "new-1"]); l.albums.push(album("next", 6, "ann", 4)) }, false),
                ("an album renamed as another came", |l| { l.albums[1].id = "renamed"; l.albums.push(album("next", 6, "ann", 4)) }, true),
                ("one removed", |l| drop(l.albums.remove(1)), true),
                ("one swapped for one as long", |l| l.albums[1] = album("next", 6, "bob", 2), true),
                ("one swapped behind a new one", |l| { l.albums[1] = album("moved", 1, "bob", 2); l.albums.push(album("next", 6, "ann", 4)) }, true),
                ("a song swapped for another", |l| { l.albums[1].songs[0].0 = "mid-90".into(); l.played.push("mid-90"); l.albums.push(album("next", 6, "ann", 4)) }, true),
                ("an artist gone", |l| { l.albums[1].by = "ann"; l.albums[1].songs.iter_mut().for_each(|s| s.1 = "ann"); l.albums.push(album("next", 6, "ann", 4)) }, true),
                ("more than half of a walk", |l| l.albums.extend("a b c d e f g h i j k l m n o p".split(' ').map(|id| album(id, 9, "ann", 1))), true),
            ];
            for (what, change, whole) in cases {
                let ((c, server), (full, full_server)) = (synced(&[], NOTHING), synced(&[], NOTHING));
                changes(&server, *change);
                changes(&full_server, *change);
                assert_eq!(look(&c, &server, false), Some(*whole), "{what}");
                full_server.asked.lock().clear();
                block(full.sync_library()).unwrap();
                assert!(full_server.walked());
                assert_eq!(rows(&c), rows(&full), "{what}");
                assert_eq!(look(&c, &server, false), None, "nothing more to read: {what}");
            }

            // Servers and profiles that cannot tell.
            let had: &[(&str, &[&str], Change)] = &[("music folders", &["1"], NOTHING), ("gonic", &[], |l| l.kind = "gonic"), ("no count", &[], |l| l.counts = false)];
            for (what, folders, had) in had {
                let (c, server) = synced(folders, *had);
                changes(&server, one);
                assert_eq!(look(&c, &server, false), Some(true), "{what}");
            }
            let (c, server) = synced(&[], NOTHING);
            one(&mut server.library.lock());
            assert_eq!(look(&c, &server, false), Some(true), "the scan did not move");
        }

        /// What only a song's record shows waits for the daily full read, which reading what changed does not
        /// put off; the user asking for what is new does not wait.
        #[test]
        fn reading_what_changed_puts_no_full_read_off() {
            let tagged: Change = |l| {
                l.tag = " again";
                l.albums.push(album("next", 6, "ann", 4));
            };
            // By the first song of each album.
            let retagged = |c: &Client| rows(c).iter().filter(|r| r.contains("-0 again")).count();
            let (c, server) = synced(&[], NOTHING);
            changes(&server, tagged);
            assert_eq!(look(&c, &server, true), Some(true), "a pull finds the titles at once");

            let (c, server) = synced(&[], NOTHING);
            changes(&server, tagged);
            assert_eq!(look(&c, &server, false), Some(false));
            assert_eq!(retagged(&c), 2, "the new album, and the one that counts a deleted song");
            // No scan since, and a day after the last full read.
            let day = |ms: i64| c.core.kv_put("index.synced_at", &(crate::db::now_ms() - ms).to_string());
            day(23 * 3_600_000);
            assert_eq!(look(&c, &server, false), None);
            day(24 * 3_600_000);
            assert_eq!(look(&c, &server, false), Some(true));
            assert_eq!(retagged(&c), 4);
            // Another album as the full read is due.
            day(24 * 3_600_000);
            changes(&server, |l| l.albums.push(album("last", 9, "ann", 1)));
            assert_eq!(look(&c, &server, false), Some(true));

            changes(&server, |l| l.albums.push(album("more", 10, "ann", 1)));
            assert_eq!(look(&c, &server, false), Some(false));
            assert_eq!(look(&c, &server, true), Some(true), "a pull after it");
            changes(&server, |l| l.albums.push(album("most", 11, "ann", 1)));
            c.core.session.error(crate::model::PlaybackError::Source, false, false);
            assert_eq!(look(&c, &server, false), Some(true), "a song would not play");
        }

        /// More albums played than there is room to read are read with the next syncs; they force no full one.
        #[test]
        fn plays_that_wait_are_read_later() {
            let (c, server) = synced(&[], |l| l.albums.extend("a b c d e f g h i j".split(' ').map(|id| album(id, 3, "ann", 1))));
            changes(&server, |l| {
                l.played.extend(["a-0", "b-0", "c-0", "d-0", "e-0", "f-0", "g-0", "h-0", "i-0", "j-0", "new-0", "mid-0"]);
                l.albums.push(album("next", 6, "ann", 1));
            });
            assert_eq!(look(&c, &server, false), Some(false));
            let played = || rows(&c).iter().filter(|r| r.contains("2026-02-01")).count();
            let first = played();
            assert!((2..13).contains(&first), "{first}");
            changes(&server, |l| l.albums.push(album("last", 7, "ann", 1)));
            assert_eq!(look(&c, &server, false), Some(false));
            assert_eq!(played(), 13);
        }

        /// A read of what changed that was cut short or overtaken leaves nothing half read.
        #[test]
        fn what_changed_is_read_whole_or_not_at_all() {
            let one: Change = |l| l.albums.push(album("next", 6, "cat", 4));
            for endpoint in ["search3", "getStarred2", "getAlbum"] {
                for (lost, whole) in [(2, false), (3, true)] {
                    let (c, server) = synced(&[], NOTHING);
                    changes(&server, one);
                    *server.lost.lock() = (endpoint, lost);
                    assert_eq!(look(&c, &server, false), Some(whole), "{lost} answers of {endpoint} lost");
                }

                // The app is closed meanwhile.
                let (c, server) = synced(&[], NOTHING);
                let before = rows(&c);
                changes(&server, one);
                assert!(block(c.sync_due()));
                *server.held.lock() = endpoint;
                {
                    let mut sync = std::pin::pin!(c.sync_automatic(false));
                    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                    assert!(sync.as_mut().poll(&mut cx).is_pending());
                }
                assert_eq!(rows(&c), before, "{endpoint}");
                *server.held.lock() = "";
                assert_eq!(look(&c, &server, false), Some(false), "{endpoint}");
            }

            // The library changes again during the read.
            let more: Change = |l| l.albums[3].songs.push(("next-90".into(), "ann", ""));
            let another: Change = |l| l.albums.push(album("last", 7, "ann", 1));
            let gone: Change = |l| drop(l.albums.remove(1));
            for (at, change) in [("getScanStatus", another), ("getScanStatus", gone), ("search3", more), ("getStarred2", more), ("search3", another), ("getAlbum", gone)] {
                let (c, server) = synced(&[], NOTHING);
                changes(&server, one);
                assert!(block(c.sync_due()));
                *server.then.lock() = Some((at, change));
                block(c.sync_automatic(false)).unwrap();
                changes(&server, NOTHING);
                look(&c, &server, false);
                let (full, full_server) = synced(&[], NOTHING);
                *full_server.library.lock() = server.library.lock().clone();
                block(full.sync_library()).unwrap();
                assert_eq!(rows(&c), rows(&full), "after {at}, and another look");
            }
        }

        /// Pages opened while it reads put rows of their own into the index.
        #[test]
        fn a_page_opened_before_does_not_hold_it_up() {
            let (c, server) = synced(&[], NOTHING);
            changes(&server, |l| l.albums.push(album("next", 6, "cat", 4)));
            block(c.read_now(crate::cache_policy::Read::AlbumById { id: "next".into() })).unwrap();
            assert_eq!(look(&c, &server, false), Some(false));
        }

        /// A list of albums, as Home reads, brings their new records and none of their songs: those are still read.
        #[test]
        fn a_list_of_albums_read_before_hides_none_of_their_songs() {
            let cases: [(&str, Change, bool); 2] = [
                ("a new album", |l| l.albums.push(album("next", 6, "cat", 4)), false),
                // As many songs as before the one that is gone, so the count alone does not tell.
                ("a song more in one, one less in another", |l| {
                    l.albums[0].songs.push(("old-90".into(), "ann", ""));
                    l.albums[2].songs.pop();
                    l.albums.push(album("next", 6, "ann", 4));
                }, true),
            ];
            for (what, change, whole) in cases {
                let ((c, server), (full, full_server)) = (synced(&[], NOTHING), synced(&[], NOTHING));
                changes(&server, change);
                changes(&full_server, change);
                let kind = crate::browse::AlbumSort::Newest;
                block(c.read_now(crate::cache_policy::Read::AlbumList { kind, size: 20, offset: 0, genre: None })).unwrap();
                assert_eq!(look(&c, &server, false), Some(whole), "{what}");
                block(full.sync_library()).unwrap();
                assert_eq!(rows(&c), rows(&full), "{what}");
            }
        }

        /// Each server of a group is judged by its own index: one gained an album, the other lost one.
        #[test]
        fn a_groups_servers_are_read_each_as_it_changed() {
            use crate::settings::{SavedServer, ServerKind};
            let dir = nori_testdir::TempDir::new("sync-changed-group");
            let db = dir.join("nori.db").to_string_lossy().into_owned();
            let core = Core::new(db.clone(), "g".into(), Arc::default()).unwrap();
            core.configure_profile(SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["a".into(), "b".into()], ..Default::default() }).unwrap();
            let servers = ["a", "b"].map(|id| {
                let server = synced(&[], NOTHING).1;
                let saved = SavedServer { id: id.into(), url: format!("http://{id}"), user: "u".into(), password: "p".into(), ..Default::default() };
                core.clone().open_source(db.clone(), saved, server.clone(), crate::covers::CoverNet::new()).unwrap();
                server
            });
            let g = Client::new(core, servers[0].clone(), Default::default());
            block(g.sync_library()).unwrap();
            let look = |changed: [Change; 2]| {
                for (id, (server, change)) in ["a", "b"].iter().zip(servers.iter().zip(changed)) {
                    changes(server, change);
                    server.asked.lock().clear();
                    crate::db::kv_delete(&g.core.source(id).unwrap().core.db.lock(), "index.state_checked_ms").unwrap();
                }
                assert!(block(g.sync_due()));
                let stats = block(g.sync_automatic(false)).unwrap();
                (servers.each_ref().map(|s| s.walked()), stats.songs)
            };
            let one: Change = |l| l.albums.push(album("next", 6, "cat", 4));
            assert_eq!(look([one, NOTHING]), ([false, false], 32));
            assert_eq!(look([NOTHING, one]), ([false, false], 36));
            assert_eq!(look([|l| l.albums.push(album("last", 7, "ann", 1)), |l| drop(l.albums.remove(1))]), ([false, true], 35));
            // As two profiles of their own would have it.
            for (id, server) in ["a", "b"].iter().zip(&servers) {
                let (full, full_server) = synced(&[], NOTHING);
                *full_server.library.lock() = server.library.lock().clone();
                block(full.sync_library()).unwrap();
                let of = |rows: Vec<String>, server: &str| rows.into_iter().filter(|r| r.contains(&format!("Text({server:?})"))).map(|r| r.replacen(&format!("Text({server:?})"), "", 1)).collect::<Vec<_>>();
                assert_eq!(of(rows(&g), id), of(rows(&full), "t"), "{id}");
            }
        }
    }

    #[test]
    fn sync_pages_until_empty() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        library_now(&fake, "al1");
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"artist":[{"id":"ar1","name":"A"}],
            "album":[{"id":"al1","name":"B"},{"id":"al2","name":"C"}],"song":[{"id":"s1","title":"x"},{"id":"s2","title":"y"},{"id":"s3","title":"z"}]}}}"#);
        fake.answer(EMPTY_PAGE);
        let total = block(c.sync_library()).unwrap();
        assert_eq!((total.artists, total.albums, total.songs), (1, 2, 3));
        // The pages; the playlists kept after them are another test's.
        let asked: Vec<String> = fake.asked()[2..].iter().filter(|u| !u.contains("getPlaylist")).cloned().collect();
        assert!(asked[0].ends_with("&query=&songCount=500&songOffset=0&albumCount=500&albumOffset=0&artistCount=500&artistOffset=0"), "{}", asked[0]);
        assert!(asked[1].contains("&songOffset=500&"), "{}", asked[1]);
        assert!(asked[2].contains("getAlbumList2") && asked[2].contains("&offset=1"), "whether its list ends there too: {}", asked[2]);
        assert_eq!(asked.len(), 3);
    }

    /// The index lists the albums of the music folders it was filled from alone: with others picked the
    /// server is asked, and the library read again.
    #[test]
    fn the_index_does_not_list_other_music_folders() {
        let folders = |ids: &[&str]| NetProfile { url: "h".into(), music_folder_ids: ids.iter().map(|id| id.to_string()).collect(), ..Default::default() };
        let (c, fake) = client(folders(&["2", "1"]));
        library_now(&fake, "al1");
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"album":[{"id":"al1","name":"B"}],"song":[{"id":"s1","title":"x","albumId":"al1"}]}}}"#);
        fake.answer(EMPTY_PAGE);
        fake.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"al1","name":"B"}]}}}"#);
        block(c.sync_library()).unwrap();
        let listed = || c.read_stored(crate::cache_policy::Read::AlbumList { kind: browse::AlbumSort::ByName, size: 50, offset: 0, genre: None }).unwrap().fresh;
        assert!(listed());
        c.set_profile(folders(&["1", "2"]));
        assert!(listed(), "the same folders");
        c.set_profile(folders(&["1"]));
        assert!(!listed());
        library_now(&fake, "al1");
        assert!(block(c.sync_due()), "nothing changed on the server, but what the index is of did");
    }

    #[test]
    fn changing_music_folders_during_a_sync_reads_the_new_selection_from_the_start() {
        use std::future::Future;

        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{}}}"#);
        fake.route("getScanStatus", r#"{"subsonic-response":{"status":"ok","scanStatus":{"scanning":false,"count":2}}}"#);
        fake.route("getAlbumList2", r#"{"subsonic-response":{"status":"ok","albumList2":{}}}"#);
        fake.route("songOffset=500", EMPTY_PAGE);
        let selected = NetProfile { url: "h".into(), music_folder_ids: vec!["2".into()], ..Default::default() };
        let page = r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"b","title":"B"}]}}}"#;
        fake.route("musicFolderId=2", page);
        fake.route("search3", r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"a","title":"A"},{"id":"b","title":"B"}]}}}"#);
        *fake.held_route.lock() = Some("search3".into());
        let mut sync = std::pin::pin!(c.sync_library());
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(sync.as_mut().poll(&mut cx).is_pending());
        c.set_profile(selected.clone());
        assert!(!block(c.sync_due()), "do not start a parallel sync");
        fake.release();
        assert_eq!(block(sync).unwrap().songs, 1);
        assert_eq!(c.core.index_size().unwrap().songs, 1);
        assert!(c.index_current());

        // Switch to all folders while playlists are loading, then back before the last page.
        // A failed retry must not leave the first page of another library in a current index.
        *fake.held_route.lock() = Some("getPlaylists".into());
        let mut sync = std::pin::pin!(c.sync_library());
        assert!(sync.as_mut().poll(&mut cx).is_pending());
        c.set_profile(NetProfile { url: "h".into(), ..Default::default() });
        fake.release();
        *fake.held_route.lock() = Some("songOffset=500".into());
        assert!(sync.as_mut().poll(&mut cx).is_pending());
        assert!(fake.asked().last().unwrap().contains("songOffset=500"));
        c.set_profile(selected);
        fake.unroute("musicFolderId=2");
        fake.unroute("search3");
        fake.release();
        assert!(block(sync).is_err());
        assert!(!c.index_current());
        assert!(block(c.sync_due()), "retry the incomplete index even with an unchanged server scan");
        fake.route("musicFolderId=2", page);
        assert_eq!(block(c.sync_automatic(false)).unwrap().songs, 1);
        assert_eq!(c.core.index_size().unwrap().songs, 1);
        assert!(c.index_current());
    }

    /// A sync says how many songs it listed of those the server said it has, page by page; of none where
    /// the server said no count, or it reads only some of the server's music folders.
    #[test]
    fn a_sync_says_how_many_songs_it_listed() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let page = |ids: &[&str]| {
            let songs: Vec<String> = ids.iter().map(|id| format!(r#"{{"id":"{id}","title":"{id}"}}"#)).collect();
            format!(r#"{{"subsonic-response":{{"status":"ok","searchResult3":{{"song":[{}]}}}}}}"#, songs.join(","))
        };
        let said = |songs| {
            let heard = parking_lot::Mutex::new(Vec::new());
            fake.answer(&page(&["a", "b"]));
            fake.answer(EMPTY_PAGE);
            block(c.subsonic_sync(songs, &|p| heard.lock().push(p.map(|p| (p.read, p.of, p.unit))))).unwrap();
            heard.into_inner()
        };
        assert_eq!(said(Some(3)), [Some((0, Some(3), SyncUnit::Songs)), Some((2, Some(3), SyncUnit::Songs))]);
        assert_eq!(said(Some(1)), [Some((0, Some(1), SyncUnit::Songs)), Some((1, Some(1), SyncUnit::Songs))], "never more than the server said");
        assert_eq!(said(None), [Some((0, None, SyncUnit::Songs)), Some((2, None, SyncUnit::Songs))]);
        c.set_profile(NetProfile { url: "h".into(), music_folder_ids: vec!["1".into()], ..Default::default() });
        assert_eq!(said(Some(3)), [Some((0, None, SyncUnit::Songs)), Some((2, None, SyncUnit::Songs))], "the server's count is of all its folders");
    }

    #[test]
    fn sync_ends_at_a_page_with_nothing_new() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        library_now(&fake, "al1");
        fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"a","title":"x"},{"id":"b","title":"y"}]}}}"#);
        fake.answer(EMPTY_PAGE);
        block(c.sync_library()).unwrap();
        // The server now ignores the offset: its first page again and again. What it no longer lists is
        // unknown, so nothing is dropped.
        library_now(&fake, "al1");
        for _ in 0..3 {
            fake.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"a","title":"x"}]}}}"#);
        }
        let pages = || fake.asked().iter().filter(|u| !u.contains("getPlaylist")).count();
        let asked = pages();
        block(c.sync_library()).unwrap();
        assert_eq!(pages() - asked, 4, "the library's state, then two pages");
        assert_eq!(c.core.index_size().unwrap().songs, 2);
    }
}
