//! The nearby way a pairing code travels. While a new device's pairing screen shows its code, the device
//! announces the code on the local network, with nothing derived from an account or a password: a hash
//! of one could be tested against guesses by anyone on the network. A pairing screen lists every device
//! waiting nearby by its name, and the user picks one there. Nothing is announced or looked for outside a
//! pairing screen, so no device is reached whose user did not open pairing. The two devices then meet
//! through the new device's LAN door rather than the server, and both check the three words. The
//! platform's mDNS and LAN door carry it ([`Nearby`]).

use crate::keys::{b64, digest};

/// The mDNS service type of a device waiting to be paired, as the platforms write it.
pub const SERVICE: &str = "_nori-pair._tcp";

/// The most characters of the code a TXT entry holds; the code takes as many as it needs.
const CHUNK: usize = 200;

/// One TXT entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct NearbyTxt {
    pub key: String,
    pub value: String,
}

/// What a device waiting to be paired announces: its mDNS instance name and TXT entries.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct NearbyAnnouncement {
    pub name: String,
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
    pub link: String,
}

/// The platform's mDNS for pairing. Calls come on any thread, never while sync holds its state.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait Nearby: Send + Sync {
    /// Announces `waiting` as a [`SERVICE`], in place of what was announced before; None withdraws it.
    fn announce(&self, waiting: Option<NearbyAnnouncement>);
    /// Looks for [`SERVICE`]s or stops; what it finds goes to [`crate::Syncing::nearby_found`] and
    /// [`crate::Syncing::nearby_lost`].
    fn browse(&self, on: bool);
    /// Carries pairing's messages to the LAN door of `service`, a device waiting to be paired: what its
    /// door answers ([`crate::Syncing::pair_direct`] there) goes to [`crate::Syncing::nearby_answered`],
    /// or [`crate::Syncing::nearby_unreachable`] when it cannot be reached.
    fn send(&self, service: String, payloads: Vec<Vec<u8>>);
}

/// The announcement of code `link`.
pub(crate) fn announcement(link: &str) -> NearbyAnnouncement {
    let chars: Vec<char> = link.chars().collect();
    let txt = chars.chunks(CHUNK).enumerate().map(|(i, c)| NearbyTxt { key: format!("c{i}"), value: c.iter().collect() }).collect();
    // The instance's name, from its code: the same code announces under the same name.
    let name = format!("nori-pair-{}", &b64(&digest(&[b"nori pair name", link.as_bytes()]))[..12]);
    NearbyAnnouncement { name, txt }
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
        let ann = announcement(&link);
        assert!(ann.txt.iter().all(|t| t.value.len() <= CHUNK), "each entry fits mDNS");
        assert!(ann.txt.iter().all(|t| t.key.starts_with('c')), "the code's parts only");
        assert_eq!(code(&ann.txt), Some(link.clone()));
        assert_eq!(announcement(&link).name, ann.name, "one code, one name");
        assert_ne!(announcement("nori://pair#v=1&y").name, ann.name);
        assert_eq!(code(&[]), None);
    }
}
