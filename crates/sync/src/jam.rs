//! A jam's room on the sync server: its key, which names the room and seals every message there, and its
//! host's key, which signs what the host says. The invite carries both after `#`; a guest trusts only
//! what the pinned host key signed, so no guest can act as the host. What the members say is the
//! remote's (nori-remote's `JamSaid`); this crate seals it and carries it ([`crate::Syncing::jam_open`]).

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use sha2::Sha256;

use crate::keys::{b64, bytes32, random, RoomName};
use crate::room::Refusal;

/// What the host's signature is made over besides the message: a signature from another context opens
/// nothing here.
const SIGNED: &[u8] = b"nori jam host";

/// A jam's keys as its members hold them: the jam's key, the host's public key, and on the host's device
/// its private key.
pub struct JamSeal {
    key: [u8; 32],
    host: VerifyingKey,
    signer: Option<SigningKey>,
}

impl std::fmt::Debug for JamSeal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JamSeal(…)")
    }
}

impl JamSeal {
    /// A new jam, hosted on this device.
    pub fn hosting() -> JamSeal {
        let signer = SigningKey::from_bytes(&random());
        JamSeal { key: random(), host: signer.verifying_key(), signer: Some(signer) }
    }

    /// The jam an invite names by its key and its host's key, as [`JamSeal::key_text`] and
    /// [`JamSeal::host_text`] wrote them; None for anything else.
    pub fn joining(key: &str, host: &str) -> Option<JamSeal> {
        Some(JamSeal { key: bytes32(key)?, host: VerifyingKey::from_bytes(&bytes32(host)?).ok()?, signer: None })
    }

    pub fn key_text(&self) -> String {
        b64(&self.key)
    }

    pub fn host_text(&self) -> String {
        b64(self.host.as_bytes())
    }

    /// Whether this device holds the host's private key.
    pub fn hosts(&self) -> bool {
        self.signer.is_some()
    }

    fn derive(&self, what: &[u8]) -> [u8; 32] {
        let mut out = [0; 32];
        Hkdf::<Sha256>::new(None, &self.key).expand(what, &mut out).expect("32 bytes is a valid HKDF length");
        out
    }

    /// The jam's room: a one-way fingerprint of its key.
    pub fn room(&self) -> RoomName {
        RoomName::parse(&b64(&self.derive(b"nori jam room"))).expect("32 bytes")
    }

    /// The credential the host's LAN door admits the jam's guests by: 32 bytes, hex.
    pub fn door_secret(&self) -> String {
        self.derive(b"nori jam door").iter().map(|b| format!("{b:02x}")).collect()
    }

    /// `plain` as said in the room: signed by the host on its device, then sealed with the jam's key.
    pub fn seal(&self, plain: &[u8]) -> Vec<u8> {
        let body = match &self.signer {
            Some(signer) => [&[1u8][..], &signer.sign(&[SIGNED, plain].concat()).to_bytes(), plain].concat(),
            None => [&[0u8][..], plain].concat(),
        };
        let cipher = XChaCha20Poly1305::new(&self.derive(b"nori jam seal").into());
        let nonce = random::<24>();
        let sealed = cipher.encrypt(XNonce::from_slice(&nonce), Payload { msg: &body, aad: b"nori jam message" }).expect("a message fits");
        [&nonce[..], &sealed].concat()
    }

    /// What a member said, and whether the pinned host key signed it; None for what does not open with
    /// the jam's key, or carries a signature that is not the host's.
    pub fn open(&self, sealed: &[u8]) -> Option<(Vec<u8>, bool)> {
        let (nonce, body) = (sealed.get(..24)?, sealed.get(24..)?);
        let cipher = XChaCha20Poly1305::new(&self.derive(b"nori jam seal").into());
        let body = cipher.decrypt(XNonce::from_slice(nonce), Payload { msg: body, aad: b"nori jam message" }).ok()?;
        match body.split_first()? {
            (0, plain) => Some((plain.to_vec(), false)),
            (1, rest) => {
                let (signature, plain) = (rest.get(..64)?, rest.get(64..)?);
                let signature = Signature::from_slice(signature).ok()?;
                self.host.verify(&[SIGNED, plain].concat(), &signature).ok()?;
                Some((plain.to_vec(), true))
            }
            _ => None,
        }
    }
}

/// What a jam's room said, as [`JamRoom`] is told, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum JamHeard {
    /// In the room afresh as `me`, with `members` there: whatever was heard before is gone.
    Entered { me: u32, members: Vec<u32> },
    Arrived { member: u32 },
    Left { member: u32 },
    /// What `from` said, still sealed ([`JamSeal::open`]).
    Said { from: u32, payload: Vec<u8> },
    /// The sync server's clock less the clock this device's executors read, µs, from an answer that took
    /// `rtt_us` there and back.
    Clock { offset_us: i64, rtt_us: i64 },
    /// Out of the room: let go (a phone paused in the background), dropped until it comes back, or
    /// refused (`refused`).
    Out { refused: Option<Refusal> },
    /// The audio woke the device ([`crate::Syncing::woke`]): what rides on its wakes may go now.
    Woke,
}

/// The core's jam, in its room. Calls come on any thread, in order, never while sync holds its state, so
/// they may call back.
pub trait JamRoom: Send + Sync {
    fn heard(&self, heard: JamHeard);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use nori_tasks::{Native, Tasks};

    use crate::hub::{Hub, HubSockets};
    use crate::{Reach, SyncClient, Syncing};

    struct Told(Mutex<Vec<JamHeard>>);

    impl JamRoom for Told {
        fn heard(&self, heard: JamHeard) {
            self.0.lock().unwrap().push(heard);
        }
    }

    struct Untold;

    impl SyncClient for Untold {
        fn here(&self) -> crate::Here {
            crate::Here { plays: crate::Plays::ServersAndPlugins, copied: Vec::new(), plugins: Vec::new() }
        }
        fn profiles(&self, _: crate::ProfilesSynced) {}
        fn event(&self, _: crate::SyncEvent) {}
        fn changed(&self) {}
    }

    /// A device of `reach` that never paired, on `hub`; its sockets and what its jam hears.
    fn device(hub: &Hub, sim: &Arc<Native>, reach: Reach) -> (Arc<Syncing>, Arc<HubSockets>, Arc<Told>) {
        let net = HubSockets::new(hub, Some(sim.clone()));
        let runs = sim.clone();
        let syncing = Syncing::new(nori_settings::settings_store::Settings::new(), net.clone(), Arc::new(Untold), reach, Box::new(move || runs.clone() as Arc<dyn Tasks>));
        net.tell(&syncing);
        (syncing, net, Arc::new(Told(Mutex::new(Vec::new()))))
    }

    fn said(told: &Told) -> Vec<Vec<u8>> {
        told.0.lock().unwrap().iter().filter_map(|h| if let JamHeard::Said { payload, .. } = h { Some(payload.clone()) } else { None }).collect()
    }

    #[test]
    fn a_jam_meets_in_its_room_unpaired_and_its_paused_host_holds_on_for_a_quarter_hour() {
        let sim = Arc::new(Native::simulated("jam-room", 1_000_000).unwrap());
        let hub = Hub::on(sim.clone());
        let (host, host_net, host_told) = device(&hub, &sim, Reach::Phone);
        let (guest, _, guest_told) = device(&hub, &sim, Reach::Computer);
        let seal = JamSeal::hosting();
        let theirs = JamSeal::joining(&seal.key_text(), &seal.host_text()).unwrap();
        host.foreground(true);
        host.jam_open("https://sync.example".into(), seal.room(), true, host_told.clone());
        guest.jam_open("https://sync.example".into(), theirs.room(), false, guest_told.clone());
        sim.until("both in the room", || (hub.members(&seal.room()) == 2).then_some(()));
        sim.until("the host hears the guest", || host_told.0.lock().unwrap().iter().any(|h| matches!(h, JamHeard::Arrived { .. } | JamHeard::Entered { .. })).then_some(()));

        assert!(guest.jam_say(None, theirs.seal(b"hello")));
        let heard = sim.until("the guest heard", || said(&host_told).first().cloned());
        assert_eq!(seal.open(&heard), Some((b"hello".to_vec(), false)));
        assert!(host.jam_say(None, seal.seal(b"state")));
        let heard = sim.until("the host heard", || said(&guest_told).first().cloned());
        assert_eq!(theirs.open(&heard), Some((b"state".to_vec(), true)));
        guest.jam_time();
        let clock = sim.until("the server's clock", || guest_told.0.lock().unwrap().iter().find_map(|h| if let JamHeard::Clock { offset_us, .. } = h { Some(*offset_us) } else { None }));
        assert!((clock - (sim.unix_ms() * 1000 - sim.now_us())).abs() <= 1_000, "{clock}");

        // Paused in the background: a keep-alive about once a minute, for 15 minutes, then it lets go.
        host.foreground(false);
        let pings = host_net.pings.load(Ordering::Relaxed);
        sim.pass(Duration::from_secs(10 * 60));
        let more = host_net.pings.load(Ordering::Relaxed) - pings;
        assert!((9..=12).contains(&more), "{more} keep-alives in 10 minutes");
        assert_eq!(hub.members(&seal.room()), 2);
        sim.pass(Duration::from_secs(6 * 60));
        assert_eq!(hub.members(&seal.room()), 1, "let go after 15 minutes");
        sim.until("the guest hears it go", || guest_told.0.lock().unwrap().iter().any(|h| matches!(h, JamHeard::Left { .. })).then_some(()));
        assert!(host_told.0.lock().unwrap().contains(&JamHeard::Out { refused: None }), "the host is told it is out");
        host.playing(true);
        sim.until("back in the room when it plays", || (hub.members(&seal.room()) == 2).then_some(()));
        host.woke();
        assert_eq!(host_told.0.lock().unwrap().last(), Some(&JamHeard::Woke), "the jam hears the audio's wakes");
        host.jam_close(&(host_told.clone() as Arc<dyn JamRoom>));
        sim.until("left", || (hub.members(&seal.room()) == 1).then_some(()));
    }

    #[test]
    fn guests_trust_only_what_the_invites_host_signed() {
        let host = JamSeal::hosting();
        let guest = JamSeal::joining(&host.key_text(), &host.host_text()).unwrap();
        assert!(host.hosts() && !guest.hosts());
        assert_eq!(guest.room(), host.room(), "one room");
        assert_eq!(guest.door_secret(), host.door_secret());
        assert_eq!(guest.open(&host.seal(b"state")), Some((b"state".to_vec(), true)), "the host's words, signed");
        assert_eq!(host.open(&guest.seal(b"request")), Some((b"request".to_vec(), false)), "a guest's, not signed");

        // Another host with the same jam key (a guest who made itself a key) signs nothing the guest trusts.
        let other = JamSeal::hosting();
        let forger = JamSeal { key: host.key, host: other.host, signer: other.signer };
        assert_eq!(guest.open(&forger.seal(b"end")), None, "signed by another key");
        let mut tampered = host.seal(b"state");
        let at = tampered.len() - 3;
        tampered[at] ^= 1;
        assert_eq!(guest.open(&tampered), None, "tampered");
        assert_eq!(JamSeal::hosting().open(&host.seal(b"state")), None, "another jam's key");
        assert!(JamSeal::joining(&host.key_text(), "short").is_none() && JamSeal::joining("short", &host.host_text()).is_none());
        assert_ne!(host.room(), JamSeal::hosting().room());
    }
}
