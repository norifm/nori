//! A Subsonic server's profile (Navidrome, octo-fiesta): each read as an endpoint and its answer as a
//! page (reads.rs, wire.rs), kept raw and read again; the server's addresses, signing, writes and their
//! offline queue, and the library walk (server.rs); its stream and cover URLs.

pub(crate) mod lockout;
mod native;
mod reads;
pub(crate) mod rows;
pub(crate) mod server;
mod sharing;
pub(crate) mod wire;

use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

use super::{Answer, FieldSpec, FormField, Provider, ProviderInfo, SignInCopy};
use crate::browse::{profile_rules, AlbumSort, ProfileRules};
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult, Write};
use crate::settings::{SavedServer, ServerKind};
use crate::stream::{Stream, StreamQuality};
use crate::transport::{NetError, Transport};
use crate::Core;
use crate::providers::local::SyncProgress;

pub use server::login_check;
pub(crate) use server::{own_cover_url, own_stream_url};
pub use sharing::ShareError;
pub(crate) use sharing::{Navidrome, Share};

/// The Subsonic error for an item the server does not have.
const NOT_FOUND: i32 = 70;

#[derive(Default)]
pub(crate) struct Subsonic {
    stock_octo_previews: AtomicBool,
    /// How many songs the server last said it has ([`Provider::library_state`]).
    songs: parking_lot::Mutex<Option<u32>>,
    /// How far the sync running is; None while none runs.
    progress: parking_lot::Mutex<Option<SyncProgress>>,
}

#[async_trait::async_trait]
impl Provider for Subsonic {
    fn info(&self) -> ProviderInfo {
        use FormField::*;
        let field = |what, advanced| FieldSpec { what, advanced };
        let fields = vec![
            field(Address, false),
            field(User, false),
            field(Password, false),
            field(Name, true),
            field(SecondAddress, true),
            field(ApiKey, true),
            field(LegacyAuth, true),
            field(JamUser, true),
            field(JamPassword, true),
            field(SelfSigned, true),
            field(ClientCert, true),
            field(WifiOnly, true),
            field(Headers, true),
            super::PROXY_FIELD,
        ];
        ProviderInfo { kind: ServerKind::Subsonic, fields, sign_in: Vec::new(), identities: None, sign_in_copy: SignInCopy::Copied }
    }

    fn ready(&self, p: &SavedServer) -> bool {
        !p.url.trim().is_empty() && (!p.user.trim().is_empty() || !p.api_key.trim().is_empty())
    }

    /// Signs in at the address, else the second one; a server without token auth is signed in to with legacy
    /// auth, which the profile then keeps. A key given without a user keeps the user the server says
    /// it is: what tells the account's own playlists from others'.
    async fn check(&self, transport: Arc<dyn Transport>, p: SavedServer) -> NetResult<SavedServer> {
        let config = crate::server_config(&p);
        let legacy = login_check(transport.clone(), config.clone(), p.alt_url.clone()).await?;
        let user = match p.user.trim().is_empty() {
            true => server::key_owner(&*transport, &config, &p.alt_url).await.unwrap_or_default(),
            false => p.user.clone(),
        };
        Ok(SavedServer { legacy_auth: legacy || p.legacy_auth, user, ..p })
    }

    fn rules(&self, _: &SavedServer, guest: bool) -> ProfileRules {
        profile_rules(guest)
    }

    fn configure(&self, core: &Core, profile: &SavedServer) -> nori_model::Result<()> {
        let stock = profile.headers.iter().any(|(name, value)| name.eq_ignore_ascii_case("X-Nori-Search") && value == "octo-ytmusic");
        self.stock_octo_previews.store(stock, Ordering::Relaxed);
        core.configure(crate::server_config(profile)).map(drop)
    }

    /// `getStarred2` lists them all.
    fn lists_all_favorites(&self) -> bool {
        true
    }

    fn reports_skips(&self) -> bool {
        true
    }

    fn subsonic_api(&self) -> bool {
        true
    }

    fn holds(&self) -> nori_library::merged::SourceKind {
        nori_library::merged::SourceKind::Library
    }

    /// The server's answer, kept raw; a server has no home feed.
    async fn read(&self, client: &Client, read: Read) -> NetResult<Option<Answer>> {
        let Some((endpoint, params)) = reads::request(&read) else { return Ok(None) };
        let raw = client.fetch(endpoint, params).await?;
        // The cache parses raw answers, including the server info. Only radio needs
        // the rows here too, to fetch missing logos before the page is shown.
        if matches!(read, Read::RadioList) {
            if let Ok(Page::Stations { v }) = reads::page(client, &read, &raw) {
                client.find_logos(&v).await;
            }
        }
        Ok(Some(Answer::Raw(raw)))
    }

    /// Stock octo-fiesta forwards only the search text to SquidWTF. A tagged request
    /// has a separate cache key. The ordinary search wins ties and never waits for it.
    async fn read_in_parts(&self, client: &Client, read: Read, parts: crate::cache_policy::Parts) -> NetResult<Option<Answer>> {
        use futures_util::future::{select, Either};
        let Read::Search { query, songs, albums, artists } = &read else { return self.read(client, read).await };
        if !self.stock_octo_previews.load(Ordering::Relaxed) || query.trim().is_empty() {
            return self.read(client, read).await;
        }
        let early = Read::Search {
            query: format!("nori-preview:{query}"), songs: (*songs).min(5), albums: (*albums).min(5), artists: (*artists).min(5),
        };
        let preview = async move {
            if let Ok(Some(Answer::Raw(body))) = self.read(client, early.clone()).await {
                if let Ok(page) = self.parse(client, &early, &body) {
                    let _ = parts.unbounded_send(page);
                }
            }
        };
        match select(self.read(client, read), std::pin::pin!(preview)).await {
            Either::Left((answer, _)) => answer,
            Either::Right(((), full)) => full.await,
        }
    }

    fn parse(&self, client: &Client, read: &Read, raw: &[u8]) -> NetResult<Page> {
        Ok(match reads::page(client, read, raw)? {
            Page::Stations { v } => Page::Stations { v: client.core.with_logos(v) },
            // The server orders by the year of this release: a reissue would lead, and hold back what follows
            // it where sources merge. What is not out yet goes last, as a page left short would end the list.
            Page::Albums { mut v } if matches!(read, Read::AlbumList { kind: AlbumSort::NewReleases, .. }) => {
                let today = crate::cache_policy::today_number();
                v.sort_by_cached_key(|a| {
                    let day = a.released_day();
                    (day > today, std::cmp::Reverse((day, a.created.clone())))
                });
                Page::Albums { v }
            }
            page => page,
        })
    }

    fn scope(&self, client: &Client, read: &Read) -> String {
        reads::scope(client, read)
    }

    fn gone(&self, e: &NetError) -> bool {
        matches!(e, NetError::Api { code: NOT_FOUND, .. })
    }

    async fn write(&self, client: &Client, w: Write) -> NetResult<()> {
        client.subsonic_write(w).await
    }

    fn takes_playlist_covers(&self, client: &Client) -> bool {
        client.takes_playlist_covers()
    }

    async fn upload_playlist_cover(&self, client: &Client, id: &str, png: &[u8]) -> NetResult<()> {
        client.upload_playlist_cover(id, png).await
    }

    async fn sync(&self, client: &Client) -> NetResult<crate::IngestStats> {
        let songs = *self.songs.lock();
        let synced = client.subsonic_sync(songs, &|p| *self.progress.lock() = p).await;
        *self.progress.lock() = None;
        synced
    }

    async fn sync_changed(&self, client: &Client, holds: &str) -> NetResult<bool> {
        client.subsonic_sync_changed(holds).await
    }

    fn sync_progress(&self) -> Option<SyncProgress> {
        *self.progress.lock()
    }

    async fn library_state(&self, client: &Client) -> NetResult<Option<crate::providers::LibraryState>> {
        let (state, songs) = client.subsonic_library_state().await?;
        *self.songs.lock() = songs;
        Ok(Some(state))
    }

    fn stream(&self, client: &Client, id: String, q: StreamQuality) -> Stream {
        Stream { quality: format!("{}{}", q.bit_rate, q.format), url: client.core.stream_url(id, q.bit_rate, q.format) }
    }

    fn cover_address(&self, core: &Core, cover: &str, size: u32) -> String {
        let mut out = String::new();
        crate::covers::cover_url_into(&mut out, &core.url_prefix("getCoverArt"), cover, size as i32);
        out
    }

    fn cover_prefix(&self, core: &Core) -> Option<String> {
        Some(core.url_prefix("getCoverArt"))
    }
}

impl Client {
    /// A legacy file must still start promptly when the metadata server is unavailable.
    pub(crate) async fn original_for_playback(&self, id: &str) -> Option<crate::Song> {
        let read = Read::SongById { id: id.into() };
        let (endpoint, params) = reads::request(&read)?;
        let url = self.core.server.read().url(endpoint, &params);
        let raw = crate::transport::get(&*self.transport, url, 1_000).await.ok()?;
        match reads::page(self, &read, &raw).ok()? {
            Page::OneSong { v: Some(song) } if song.id == id => Some(song),
            _ => None,
        }
    }
}
