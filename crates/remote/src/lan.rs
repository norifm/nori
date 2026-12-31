//! Authenticated LAN control and scoped jams. My devices in a group sign with a key from the group's.
//! Discovery carries only a keyed tag. A jam uses its
//! own invite credential and derives a separate credential for every guest, without sharing an account.

use alloc::{format, string::{String, ToString}, vec::Vec};
use core::net::{IpAddr, Ipv4Addr, SocketAddr};
use sha2::{Digest, Sha256};

/// A 256-bit invite credential from the operating system.
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
pub fn new_secret() -> std::io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    Ok(hex(&bytes))
}

/// Query parameters encoded for the LAN protocol.
pub fn target(endpoint: &str, params: &[(String, String)]) -> String {
    format!("/rest/{endpoint}?{}", params.iter().map(|(k,v)| format!("{}={}", crate::encode(k), crate::encode(v))).collect::<Vec<_>>().join("&"))
}

/// A member's credential is derived on both devices and never sent over the LAN.
pub fn member_secret(invite: &str, nonce: &str) -> String {
    hex(&hmac(invite.as_bytes(), format!("nori-jam-member:{nonce}").as_bytes()))
}

/// The host proves it derived this guest's key and saw this signed join.
fn join_reply(key: &str, target: &str) -> String {
    signature(key, "JOIN", target, b"")
}

pub fn joined(key: &str, target: &str, body: &[u8]) -> bool {
    let expected = join_reply(key, target);
    expected.len() == body.len() && expected.bytes().zip(body).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
}

/// What a sync-server jam's guest `member` joins its host's door with: derived from the door's secret,
/// which never leaves the host, and sent to that guest alone.
pub fn door_key(door_secret: &str, member: &str) -> String {
    hex(&hmac(door_secret.as_bytes(), format!("nori-jam-door:{member}").as_bytes()))
}

/// The secret in a temporary YouTube LAN jam profile.
pub fn guest_secret(api_key: &str) -> Option<&str> {
    api_key.strip_prefix("nori-jam-lan-")
}

/// Shared address space (RFC 6598). A match alone says nothing about reachability.
pub fn shared_space(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

/// One of a device's IPv4 addresses, and the length of its network's prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Net {
    pub ip: Ipv4Addr,
    pub prefix: u8,
}

impl Net {
    /// Whether `ip` is on this network.
    pub fn holds(&self, ip: IpAddr) -> bool {
        let IpAddr::V4(ip) = ip else { return false };
        let host = 32u32.saturating_sub(u32::from(self.prefix));
        host >= 32 || u32::from(self.ip) >> host == u32::from(ip) >> host
    }
}

/// Where a device's door can be reached from another device, `first` (the address its traffic to the
/// internet leaves from) before the others: every address of its networks `nets` but loopback. A device
/// on two networks (Ethernet and Wi-Fi) is reached from each.
pub fn door_addresses(nets: &[Net], first: Option<IpAddr>) -> Vec<IpAddr> {
    let first = first.and_then(|ip| match ip { IpAddr::V4(v4) => Some(v4), IpAddr::V6(_) => None });
    let mut out: Vec<IpAddr> = Vec::new();
    for ip in first.into_iter().chain(nets.iter().map(|n| n.ip)) {
        if !ip.is_loopback() && !ip.is_unspecified() && !out.contains(&IpAddr::V4(ip)) {
            out.push(IpAddr::V4(ip));
        }
    }
    out
}

/// The order a device on networks `nets` tries another's `doors` in: those on a network it is on first,
/// then the others, each in the order given. IPv4 ones only: a door listens on IPv4.
pub fn door_order(doors: impl IntoIterator<Item = SocketAddr>, nets: &[Net]) -> Vec<SocketAddr> {
    let mut out: Vec<SocketAddr> = Vec::new();
    for door in doors {
        if door.is_ipv4() && !out.contains(&door) {
            out.push(door);
        }
    }
    out.sort_by_key(|door| !nets.iter().any(|n| n.holds(door.ip())));
    out
}

/// A door body carries exactly one MessagePack value. Reject a second value or a truncated tail.
#[cfg(feature = "std")]
pub fn read_body<'a, T: serde::Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, rmp_serde::decode::Error> {
    use rmp_serde::decode::Error;
    use serde::Deserialize;
    let mut reader = rmp_serde::Deserializer::from_read_ref(bytes);
    reader.set_max_depth(128);
    let value = T::deserialize(&mut reader)?;
    match u8::deserialize(&mut reader) {
        Err(Error::InvalidMarkerRead(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(value),
        _ => Err(Error::Syntax("trailing bytes in door body".into())),
    }
}

/// Each sealed message is a MessagePack binary value, including empty messages.
#[cfg(feature = "std")]
pub fn pack_frames(frames: &[Vec<u8>]) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    use serde::Serializer;
    struct Frame<'a>(&'a [u8]);
    impl serde::Serialize for Frame<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_bytes(self.0)
        }
    }
    let mut bytes = Vec::new();
    rmp_serde::Serializer::new(&mut bytes).collect_seq(frames.iter().map(|f| Frame(f)))?;
    Ok(bytes)
}

#[cfg(feature = "std")]
pub fn unpack_frames(bytes: &[u8]) -> Result<Vec<Vec<u8>>, rmp_serde::decode::Error> {
    Ok(read_body::<Vec<&[u8]>>(bytes)?.into_iter().map(<[u8]>::to_vec).collect())
}

/// The door listens on a socket, which a browser cannot.
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
mod door;
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
pub use door::{Ask, Asker, Door, Handler, Told, Unanswered};
/// A device waiting to be paired reached without the sync server.
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
mod pairing;
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
pub use pairing::{pairing_exchange, Answerer, PairingDoor};

/// Bytes of a song the host's device serves a guest: from byte `start` of `total` (when known).
#[derive(Debug, Clone, PartialEq)]
pub struct Audio {
    pub bytes: Vec<u8>,
    pub start: u64,
    pub total: Option<u64>,
    pub content_type: String,
}

/// The mDNS service type a door is announced as.
pub const SERVICE: &str = "_nori._tcp";

/// The room a door's answers name.
pub const ROOM: &str = "lan";

/// Same sealed request limit as 64 KiB of base64, now sent directly.
pub const LIBRARY_REQUEST_MAX: usize = 48 * 1024;

fn hmac(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(msg);
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A keyed hash of `name` under `secret`, short: what a door announces so my devices recognize it, and
/// a LAN jam guest's id. Devices without the secret neither match it nor learn anything from it.
pub fn tag(name: &str, secret: &str) -> String {
    hex(&hmac(secret.as_bytes(), format!("nori-account:{name}").as_bytes()))[..16].to_string()
}

fn signature(secret: &str, method: &str, target: &str, body: &[u8]) -> String {
    let mut msg = format!("{method} {target}\n").into_bytes();
    msg.extend_from_slice(body);
    hex(&hmac(secret.as_bytes(), &msg))
}

/// How far a request's time may be from the door's: a captured request cannot be sent again later. Computers
/// that seldom ask for the time stand minutes apart.
const SKEW_MS: i64 = 300_000;

/// Whether `target` (path and query, `sig` last) was signed with `secret` within [`SKEW_MS`] of `now_ms`.
pub fn verified(secret: &str, method: &str, target: &str, body: &[u8], now_ms: i64) -> bool {
    let Some((signed, sig)) = target.rsplit_once("&sig=") else { return false };
    let fresh = query(signed, "ts").and_then(|t| t.parse::<i64>().ok()).is_some_and(|ts| now_ms.abs_diff(ts) <= SKEW_MS as u64);
    let expected = signature(secret, method, signed, body);
    fresh && expected.len() == sig.len() && expected.bytes().zip(sig.bytes()).fold(0, |difference, (a, b)| difference | (a ^ b)) == 0
}

/// Parameter `key` of a request target, undecoded (doors are only sent unreserved characters).
pub fn query<'a>(target: &'a str, key: &str) -> Option<&'a str> {
    target.split_once('?')?.1.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| v)
}

/// `path?query` signed for a door: `ts` and `sig` appended.
pub fn signed(secret: &str, method: &str, path_query: &str, body: &[u8], now_ms: i64) -> String {
    let target = format!("{path_query}{}ts={now_ms}", if path_query.contains('?') { '&' } else { '?' });
    let sig = signature(secret, method, &target, body);
    format!("{target}&sig={sig}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shared_space_can_use_a_tunnel_route() {
        for (ip, eligible) in [("100.63.255.255", false), ("100.64.0.1", true), ("100.127.255.254", true), ("100.128.0.1", false), ("192.168.1.1", false)] {
            assert_eq!(shared_space(ip.parse().unwrap()), eligible, "{ip}");
        }
    }

    #[test]
    fn hmac_matches_rfc_4231() {
        assert_eq!(hex(&hmac(b"Jefe", b"what do ya want for nothing?")), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        let long_key = [0xaa; 131];
        assert_eq!(hex(&hmac(&long_key, b"Test Using Larger Than Block-Size Key - Hash Key First")), "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54");
    }

    #[test]
    fn requests_need_the_account_secret_and_a_fresh_time() {
        let t = signed("sesame", "POST", "/rest/noriRemote.send?dev=a", b"{}", 1_000_000);
        assert!(verified("sesame", "POST", &t, b"{}", 1_000_000 + SKEW_MS));
        assert!(!verified("other", "POST", &t, b"{}", 1_000_000), "another secret");
        assert!(!verified("sesame", "POST", &t, b"{\"x\":1}", 1_000_000), "another body");
        assert!(!verified("sesame", "GET", &t, b"{}", 1_000_000), "another method");
        assert!(!verified("sesame", "POST", &t.replace("dev=a", "dev=b"), b"{}", 1_000_000), "another device");
        assert!(!verified("sesame", "POST", &t, b"{}", 1_000_001 + SKEW_MS), "too old");
        // Other versions must recognize the same mDNS tag (HMAC-SHA256 of "nori-account:ann").
        assert_eq!(tag("ann", "pw"), "5892dcf34d6638a4");
        assert_ne!(tag("ann", "pw"), tag("ann", "pw2"));
        assert_ne!(tag("ann", "pw"), tag("bob", "pw"));
    }

    /// A Mac on Ethernet (192.168.192.0/20, its route to the internet) and on the phone's Wi-Fi
    /// (192.168.0.0/24): its door is reached at both, and the phone tries the Wi-Fi one first.
    #[test]
    fn a_device_on_two_networks_is_reached_on_each() {
        let net = |ip: &str, prefix| Net { ip: ip.parse().unwrap(), prefix };
        let mac = [net("127.0.0.1", 8), net("192.168.0.105", 24), net("192.168.196.241", 20)];
        let ethernet: IpAddr = "192.168.196.241".parse().unwrap();
        let addresses = door_addresses(&mac, Some(ethernet));
        assert_eq!(addresses, ["192.168.196.241", "192.168.0.105"].map(|a| a.parse::<IpAddr>().unwrap()), "the route's first, an older nori reading only it");
        assert_eq!(door_addresses(&mac, Some("fd00::1".parse().unwrap())), ["192.168.0.105", "192.168.196.241"].map(|a| a.parse::<IpAddr>().unwrap()));
        assert!(door_addresses(&mac[..1], None).is_empty());

        let doors: Vec<SocketAddr> = addresses.iter().map(|ip| SocketAddr::new(*ip, 41234)).collect();
        let order = |nets: &[Net], doors: Vec<SocketAddr>| door_order(doors, nets).iter().map(|d| d.to_string()).collect::<Vec<_>>();
        let phone = [net("192.168.0.42", 24)];
        assert_eq!(order(&phone, doors.clone()), ["192.168.0.105:41234", "192.168.196.241:41234"]);
        assert_eq!(order(&[net("192.168.200.7", 20)], doors.clone()), ["192.168.196.241:41234", "192.168.0.105:41234"]);
        assert_eq!(order(&[net("10.0.0.2", 8)], doors.clone()), ["192.168.196.241:41234", "192.168.0.105:41234"], "on neither: as given");
        let v6: SocketAddr = "[fe80::1]:41234".parse().unwrap();
        assert_eq!(order(&phone, vec![v6, doors[1], doors[1], doors[0]]), ["192.168.0.105:41234", "192.168.196.241:41234"], "IPv4 once each");
        assert_eq!(order(&[net("0.0.0.0", 0)], vec![doors[1], doors[0]]), ["192.168.0.105:41234", "192.168.196.241:41234"], "a /0 holds both: as given");
    }

}
