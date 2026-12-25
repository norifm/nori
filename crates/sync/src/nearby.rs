//! The nearby way a pairing code travels, and the jams shown to people nearby. While a new device's
//! pairing screen shows its code, the device announces the code on the local network, with nothing
//! derived from an account or a password: a hash of one could be tested against guesses by anyone on the
//! network. A pairing screen lists every device waiting nearby by its name, and the user picks one there.
//! Nothing is announced or looked for outside a pairing screen, so no device is reached whose user did
//! not open pairing. The two devices then meet through the new device's pairing door rather than the
//! server, and both check the three words. A jam whose host chose to show it to people nearby is
//! announced the same way, by its host's name and its invite, while it runs; Join a Jam lists them while
//! it is open. The platform's mDNS carries the announcements ([`Nearby`]); the door is nori-remote's.

use std::net::SocketAddr;

use nori_remote::wire::DeviceKind;

use crate::keys::{b64, digest};

/// The mDNS service type of a device waiting to be paired, as the platforms write it.
pub const SERVICE: &str = "_nori-pair._tcp";

/// The mDNS service type of a jam shown to people nearby.
pub const JAM_SERVICE: &str = "_nori-jam._tcp";

/// The port a jam's announcement names: nothing listens, its invite says where the jam is.
const NO_PORT: u16 = 9;

/// The most characters of the code a TXT entry holds; the code takes as many as it needs.
const CHUNK: usize = 200;

/// What a nearby announcement is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum NearbyService {
    /// A device waiting to be paired.
    Pairing,
    /// A jam shown to people nearby.
    Jam,
}

impl NearbyService {
    /// Its mDNS service type, as the platforms write it.
    pub fn service_type(self) -> &'static str {
        match self {
            NearbyService::Pairing => SERVICE,
            NearbyService::Jam => JAM_SERVICE,
        }
    }
}

/// The mDNS service type of `service`, as the platforms write it.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn nearby_service_type(service: NearbyService) -> String {
    service.service_type().into()
}

/// One TXT entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct NearbyTxt {
    pub key: String,
    pub value: String,
}

/// What this device announces: its mDNS instance name, port and TXT entries.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct NearbyAnnouncement {
    pub name: String,
    pub port: u16,
    pub txt: Vec<NearbyTxt>,
}

/// A waiting device the pairing screen lists: [`crate::Syncing::pair_take`] takes its `link`, came
/// [`crate::Came::Nearby`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct NearbyDevice {
    /// The mDNS service it was found as.
    pub service: String,
    pub name: String,
    /// What it is, for its icon.
    pub kind: DeviceKind,
    pub link: String,
}

/// A jam Join a Jam lists: joining it is joining its invite `link`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct NearbyJam {
    /// The mDNS service it was found as, or the group id of the user's own device that hosts it.
    pub service: String,
    /// The name of the device hosting it.
    pub host: String,
    pub link: String,
}

/// The platform's mDNS. Calls come on any thread, never while sync holds its state.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait Nearby: Send + Sync {
    /// Announces `what` as a `service`, in place of what was announced as one before; None withdraws it.
    fn announce(&self, service: NearbyService, what: Option<NearbyAnnouncement>);
    /// Looks for `service`s or stops; what it finds goes to [`crate::Syncing::nearby_found`], with the
    /// addresses it resolved to, and [`crate::Syncing::nearby_lost`].
    fn browse(&self, service: NearbyService, on: bool);
}

/// What a pairing door answers with: [`crate::Syncing::pair_direct`].
pub(crate) type Answerer = Box<dyn Fn(Vec<Vec<u8>>) -> Vec<Vec<u8>> + Send + Sync>;

/// What a pairing door's answer, or None when no door answered, goes to.
pub(crate) type Answered = Box<dyn FnOnce(Option<Vec<Vec<u8>>>) + Send>;

/// The pairing doors: a waiting device's own, and its way to another's.
pub(crate) trait Doors: Send + Sync {
    /// Opens a door answering with `answer`: its port, open while the guard lives. None when it can't.
    fn open(&self, answer: Answerer) -> Option<(u16, Box<dyn Send>)>;
    /// Posts `payloads` to the first of `doors` (`ip:port`) that answers, off this thread.
    fn send(&self, doors: Vec<String>, payloads: Vec<Vec<u8>>, answered: Answered);
}

/// nori-remote's pairing door over the local network.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct LanDoors;

#[cfg(not(target_arch = "wasm32"))]
impl Doors for LanDoors {
    fn open(&self, answer: Answerer) -> Option<(u16, Box<dyn Send>)> {
        let door = nori_remote::lan::PairingDoor::open(answer).map_err(|e| nori_model::alog::info(&format!("sync: no pairing door: {e}"))).ok()?;
        Some((door.port(), Box::new(door)))
    }

    fn send(&self, doors: Vec<String>, payloads: Vec<Vec<u8>>, answered: Answered) {
        let doors: Vec<SocketAddr> = doors.iter().filter_map(|d| d.parse().ok()).collect();
        let sent = std::thread::Builder::new().name("nori-pair-send".into()).spawn(move || answered(nori_remote::lan::pairing_exchange(&doors, &payloads)));
        if let Err(e) = sent {
            nori_model::alog::info(&format!("sync: pairing not sent: {e}"));
        }
    }
}

/// The doors `hosts` (addresses as mDNS resolved them) and `port` make, as [`Doors::send`] takes them:
/// IPv4 ones only, as a door listens on IPv4.
pub(crate) fn doors(hosts: &[String], port: u16) -> Vec<String> {
    hosts.iter().filter_map(|h| h.parse::<std::net::Ipv4Addr>().ok()).map(|ip| SocketAddr::from((ip, port)).to_string()).collect()
}

/// The same code announces under the same name, even on devices with identical display names.
pub(crate) fn pair_name(link: &str) -> String {
    format!("nori-pair-{}", &b64(&digest(&[b"nori pair name", link.as_bytes()]))[..12])
}

/// The announcement of code `link`, its door at `port`.
pub(crate) fn announcement(link: &str, port: u16) -> NearbyAnnouncement {
    NearbyAnnouncement { name: pair_name(link), port, txt: chunks(link) }
}

/// The announcement of the jam `host` hosts, invite `link`.
pub(crate) fn jam_announcement(host: &str, link: &str) -> NearbyAnnouncement {
    let name = format!("nori-jam-{}", &b64(&digest(&[b"nori jam name", link.as_bytes()]))[..12]);
    let mut txt = chunks(link);
    txt.push(NearbyTxt { key: "n".into(), value: host.chars().take(CHUNK).collect() });
    NearbyAnnouncement { name, port: NO_PORT, txt }
}

/// `link` in TXT entries `c0`, `c1`…
fn chunks(link: &str) -> Vec<NearbyTxt> {
    let chars: Vec<char> = link.chars().collect();
    chars.chunks(CHUNK).enumerate().map(|(i, c)| NearbyTxt { key: format!("c{i}"), value: c.iter().collect() }).collect()
}

/// The jam an announcement found as `service` shows: its host's name and an invite nori joins.
pub(crate) fn jam(service: String, txt: &[NearbyTxt]) -> Option<NearbyJam> {
    let link = code(txt).filter(|l| matches!(nori_remote::parse_invite(l), Some(nori_remote::Invite::Sync { .. } | nori_remote::Invite::Lan { .. })))?;
    let host = txt.iter().find(|t| t.key == "n").map(|t| t.value.clone()).unwrap_or_default();
    Some(NearbyJam { service, host, link })
}

/// The code an announcement carries.
pub(crate) fn code(txt: &[NearbyTxt]) -> Option<String> {
    let get = |k: &str| txt.iter().find(|t| t.key == k).map(|t| t.value.as_str());
    let link: String = (0..).map_while(|i| get(&format!("c{i}"))).collect();
    (!link.is_empty()).then_some(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_announcement_carries_its_code_and_nothing_of_an_account() {
        let link = format!("nori://pair#v=1&{}", "x".repeat(450));
        let ann = announcement(&link, 4242);
        assert!(ann.txt.iter().all(|t| t.value.len() <= CHUNK), "each entry fits mDNS");
        assert!(ann.txt.iter().all(|t| t.key.starts_with('c')), "the code's parts only");
        assert_eq!(code(&ann.txt), Some(link.clone()));
        assert_eq!((ann.port, announcement(&link, 1).name), (4242, ann.name.clone()), "one code, one name");
        assert_ne!(announcement("nori://pair#v=1&y", 4242).name, ann.name);
        assert_eq!(code(&[]), None);
    }

    #[test]
    fn a_jam_is_announced_by_its_host_and_invite_only() {
        let link = nori_remote::app_invite("https://sync.example", "k3y", "h0st");
        let ann = jam_announcement("Pixel", &link);
        assert!(ann.txt.iter().all(|t| t.key == "n" || t.key.starts_with('c')));
        assert_eq!(jam("s".into(), &ann.txt), Some(NearbyJam { service: "s".into(), host: "Pixel".into(), link: link.clone() }));
        let not_an_invite = jam_announcement("Pixel", "https://example.com/");
        assert_eq!(jam("s".into(), &not_an_invite.txt), None, "only an invite nori joins");
        assert_ne!(jam_announcement("Pixel", &format!("{link}x")).name, ann.name);
    }

    #[test]
    fn a_door_is_an_ipv4_address_and_the_port() {
        let hosts = ["192.168.0.4", "fe80::1", "nonsense", "10.0.0.2"].map(String::from);
        assert_eq!(doors(&hosts, 41234), ["192.168.0.4:41234", "10.0.0.2:41234"]);
    }
}
