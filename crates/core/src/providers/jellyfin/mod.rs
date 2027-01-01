//! A Jellyfin music library. Each device signs in once and keeps only its own session.

mod auth;
mod library;
mod writes;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use futures_util::lock::Mutex;
use parking_lot::RwLock;

use super::{code, local::SyncProgress, subsonic::server::PendingParams, AccountState, Answer, FieldSpec, FormField, LibraryState, Provider, ProviderInfo, SignIn, SignInCopy};
use crate::browse::{profile_rules, LibrarySection, ProfileRules};
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult, Starrable, Write};
use crate::settings::{SavedServer, ServerKind};
use crate::stream::{Stream, StreamQuality};
use crate::transport::{NetError, Transport};
use crate::{Core, ServerInfo};

pub(super) use auth::{base, first_answers};
use auth::{segment, Login};

pub(super) const CHANGE: &str = "jellyfin:change";

/// A Jam guest can only play with its own saved, playback-enabled session.
pub(crate) fn own_stream_url(profile: &SavedServer, id: &str, bit_rate: u32) -> Option<String> {
    own_stream_at(profile, id, bit_rate, false)
}

pub(crate) fn own_stream_at(profile: &SavedServer, id: &str, bit_rate: u32, alternate: bool) -> Option<String> {
    let session = auth::saved(profile).filter(|s| s.playback)?;
    let base = if alternate { &session.alt } else { &session.base };
    if base.is_empty() { return None }
    Some(audio_url(&session, base, id, StreamQuality { bit_rate, format: String::new() }).url)
}

fn audio_url(s: &auth::Session, base: &str, id: &str, q: StreamQuality) -> Stream {
    let mut url = format!("{base}/Audio/{}/stream", segment(id));
    let quality = if q.bit_rate == 0 || !s.transcode {
        url.push_str("?static=true");
        "0".into()
    } else {
        let codec = if q.format == "mp3" { "mp3" } else { "opus" };
        let bps = q.bit_rate.saturating_mul(1000);
        url.push_str(&format!(".{codec}?audioCodec={codec}&audioBitRate={bps}&enableAutoStreamCopy=false"));
        format!("{}{codec}", q.bit_rate)
    };
    url.push_str("&apiKey=");
    crate::api::encode(&mut url, &s.token);
    Stream { url, quality }
}

pub(super) fn media_key(profile: &SavedServer) -> String {
    auth::saved(profile).map(|s| s.token).unwrap_or_default()
}

pub(super) fn profile_account(profile: &SavedServer) -> Option<String> {
    auth::saved(profile).map(|s| s.account())
}

pub(super) fn check_account(settings: &crate::settings_store::Settings, profile: &SavedServer) -> NetResult<()> {
    // A Quick Connect draft has no session. Its approval is checked when the code is redeemed.
    if let Some(session) = auth::saved(profile) {
        auth::check_account(&session, settings, &profile.id)?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Jellyfin {
    login: RwLock<Login>,
    progress: parking_lot::Mutex<Option<SyncProgress>>,
    views: Mutex<Option<Vec<crate::MusicFolder>>>,
    playing: Mutex<writes::Playback>,
}

#[async_trait::async_trait]
impl Provider for Jellyfin {
    fn info(&self) -> ProviderInfo {
        use FormField::*;
        let basic = [Address, User, Password].map(|what| FieldSpec { what, advanced: false });
        let advanced = [Name, SecondAddress, JamUser, JamPassword, SelfSigned, ClientCert, WifiOnly, Headers].map(|what| FieldSpec { what, advanced: true });
        ProviderInfo {
            kind: ServerKind::Jellyfin,
            fields: basic.into_iter().chain(advanced).chain([super::PROXY_FIELD]).collect(),
            sign_in: vec![SignIn::Code],
            identities: None,
            sign_in_copy: SignInCopy::EachDevice,
        }
    }

    fn ready(&self, p: &SavedServer) -> bool {
        !p.url.trim().is_empty() && (!p.user.trim().is_empty() || p.password.is_empty())
    }

    async fn check(&self, transport: Arc<dyn Transport>, profile: SavedServer) -> NetResult<SavedServer> {
        auth::check(&*transport, profile).await
    }

    fn rules(&self, profile: &SavedServer, guest: bool) -> ProfileRules {
        let mut rules = profile_rules(guest);
        // Ratings, public shares and saved server queues use Subsonic-only APIs.
        rules.subsonic = false;
        rules.shares = false;
        rules.share_pages = false;
        rules.sections.retain(|s| *s != LibrarySection::Radio);
        let session = auth::saved(profile);
        if !guest && session.is_none() {
            rules.account = false;
            rules.playlists = false;
            rules.stars = false;
            rules.scrobbles = false;
            rules.mixes = false;
            rules.radio = false;
            rules.needs_account.push(profile.id.clone());
            rules.indexed = false;
        }
        if !session.is_some_and(|s| s.downloads && s.playback) {
            rules.downloads = false;
            rules.library_download = crate::settings_pages::LibraryDownload::Unsupported;
            rules.sections.retain(|s| *s != LibrarySection::Downloads);
        }
        rules
    }

    fn configure(&self, core: &Core, profile: &SavedServer) -> nori_model::Result<()> {
        let login = Login::of(profile);
        if let Some(session) = &login.session {
            core.serves(&session.account())?;
        }
        *self.login.write() = login;
        if let Some(mut views) = self.views.try_lock() {
            *views = None;
        }
        let mut server = crate::api::Server::default();
        server.base = base(&profile.url);
        *core.server.write() = server;
        *core.account.write() = None;
        core.set_rules(self.rules(profile, false));
        Ok(())
    }

    fn account(&self, client: &Client) -> AccountState {
        if client.core.signed_out() {
            AccountState::Ended
        } else if self.login.read().session.is_some() {
            AccountState::SignedIn
        } else {
            AccountState::SignedOut
        }
    }

    async fn account_picture(&self, client: &Client) -> Option<String> {
        // Use the address the profile permits other devices to see.
        client.settings().prefs(|p| p.servers.iter().find(|s| s.id == client.core.id)?.picture.clone())
    }

    async fn account_id(&self, _: &Client) -> Option<String> {
        self.login.read().session.as_deref().map(auth::Session::account)
    }

    async fn account_id_of(&self, profile: &SavedServer, _: Arc<dyn Transport>) -> Option<String> {
        profile_account(profile)
    }

    async fn start_code(&self, client: &Client) -> NetResult<code::StartedCode> {
        self.initiate(client).await
    }

    async fn check_code(&self, client: &Client, code: &code::StartedCode) -> code::CodeCheck {
        self.approve(client, code).await
    }

    fn sign_out(&self, client: &Client) {
        self.forget(client);
    }

    fn holds(&self) -> nori_library::merged::SourceKind {
        nori_library::merged::SourceKind::Library
    }

    async fn recent_plays(&self, client: &Client) -> NetResult<Option<Vec<crate::Song>>> {
        self.recent_tracks(client).await
    }

    fn lists_all_favorites(&self) -> bool { true }

    fn keeps_favorites(&self, _: Starrable) -> bool { true }

    async fn read(&self, client: &Client, read: Read) -> NetResult<Option<Answer>> {
        let v = match read {
            Read::Ping => {
                let info: nori_jellyfin::auth::Server = self.get(client, "System/Info/Public", &[]).await?;
                ServerInfo { server_type: "Jellyfin".into(), server_version: info.version, ..Default::default() }
            }
            Read::NowPlaying { id } => {
                self.now_playing(client, &id).await?;
                ServerInfo::default()
            }
            _ => return self.library_read(client, read).await,
        };
        Ok(Some(Answer::Page(Box::new(Page::Status { v }))))
    }

    fn parse(&self, _: &Client, read: &Read, raw: &[u8]) -> NetResult<Page> {
        library::parse(read, raw)
    }

    fn scope(&self, client: &Client, read: &Read) -> String {
        use Read::*;
        match read {
            AlbumList { .. } | AlbumsByYear { .. } | FavouriteAlbums { .. } | StarredAlbums | ArtistIndex
            | ArtistById { .. } | ArtistAbout { .. } | SimilarArtists { .. } | TopSongs { .. } | StarredItems | GenreList | FolderIndex => {
                let profile = client.profile.read();
                profile.music_folder_ids.iter().map(|id| format!("&folder={}", segment(id))).collect()
            }
            _ => String::new(),
        }
    }

    fn gone(&self, e: &NetError) -> bool {
        matches!(e, NetError::Http { status: 404 })
    }

    async fn write(&self, client: &Client, w: Write) -> NetResult<()> {
        self.change(client, w).await
    }

    fn queues_writes(&self) -> bool { true }

    async fn send_pending(&self, client: &Client, endpoint: &str, params: &mut PendingParams) -> NetResult<()> {
        self.retry_change(client, endpoint, params).await
    }

    fn takes_playlist_covers(&self, _: &Client) -> bool {
        self.login.read().session.as_ref().is_some_and(|s| s.admin)
    }

    async fn upload_playlist_cover(&self, client: &Client, id: &str, png: &[u8]) -> NetResult<()> {
        self.upload_cover(client, id, png).await
    }

    fn reports_skips(&self) -> bool { true }

    async fn playback_started(&self, client: &Client, id: &str, sequence: u64) -> NetResult<()> {
        self.started(client, id, sequence).await
    }

    async fn playback_stopped(&self, client: &Client, id: &str, sequence: u64, heard_ms: u64, counted_at: Option<i64>) -> NetResult<()> {
        self.stopped(client, id, sequence, heard_ms, counted_at).await
    }

    async fn sync(&self, client: &Client) -> NetResult<crate::IngestStats> {
        let result = self.library_sync(client).await;
        *self.progress.lock() = None;
        result
    }

    fn sync_lists_all_albums(&self) -> bool { true }

    fn sync_progress(&self) -> Option<SyncProgress> {
        *self.progress.lock()
    }

    async fn library_state(&self, client: &Client) -> NetResult<Option<LibraryState>> {
        self.state(client).await
    }

    fn stream(&self, client: &Client, id: String, q: StreamQuality) -> Stream {
        let login = self.login.read();
        let Some(s) = login.session.as_ref().filter(|s| s.playback) else {
            return Stream { url: String::new(), quality: "0".into() };
        };
        let base = login.address(client);
        audio_url(s, base, &id, q)
    }

    fn cover_address(&self, core: &Core, cover: &str, size: u32) -> String {
        let base = &core.server.read().base;
        let (id, tag) = cover.split_once(':').map_or((cover, None), |(id, tag)| (id, Some(tag)));
        let mut url = format!("{base}/Items/{}/Images/Primary?maxWidth={size}&maxHeight={size}&format=Jpg", segment(id));
        if let Some(tag) = tag {
            url.push_str("&tag=");
            crate::api::encode(&mut url, tag);
        }
        url
    }
}
