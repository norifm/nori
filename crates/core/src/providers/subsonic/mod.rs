//! A Subsonic server's profile (Navidrome, octo-fiesta): each read as an endpoint and its answer as a
//! page (reads.rs, wire.rs), kept raw and read again; the server's addresses, signing, writes and their
//! offline queue, and the library walk (server.rs); its stream and cover URLs.

mod native;
mod reads;
mod server;
pub(crate) mod wire;

use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

use super::local::SongFile;
use super::{Answer, FieldSpec, FormField, Provider, ProviderInfo};
use crate::browse::{profile_rules, ProfileRules};
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult, Write};
use crate::copies::Copies;
use crate::settings::{SavedServer, ServerKind};
use crate::stream::{Stream, StreamQuality};
use crate::transport::{NetError, Transport};
use crate::Core;

pub use server::login_check;

/// The Subsonic error for an item the server does not have.
const NOT_FOUND: i32 = 70;

#[derive(Default)]
pub(crate) struct Subsonic {
    stock_octo_previews: AtomicBool,
    copies: Copies,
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
            field(LocalCopy, true),
            field(ApiKey, true),
            field(LegacyAuth, true),
            field(SelfSigned, true),
            field(ClientCert, true),
            field(WifiOnly, true),
            field(Headers, true),
        ];
        let fields = fields.into_iter().chain([super::PROXY_FIELD]).collect();
        ProviderInfo { kind: ServerKind::Subsonic, fields, sign_in: Vec::new(), identities: None }
    }

    fn ready(&self, p: &SavedServer) -> bool {
        !p.url.trim().is_empty() && (!p.user.trim().is_empty() || !p.api_key.trim().is_empty())
    }

    /// Pings the address, else the second one; a server without token auth is signed in to with legacy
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
        core.configure(crate::server_config(profile))?;
        self.copies.configure(core, profile.folders.clone())
    }

    /// `getStarred2` lists them all.
    fn lists_all_favorites(&self) -> bool {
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
        let Some((endpoint, params, _)) = reads::request(&read) else { return Ok(None) };
        Ok(Some(Answer::Raw(client.fetch(endpoint, params).await?)))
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
        reads::page(client, read, raw)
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

    /// The server's library, then its local copy matched to it anew.
    async fn sync(&self, client: &Client) -> NetResult<crate::IngestStats> {
        let synced = client.subsonic_sync().await?;
        let found = self.copies.scan(&client.core, &|| {}).unwrap_or_else(|e| {
            crate::alog::info(&format!("local copy: the scan failed: {e}"));
            None
        });
        let copy = found.unwrap_or_default();
        Ok(crate::IngestStats { copies: copy.copies, strays: copy.strays, copy_of_songs: copy.copy_of_songs, copy_files: copy.copy_files, ..synced })
    }

    async fn library_state(&self, client: &Client) -> NetResult<Option<crate::providers::LibraryState>> {
        client.subsonic_library_state().await.map(Some)
    }

    /// Its file in the local copy, where the last scan found one.
    fn file(&self, client: &Client, id: &str) -> Option<SongFile> {
        self.copies.file(&client.core, id)
    }

    fn copies(&self) -> Option<&Copies> {
        Some(&self.copies)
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
