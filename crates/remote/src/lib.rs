//! Remote control and jams. One account's devices control each other, and a jam's members ask its host
//! for songs, through one protocol (wire.rs): a sync server's rooms (the group's, or a jam's, which
//! crates/sync seals), or straight over the LAN through a device's door (lan.rs). What a controlled device
//! admits is device.rs; a jam's members, roles and requests are jam.rs. No I/O but the door's sockets.
//! Without `std`, the frames, what a device admits and the LAN's proof only.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

use alloc::{format, string::{String, ToString}, vec::Vec};

#[cfg(feature = "std")]
pub mod clock;
pub mod device;
#[cfg(feature = "std")]
pub mod digest;
#[cfg(feature = "std")]
pub mod edits;
#[cfg(feature = "std")]
pub mod jam;
pub mod lan;
pub mod wire;

/// What a jam guest's API key starts with: the app then shows only the jam.
const GUEST_KEY: &str = "nori-jam-";

/// The API key a jam guest's profile signs with, from what the join gave it.
pub fn guest_key(key: &str) -> String {
    format!("{GUEST_KEY}{key}")
}

/// Whether a profile's API key is a jam guest's: the app then shows only the jam.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn is_guest_key(api_key: &str) -> bool {
    api_key.starts_with(GUEST_KEY)
}

pub use nori_model::VISITOR_KEY;

/// Whether a profile's API key is a visitor's.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn is_visitor_key(api_key: &str) -> bool {
    api_key == VISITOR_KEY
}

/// Whether a profile's API key says it lasts only while it is open: a jam guest's, or a visitor's.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn is_passing_key(api_key: &str) -> bool {
    is_guest_key(api_key) || is_visitor_key(api_key)
}

/// The app's own invite link, which Android opens nori with; the invite page hands the invite over as one.
const APP_INVITE: &str = "nori://jam";

pub use nori_model::NORI_SERVER;
use nori_model::current_relay;

/// The old and current domains reach the same rooms, including for previously paired devices.
pub fn is_public_server(server: &str) -> bool {
    current_relay(server).trim_end_matches('/') == NORI_SERVER
}

const NORI_APP: &str = "https://app.nori.fm";

const INVITE_PAGE: &str = "/jam";

/// `v` percent-encoded for a link's query or fragment: everything but unreserved characters.
pub fn encode(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// [`encode`] undone; None for a broken escape or bytes that are no text.
pub fn decode(v: &str) -> Option<String> {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(v.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// What an invite link names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invite {
    /// A jam on sync server `server`: its key (the room and the seal) and its host's public key, both as
    /// the sync crate writes them. Guests trust only what that key signed.
    Sync { server: String, key: String, host: String },
    /// A jam a host opened on its own door, reached at each of `doors`; `invite` is its credential.
    Lan { doors: Vec<String>, invite: String },
    /// A jam an older nori opened on octo-fiesta's relay, which nori no longer joins.
    Relay,
}

/// The link (and QR code) a guest joins a jam on a sync server with: the server's invite page, with the
/// server, the jam's key and the host's public key in the fragment, which a browser keeps out of
/// requests and so out of access logs.
pub fn invite_link(server: &str, key: &str, host: &str) -> String {
    format!("{}{INVITE_PAGE}#s={}&k={}&h={}", link_pages(server), encode(current_relay(server)), encode(key), encode(host))
}

/// Where the pages a link opens are served for sync server `server`: nori's player for nori's own server,
/// else the server itself.
pub fn link_pages(server: &str) -> &str {
    let origin = server.trim_end_matches('/');
    if is_public_server(origin) { NORI_APP } else { origin }
}

/// The same invite as the app's own link, which opens nori where the page cannot.
pub fn app_invite(server: &str, key: &str, host: &str) -> String {
    format!("{APP_INVITE}?s={}&k={}&h={}", encode(current_relay(server)), encode(key), encode(host))
}

/// An app invitation for a LAN host without a web landing page: its door at each of `servers`, an older
/// nori reading the first.
pub fn app_invite_link(servers: &[String], invite: &str) -> String {
    let servers: String = servers.iter().map(|s| format!("s={}&", encode(s))).collect();
    format!("{APP_INVITE}?{servers}k={}", encode(invite))
}

/// What invite link `link` names, the page's (a sync server's or octo-fiesta's) or the app's; None for
/// anything else.
pub fn parse_invite(link: &str) -> Option<Invite> {
    let link = link.trim();
    let query = match link.strip_prefix(APP_INVITE) {
        Some(rest) => rest.strip_prefix('?')?,
        None => {
            let (page, fragment) = link.split_once('#')?;
            let web = ["https://", "http://"].iter().any(|s| page.get(..s.len()).is_some_and(|p| p.eq_ignore_ascii_case(s)));
            let page = page.trim_end_matches('/');
            (web && page.ends_with(INVITE_PAGE)).then_some(fragment)?
        }
    };
    let all = |key: &'static str| query.split('&').filter_map(|kv| kv.split_once('=')).filter(move |(k, _)| *k == key).map(|(_, v)| decode(v));
    let mut servers = all("s").collect::<Option<Vec<String>>>()?;
    let key = all("k").next()??;
    let host = match all("h").next() {
        Some(host) => Some(host?),
        None => None,
    };
    if servers.is_empty() || servers.iter().any(String::is_empty) || key.is_empty() {
        return None;
    }
    Some(match host {
        Some(host) if !host.is_empty() && servers.len() == 1 => {
            let mut server = servers.pop()?;
            nori_model::migrate_relay(&mut server);
            Invite::Sync { server, key, host }
        }
        Some(_) => return None,
        None if key.starts_with("lan-") => Invite::Lan { doors: servers, invite: key },
        None => Invite::Relay,
    })
}

/// Whether `link` is a jam invite, for the app to offer joining it.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn is_invite(link: &str) -> bool {
    parse_invite(link).is_some()
}

/// Whether `link` invites to a LAN jam whose host only a home network reaches: the link is of no use
/// elsewhere.
pub fn invite_home_only(link: &str) -> bool {
    match parse_invite(link) {
        Some(Invite::Lan { doors, .. }) => doors.first().is_some_and(|d| is_home_only(d)),
        _ => false,
    }
}

/// Whether server address `url` can be reached only on a home network (a private, loopback or
/// link-local address, or a name only such a network resolves), so an invite to it fails elsewhere.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn is_home_only(url: &str) -> bool {
    use core::net::{IpAddr, Ipv6Addr};
    let host = host_of(url);
    if host.is_empty() {
        return false;
    }
    let v6_home = |a: &Ipv6Addr| a.is_loopback() || a.is_unspecified() || (a.segments()[0] & 0xfe00) == 0xfc00 || (a.segments()[0] & 0xffc0) == 0xfe80;
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => a.is_private() || a.is_loopback() || a.is_link_local() || a.is_unspecified(),
        Ok(IpAddr::V6(a)) => v6_home(&a) || a.to_ipv4_mapped().is_some_and(|v4| v4.is_private() || v4.is_loopback() || v4.is_link_local()),
        // A single label (a NAS's name) resolves only where the home network's DNS answers.
        Err(_) => !host.contains('.') || [".local", ".localhost", ".home.arpa"].iter().any(|s| host.ends_with(s)),
    }
}

/// Whether server address `url` names the device that opens it, so on any other it is another server.
pub fn is_this_device(url: &str) -> bool {
    use core::net::IpAddr;
    let host = host_of(url);
    match host.parse::<IpAddr>() {
        Ok(a) => a.is_loopback() || a.is_unspecified() || matches!(a, IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())),
        Err(_) => host == "localhost" || host.ends_with(".localhost"),
    }
}

/// The host `url` names, in lower case; empty without one.
fn host_of(url: &str) -> String {
    let rest = url.trim().split_once("://").map_or(url.trim(), |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match host_port.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None if host_port.matches(':').count() == 1 => host_port.split(':').next().unwrap_or_default(),
        None => host_port,
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// A new random id (a device's, kept by the app).
#[cfg(feature = "std")]
pub fn new_id() -> String {
    use sha2::{Digest, Sha256};
    let t = nori_time::since_epoch().as_nanos();
    let here = &t as *const u128 as usize;
    // A browser has no process id.
    #[cfg(not(target_arch = "wasm32"))]
    let h = Sha256::digest(format!("{t}:{}:{here}", std::process::id()));
    #[cfg(target_arch = "wasm32")]
    let h = Sha256::digest(format!("{t}:{here}"));
    h[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// A QR code's modules, row by row.
#[cfg(feature = "std")]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct QrCode {
    /// Modules per side.
    pub size: u32,
    pub dark: Vec<bool>,
}

/// `text` as a QR code (medium error correction); None when it is too long for one.
#[cfg(feature = "std")]
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn qr_code(text: String) -> Option<QrCode> {
    let code = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M).ok()?;
    let dark = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
    Some(QrCode { size: code.width() as u32, dark })
}

/// The text of the first QR code found in a greyscale picture `width` × `height`, its rows `stride` bytes
/// apart (a camera frame's luma plane); None when there is none, or it cannot be read.
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
pub fn qr_read(luma: &[u8], width: usize, height: usize, stride: usize) -> Option<String> {
    if width == 0 || height == 0 || stride < width || luma.len() < stride * (height - 1) + width {
        return None;
    }
    let mut picture = rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| luma[y * stride + x]);
    picture.detect_grids().into_iter().find_map(|grid| grid.decode().ok().map(|(_, text)| text))
}

/// Where `state`'s position is now, `elapsed_ms` after it was received, within the current song.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn position_now(state: &wire::DeviceState, elapsed_ms: i64) -> i64 {
    let duration = state.entries.iter().find(|e| Some(e.index) == state.index).map_or(0, |e| e.duration);
    let elapsed = if state.playing { elapsed_ms as f64 } else { (elapsed_ms as f64).min(f64::from(state.fade_us) / 1000.0) };
    run_on(state.position_ms, elapsed, display_rate(state), duration)
}

/// Where a song is `elapsed_ms` after it was at `position_ms`, at `pace`, within its length (`duration_s`; 0 unknown).
pub fn run_on(position_ms: i64, elapsed_ms: f64, pace: f64, duration_s: u32) -> i64 {
    let end = if duration_s > 0 { duration_s as i64 * 1000 } else { i64::MAX };
    position_ms.saturating_add((elapsed_ms.max(0.0) * pace) as i64).clamp(0, end)
}

/// How fast the audible playhead moves; held while paused or waiting for audio.
pub fn pace(state: &wire::DeviceState) -> f64 {
    if state.playing && !state.buffering { rate(state) } else { 0.0 }
}

/// The position can still advance through a pause fade, even though no more audio starts.
pub fn display_rate(state: &wire::DeviceState) -> f64 {
    if !state.playing && state.fade_us > 0 && !state.buffering { rate(state) } else { pace(state) }
}

/// How fast `state`'s place moves while it plays, song ms per real ms.
pub fn rate(state: &wire::DeviceState) -> f64 {
    state.rate.filter(|r| r.is_finite() && *r > 0.0).map_or(1.0, f64::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire::{DeviceState, Entry};

    #[test]
    fn invites_read_back() {
        for (server, page) in [
            ("https://sync.nori.fm", "https://app.nori.fm"),
            ("https://sync.nori.fm/", "https://app.nori.fm"),
            ("https://sync.norifm.com/private/", "https://sync.norifm.com/private"),
            ("https://example.com/nori/sync/", "https://example.com/nori/sync"),
            ("http://10.0.2.2:8080", "http://10.0.2.2:8080"),
        ] {
            let link = invite_link(server, "k3y_-", "h0st");
            assert!(link.starts_with(&format!("{page}/jam#s=")), "{link}");
            let sync = Some(Invite::Sync { server: server.into(), key: "k3y_-".into(), host: "h0st".into() });
            assert_eq!(parse_invite(&link), sync, "{link}");
            assert_eq!(parse_invite(&app_invite(server, "k3y_-", "h0st")), sync, "the app's form");
        }
        assert!(is_guest_key(&guest_key("abc")) && !is_guest_key("abc"));
        assert_ne!(new_id(), new_id());
    }

    #[test]
    fn legacy_jam_links_use_the_current_relay_in_both_forms() {
        let expected = Some(Invite::Sync { server: NORI_SERVER.into(), key: "K".into(), host: "H".into() });
        let old = "https://sync.norifm.com/";
        for (page, link) in [("https://app.nori.fm/jam#", invite_link(old, "K", "H")), ("nori://jam?", app_invite(old, "K", "H"))] {
            assert_eq!(link, format!("{page}s=https%3A%2F%2Fsync.nori.fm&k=K&h=H"));
            assert_eq!(parse_invite(&link.replace("nori.fm", "norifm.com")), expected);
        }
    }

    #[test]
    fn invite_links_parse() {
        let sync = Some(Invite::Sync { server: "https://sync.nori.fm".into(), key: "K".into(), host: "H".into() });
        let lan = app_invite_link(&["http://192.168.196.241:5274".into(), "http://192.168.0.105:5274".into()], "lan-k");
        let cases = [
            ("https://sync.nori.fm/jam#s=https%3A%2F%2Fsync.nori.fm&k=K&h=H", sync.clone()),
            (" HTTPS://sync.nori.fm/jam/#h=H&k=K&s=https%3A%2F%2Fsync.nori.fm&more=1\n", sync.clone()),
            ("nori://jam?s=https%3A%2F%2Fsync.nori.fm&k=K&h=H", sync),
            (lan.as_str(), Some(Invite::Lan { doors: vec!["http://192.168.196.241:5274".into(), "http://192.168.0.105:5274".into()], invite: "lan-k".into() })),
            ("http://192.168.1.5:5274/nori/jam#s=http%3A%2F%2F192.168.1.5%3A5274&k=lan-abc", Some(Invite::Lan { doors: vec!["http://192.168.1.5:5274".into()], invite: "lan-abc".into() })),
            ("https://music.example.com/octo/nori/jam#s=https%3A%2F%2Fmusic.example.com%2Focto&k=k3y", Some(Invite::Relay)),
            ("nori://jam?s=https%3A%2F%2Fmusic.example.com%2Focto&k=k3y", Some(Invite::Relay)),
            ("https://sync.nori.fm/jam#s=https%3A%2F%2Fsync.nori.fm&k=K&h=", None),
            ("nori://jam?s=a&s=b&k=K&h=H", None),
            ("https://music.example.com/nori/jam#s=https%3A%2F%2Fmusic.example.com", None),
            ("https://music.example.com/nori/jam#s=https%3A%2F%2Fmusic.example.com&k=", None),
            ("https://sync.nori.fm/jam?s=https%3A%2F%2Fsync.nori.fm&k=K&h=H", None),
            ("https://music.example.com/other#s=x&k=k3y", None),
            ("ftp://music.example.com/jam#s=x&k=k3y&h=H", None),
            ("nori://jam?s=x", None),
            ("nori://jam?s=&k=k", None),
            ("nori://jam?s=%zz&k=k", None),
            ("nori://jam?s=x&s=&k=k", None),
            ("https://example.com", None),
            ("hello", None),
            ("", None),
        ];
        for (link, parsed) in cases {
            assert_eq!(parse_invite(link), parsed, "{link}");
            assert_eq!(is_invite(link), parsed.is_some(), "{link}");
        }
        assert!(invite_home_only(&lan) && !invite_home_only(&app_invite("https://sync.nori.fm", "K", "H")));
    }

    #[test]
    fn home_only_addresses() {
        let cases = [
            ("http://192.168.1.5:4533", true),
            ("http://10.0.0.2", true),
            ("https://172.16.4.1/navidrome", true),
            ("http://172.32.0.1", false),
            ("http://127.0.0.1:5274", true),
            ("http://localhost:4533", true),
            ("http://169.254.10.3", true),
            ("http://nas.local:4533", true),
            ("http://nas:4533", true),
            ("http://music.home.arpa", true),
            ("http://[fd12:3456::1]:4533", true),
            ("http://[fe80::1]", true),
            ("http://[::1]:4533", true),
            ("http://[::ffff:192.168.0.9]", true),
            ("http://[2001:db8::1]:4533", false),
            ("https://music.example.com", false),
            ("https://user:pw@music.example.com:8443/octo", false),
            ("http://100.101.102.103", false),
            ("http://8.8.8.8", false),
            ("", false),
        ];
        for (url, home) in cases {
            assert_eq!(is_home_only(url), home, "{url}");
        }
    }

    #[test]
    fn addresses_of_the_device_itself() {
        for url in ["http://localhost:4533", "HTTP://LOCALHOST", "http://music.localhost", "http://127.0.0.1:5274/navidrome", "http://127.1.2.3", "http://0.0.0.0:4533", "http://[::1]:4533", "http://[::ffff:127.0.0.1]"] {
            assert!(is_this_device(url), "{url}");
        }
        for url in ["http://192.168.1.5:4533", "http://nas.local", "https://localhost.example.com", "https://music.example.com", "http://[fd12:3456::1]", ""] {
            assert!(!is_this_device(url), "{url}");
        }
    }

    #[test]
    fn invite_fits_a_qr_code() {
        // A jam key and a host key of 32 bytes each, as base64url.
        let q = qr_code(invite_link("https://sync.nori.fm", &"K".repeat(43), &"H".repeat(43))).unwrap();
        assert_eq!(q.dark.len(), (q.size * q.size) as usize);
        // The three finder patterns' corners are dark.
        let at = |x: u32, y: u32| q.dark[(y * q.size + x) as usize];
        assert!(at(0, 0) && at(q.size - 1, 0) && at(0, q.size - 1));
    }

    #[test]
    fn a_pairing_code_is_read_back_from_a_camera_frame() {
        // As long as a sync pairing code from a device in a group.
        let link = format!("nori://pair#v=1&s=aHR0cHM6Ly9zeW5jLm5vcmlmbS5jb20&r={}&l={}&n=QW5uJ3MgTWFj&p=a&e=1700000300000&g=2&t={}", "R".repeat(43), "L".repeat(43), "T".repeat(22));
        let q = qr_code(link.clone()).unwrap();
        // Drawn 4 px a module, off-centre with a quiet zone, on grey paper in a frame whose rows are padded.
        let (width, height, stride, scale, at) = (320, 240, 336, 4, (40, 20));
        let mut luma = vec![170u8; stride * height];
        for y in 0..q.size as usize * scale {
            for x in 0..q.size as usize * scale {
                if q.dark[(y / scale) * q.size as usize + x / scale] {
                    luma[(y + at.1) * stride + x + at.0] = 20;
                }
            }
        }
        assert_eq!(qr_read(&luma, width, height, stride), Some(link));
        assert_eq!(qr_read(&vec![170u8; stride * height], width, height, stride), None, "no code");
        assert_eq!(qr_read(&luma[..stride * 10], width, height, stride), None, "a frame cut short");
    }

    #[test]
    fn position_runs_on_while_playing() {
        let entries = vec![Entry { index: 4, duration: 10, ..Default::default() }];
        let st = DeviceState { playing: true, position_ms: 2_000, index: Some(4), entries, ..Default::default() };
        assert_eq!(position_now(&st, 1_500), 3_500);
        assert_eq!(position_now(&st, 60_000), 10_000, "not past the song's end");
        assert_eq!(position_now(&DeviceState { rate: Some(1.25), ..st.clone() }, 2_000), 4_500, "at the device's speed");
        assert_eq!(position_now(&DeviceState { buffering: true, ..st.clone() }, 1_500), 2_000, "waiting for audio");
        assert_eq!(position_now(&DeviceState { playing: false, ..st.clone() }, 1_500), 2_000);
        let fade = DeviceState { playing: false, fade_us: 180_000, rate: Some(1.25), ..st.clone() };
        assert_eq!(position_now(&fade, 40), 2_050);
        assert_eq!(position_now(&fade, 2_000), 2_225, "even if the final pause never arrives");
        assert_eq!(pace(&fade), 0.0, "a pause never schedules the next track");
        let corrupt: DeviceState = serde_json::from_str(r#"{"positionMs":2000,"fadeUs":4294967295}"#).unwrap();
        assert_eq!(position_now(&corrupt, 60_000), 2_000);
        let unknown = vec![Entry { index: 4, duration: 0, ..Default::default() }];
        assert_eq!(position_now(&DeviceState { entries: unknown, ..st }, 1_500), 3_500, "a song of unknown length runs on");
    }

    #[test]
    fn a_song_runs_on_within_its_length() {
        // (position, elapsed, pace, duration s) -> position
        for (position, elapsed, pace, duration, want) in [
            (2_000, 1_500.0, 1.0, 0, 3_500),
            (2_000, 1_500.9, 1.25, 0, 3_876),
            (2_000, 60_000.0, 1.0, 10, 10_000),
            (-500, 100.0, 1.0, 10, 0),
            (2_000, -1_000.0, 1.0, 10, 2_000),
            (2_000, 1_500.0, 0.0, 10, 2_000),
        ] {
            assert_eq!(run_on(position, elapsed, pace, duration), want, "{position} + {elapsed} at {pace}, {duration} s");
        }
    }
}
