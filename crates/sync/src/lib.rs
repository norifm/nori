//! Pairing a person's devices and syncing their profiles through a sync server that reads nothing.
//!
//! A group's devices share one key (keys.rs). A new device joins by showing a code with a one-time
//! lock; a device of the group seals the key to it (pairing.rs). The devices then tell each other their
//! profiles, sealed with the key, through the group's room (session.rs), and merge them (book.rs). The
//! server is a [`Relay`] (room.rs): a real one is a [`Link`] over the platform's WebSockets (link.rs,
//! wire.rs). [`Syncing`] runs a device's life with it (syncing.rs, presence.rs). On a server with an auth
//! key, a device finds its group by the key alone (home.rs). No I/O here, and nothing at all until a device
//! pairs or is given such a key.

mod auth;
mod book;
mod group;
mod home;
mod jam;
#[cfg(any(test, feature = "testing"))]
pub mod hub;
mod keys;
mod link;
mod nearby;
mod packed;
mod pairing;
mod parting;
mod picture;
mod presence;
mod profile;
mod room;
mod session;
mod short;
mod syncing;
#[cfg(test)]
mod testing;
mod wire;
mod words;

pub use book::MergeOffer;
pub use group::{accepts_account, imported_files, paired, ResetNotice, Seen};
pub use jam::{GuestLock, JamEpoch, JamGuest, JamHeard, JamRoom, JamSeal, JamSession, Signed, SignedAs, JAM_MOST};
pub use keys::{HandoffKey, LibraryKey, RoomName};
pub use link::{Ended, SocketId, Sockets};
pub use nearby::{nearby_service_type, Nearby, NearbyAnnouncement, NearbyDevice, NearbyJam, NearbyService, NearbyTxt};
pub use packed::{pack_message, pack_state, unpack_message, unpack_state};
pub use pairing::{AdmitStep, Admitting, Came, Confirmation, JoinStep, Joining, PairingRefused, Welcomed, CODE_MS};
pub use presence::Reach;
pub use profile::{Here, NeededPlugin, Plays, SignInCheck, SignInCopy};
pub use room::{Asked, Heard, Member, Refusal, Relay, RoomKind, To};
pub use session::{Elsewhere, LanTargets, Outcome, RemoteHeard, Session, SyncEvent};
pub use syncing::{pair_side, ActiveProfile, InRoom, PairSide, PairingView, ProfilesSynced, RemoteRoom, ServerInUse, ServerTyped, SyncClient, SyncState, Syncing};

pub use nori_remote::NORI_SERVER;

/// The sync server the settings choose; None when sync is off or its address is unusable.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn sync_server(on: bool, address: Option<String>) -> Option<String> {
    let mut server = on.then(|| address.unwrap_or_else(|| NORI_SERVER.into()))?;
    nori_model::migrate_relay(&mut server);
    wire::server_url(&server).map(|_| server)
}

/// Only private, self-hosted deployments can provide the optional audio endpoint.
/// Resolve the host from the invite, including its proxy path. Public domains stay off
/// even if an invite uses a nonstandard port, mixed case or a path prefix.
pub fn jam_audio_url(server: &str) -> Option<String> {
    let url = wire::server_url(server)?;
    let host = url.host_str()?.trim_end_matches('.');
    if matches!(host, "sync.nori.fm" | "sync.norifm.com") { return None }
    if url.scheme() != "https" && !matches!(host, "localhost" | "127.0.0.1" | "[::1]") { return None }
    Some(format!("{}/jam-audio", url.as_str().trim_end_matches('/')))
}

/// The access value for the exact server the device owner configured. Never put it in a Jam message.
pub fn jam_audio_access(settings: &nori_settings::settings_store::Settings, server: &str) -> Option<String> {
    jam_audio_url(server)?;
    let configured = settings.with_prefs(|p| p.sync_server.clone()).flatten()?;
    auth::same_server(server, &configured).then(|| auth::key(settings, server).map(|key| key.access()))?
}

/// Whether `text` is a pairing link, as a link opened from outside the app may be. One this nori cannot
/// pair with counts too (another version's, or cut short): [`Syncing::pair_take`] says why.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn is_pairing_code(text: String) -> bool {
    pairing::is_link(&text)
}

/// Whether `text` reads as a short pairing code typed from another device's screen, spaces, dashes and
/// either case allowed ([`Syncing::pair_take`] takes it): a field can tell before it is sent.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn is_short_code(text: String) -> bool {
    short::ShortCode::parse(&text).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_self_hosted_origin_can_carry_jam_audio() {
        for public in [NORI_SERVER, "https://SYNC.NORI.FM.:444/path", "https://sync.norifm.com/old", "http://192.168.1.1"] {
            assert!(jam_audio_url(public).is_none());
        }
        assert_eq!(jam_audio_url("https://sync.example/private/").as_deref(), Some("https://sync.example/private/jam-audio"));
    }

    #[test]
    fn both_public_domains_reach_the_same_relay() {
        assert!(auth::same_server("https://sync.norifm.com/", NORI_SERVER));
        assert_eq!(sync_server(true, Some("https://sync.norifm.com/".into())).as_deref(), Some(NORI_SERVER));
        for other in ["https://sync.norifm.com/private/", "https://sync.norifm.com:8443", "https://sync.norifm.com.example", "https://sync.nori.fm.example"] {
            assert!(!auth::same_server(other, NORI_SERVER));
            assert_eq!(sync_server(true, Some(other.into())).as_deref(), Some(other));
        }
        for invalid in ["http://sync.norifm.com", "https://sync.norifm.com@other.example", "https://sync.norifm.com?other", "https://sync.norifm.com#other"] {
            assert_eq!(sync_server(true, Some(invalid.into())), None);
        }
    }

    #[test]
    fn the_sync_server_is_nori_s_unless_another_is_named_and_none_when_off() {
        assert_eq!(sync_server(true, None).as_deref(), Some(NORI_SERVER));
        assert_eq!(sync_server(true, Some("https://mine.example".into())).as_deref(), Some("https://mine.example"));
        assert_eq!(sync_server(false, Some("https://mine.example".into())), None);
    }
}
