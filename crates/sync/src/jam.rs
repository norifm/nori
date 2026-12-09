//! A jam's room on the sync server: its key, which names the room and seals every message there, and its
//! host's key, which signs what the host says. The invite carries both after `#`; a guest trusts only
//! what the host's key signed, so no guest can act as the host. Each time the host enters the room it
//! starts a session ([`JamSeal::new_session`]) whose random nonce its words carry; a guest proves its
//! key on its connection in that session only, since the server numbers connections anew. A guest is
//! its own key ([`JamGuest`]); the jam's state is sealed again with a key only the members let in hold
//! ([`JamEpoch`]). What the members say is the remote's (nori-remote's `JamSaid`); this crate seals it
//! and carries it ([`crate::Syncing::jam_open`]).

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use sha2::Sha256;

use crate::keys::{b64, bytes32, random, unb64, RoomName};
use crate::room::Refusal;

/// What the host's signature is made over besides the message: a signature from another context opens
/// nothing here.
const SIGNED: &[u8] = b"nori jam host";

/// What a guest's proof of its key is made over besides its room and member number.
const GUEST: &[u8] = b"nori jam guest";

/// A jam's keys as its members hold them: the jam's key, the host's public key, and on the host's device
/// its private key, its session's nonce and the sequence of what it signed.
pub struct JamSeal {
    key: [u8; 32],
    host: VerifyingKey,
    signer: Option<SigningKey>,
    session: JamSession,
    signed: AtomicU64,
}

/// The nonce of one of the host's sessions in the room, from when it entered until it leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JamSession(pub [u8; 16]);

/// Who signed a host's word: its member number in the room then, its session, and the word's place in
/// the host's sequence, which only grows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostSigned {
    pub by: u32,
    pub session: JamSession,
    pub seq: u64,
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
        JamSeal { key: random(), host: signer.verifying_key(), signer: Some(signer), session: JamSession(random()), signed: AtomicU64::new(0) }
    }

    /// The jam an invite names by its key and its host's key, as [`JamSeal::key_text`] and
    /// [`JamSeal::host_text`] wrote them; None for anything else.
    pub fn joining(key: &str, host: &str) -> Option<JamSeal> {
        Some(JamSeal { key: bytes32(key)?, host: VerifyingKey::from_bytes(&bytes32(host)?).ok()?, signer: None, session: JamSession([0; 16]), signed: AtomicU64::new(0) })
    }

    pub fn key_text(&self) -> String {
        b64(&self.key)
    }

    pub fn host_text(&self) -> String {
        b64(self.host.as_bytes())
    }

    /// The host's session now.
    pub fn session(&self) -> JamSession {
        self.session
    }

    /// The host entered the room again: a new session, which no guest proved itself in yet.
    pub fn new_session(&mut self) {
        self.session = JamSession(random());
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

    /// `plain` as member `me` of the room says it: on the host's device signed with the host's key,
    /// naming `me`, its session and the next of its sequence; then sealed with the jam's key.
    pub fn seal(&self, plain: &[u8], me: u32) -> Vec<u8> {
        let body = match &self.signer {
            Some(signer) => {
                let seq = self.signed.fetch_add(1, Ordering::Relaxed) + 1;
                let head = [&me.to_le_bytes()[..], &seq.to_le_bytes(), &self.session.0].concat();
                let signature = signer.sign(&[SIGNED, &head, plain].concat()).to_bytes();
                [&[1u8][..], &signature, &head, plain].concat()
            }
            None => [&[0u8][..], plain].concat(),
        };
        sealed_with(&self.derive(b"nori jam seal"), b"nori jam message", &body)
    }

    /// What a member said, and who signed it when the pinned host key did; None for what does not open
    /// with the jam's key, or carries a signature that is not the host's.
    pub fn open(&self, sealed: &[u8]) -> Option<(Vec<u8>, Option<HostSigned>)> {
        let body = opened_with(&self.derive(b"nori jam seal"), b"nori jam message", sealed)?;
        match body.split_first()? {
            (0, plain) => Some((plain.to_vec(), None)),
            (1, rest) => {
                let (signature, head, plain) = (rest.get(..64)?, rest.get(64..92)?, rest.get(92..)?);
                let signature = Signature::from_slice(signature).ok()?;
                self.host.verify(&[SIGNED, head, plain].concat(), &signature).ok()?;
                let by = u32::from_le_bytes(head[..4].try_into().ok()?);
                let seq = u64::from_le_bytes(head[4..12].try_into().ok()?);
                let session = JamSession(head[12..].try_into().ok()?);
                Some((plain.to_vec(), Some(HostSigned { by, session, seq })))
            }
            _ => None,
        }
    }
}

fn sealed_with(key: &[u8; 32], aad: &[u8], plain: &[u8]) -> Vec<u8> {
    let nonce = random::<24>();
    let sealed = XChaCha20Poly1305::new(key.into()).encrypt(XNonce::from_slice(&nonce), Payload { msg: plain, aad }).expect("a message fits");
    [&nonce[..], &sealed].concat()
}

fn opened_with(key: &[u8; 32], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let (nonce, body) = (sealed.get(..24)?, sealed.get(24..)?);
    XChaCha20Poly1305::new(key.into()).decrypt(XNonce::from_slice(nonce), Payload { msg: body, aad }).ok()
}

/// A jam guest's own key, kept so the guest is the same member when it comes back. Its public key is
/// its member id; the host binds the guest's roles to it.
pub struct JamGuest(SigningKey);

impl Default for JamGuest {
    fn default() -> JamGuest {
        JamGuest(SigningKey::from_bytes(&random()))
    }
}

impl JamGuest {
    /// The guest [`JamGuest::text`] wrote.
    pub fn from_text(text: &str) -> Option<JamGuest> {
        Some(JamGuest(SigningKey::from_bytes(&bytes32(text)?)))
    }

    /// Its private key, to keep.
    pub fn text(&self) -> String {
        b64(self.0.as_bytes())
    }

    /// Its member id.
    pub fn id(&self) -> String {
        b64(self.0.verifying_key().as_bytes())
    }

    /// Its proof that member `me` of room `room` is it in the host's `session`: no other connection,
    /// nor one the server numbers alike later, can show it.
    pub fn proof(&self, room: &RoomName, me: u32, session: JamSession) -> String {
        b64(&self.0.sign(&guest_proven(room, me, session)).to_bytes())
    }
}

fn guest_proven(room: &RoomName, me: u32, session: JamSession) -> Vec<u8> {
    [GUEST, room.as_str().as_bytes(), &me.to_le_bytes(), &session.0].concat()
}

/// Whether `proof` shows that member `me` of room `room` holds the key of guest `id` in the host's
/// `session` ([`JamGuest::proof`]).
pub fn guest_proves(id: &str, room: &RoomName, me: u32, session: JamSession, proof: &str) -> bool {
    let key = bytes32(id).and_then(|k| VerifyingKey::from_bytes(&k).ok());
    let signature = unb64(proof).and_then(|s| Signature::from_slice(&s).ok());
    matches!((key, signature), (Some(key), Some(signature)) if key.verify(&guest_proven(room, me, session), &signature).is_ok())
}

/// The key the jam's state is sealed with for the guests let in. The host tells each one let in, alone,
/// and makes a new one when it sends one out.
pub struct JamEpoch([u8; 32]);

impl Default for JamEpoch {
    fn default() -> JamEpoch {
        JamEpoch(random())
    }
}

impl JamEpoch {
    pub fn from_text(text: &str) -> Option<JamEpoch> {
        bytes32(text).map(JamEpoch)
    }

    pub fn text(&self) -> String {
        b64(&self.0)
    }

    pub fn seal(&self, plain: &[u8]) -> String {
        b64(&sealed_with(&self.0, b"nori jam epoch", plain))
    }

    pub fn open(&self, sealed: &str) -> Option<Vec<u8>> {
        opened_with(&self.0, b"nori jam epoch", &unb64(sealed)?)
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

        assert!(guest.jam_say(None, theirs.seal(b"hello", 0)));
        let heard = sim.until("the guest heard", || said(&host_told).first().cloned());
        assert_eq!(seal.open(&heard), Some((b"hello".to_vec(), None)));
        assert!(host.jam_say(None, seal.seal(b"state", 1)));
        let heard = sim.until("the host heard", || said(&guest_told).first().cloned());
        assert_eq!(theirs.open(&heard), Some((b"state".to_vec(), Some(HostSigned { by: 1, session: seal.session(), seq: 1 }))));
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
        let mut host = host;
        let first = host.session();
        assert_eq!(guest.open(&host.seal(b"state", 4)), Some((b"state".to_vec(), Some(HostSigned { by: 4, session: first, seq: 1 }))), "the host's words, signed");
        host.new_session();
        assert_ne!(host.session(), first);
        assert_eq!(guest.open(&host.seal(b"state", 7)).and_then(|(_, s)| s), Some(HostSigned { by: 7, session: host.session(), seq: 2 }), "by its number and session then, its sequence grown");
        assert_eq!(host.open(&guest.seal(b"request", 2)), Some((b"request".to_vec(), None)), "a guest's, not signed");

        // Another host with the same jam key (a guest who made itself a key) signs nothing the guest trusts.
        let other = JamSeal::hosting();
        let forger = JamSeal { key: host.key, host: other.host, signer: other.signer, session: host.session, signed: AtomicU64::new(0) };
        assert_eq!(guest.open(&forger.seal(b"end", 1)), None, "signed by another key");
        let mut tampered = host.seal(b"state", 1);
        let at = tampered.len() - 3;
        tampered[at] ^= 1;
        assert_eq!(guest.open(&tampered), None, "tampered");
        let body = opened_with(&host.derive(b"nori jam seal"), b"nori jam message", &host.seal(b"state", 1)).unwrap();
        let mut other_session = body.clone();
        other_session[80] ^= 1;
        assert_eq!(guest.open(&sealed_with(&host.derive(b"nori jam seal"), b"nori jam message", &other_session)), None, "another session than the host signed");
        let mut renumbered = host.seal(b"state", 1);
        let body = opened_with(&host.derive(b"nori jam seal"), b"nori jam message", &renumbered).unwrap();
        let mut moved = body.clone();
        moved[65] ^= 2;
        renumbered = sealed_with(&host.derive(b"nori jam seal"), b"nori jam message", &moved);
        assert_eq!(guest.open(&renumbered), None, "another number than the host signed");
        assert_eq!(JamSeal::hosting().open(&host.seal(b"state", 1)), None, "another jam's key");
        assert!(JamSeal::joining(&host.key_text(), "short").is_none() && JamSeal::joining("short", &host.host_text()).is_none());
        assert_ne!(host.room(), JamSeal::hosting().room());
    }

    #[test]
    fn a_guests_proof_holds_for_its_key_its_room_and_its_connection_only() {
        let room = JamSeal::hosting().room();
        let ann = JamGuest::default();
        let kept = JamGuest::from_text(&ann.text()).unwrap();
        assert_eq!(kept.id(), ann.id(), "kept, the same member");
        let (now, before) = (JamSession([1; 16]), JamSession([2; 16]));
        let proof = ann.proof(&room, 3, now);
        assert!(guest_proves(&ann.id(), &room, 3, now, &proof));
        assert!(!guest_proves(&ann.id(), &room, 4, now, &proof), "another connection");
        assert!(!guest_proves(&ann.id(), &room, 3, before, &proof), "the host's other session: the server numbers connections anew");
        assert!(!guest_proves(&ann.id(), &JamSeal::hosting().room(), 3, now, &proof), "another jam");
        assert!(!guest_proves(&JamGuest::default().id(), &room, 3, now, &proof), "another guest's id");
        assert!(!guest_proves("bo", &room, 3, now, &proof) && !guest_proves(&ann.id(), &room, 3, now, "x"));
    }

    #[test]
    fn only_an_epochs_key_opens_what_it_sealed() {
        let epoch = JamEpoch::default();
        let told = JamEpoch::from_text(&epoch.text()).unwrap();
        assert_eq!(told.open(&epoch.seal(b"queue")), Some(b"queue".to_vec()));
        assert_eq!(JamEpoch::default().open(&epoch.seal(b"queue")), None, "the next epoch's key");
        assert_eq!(told.open("garbage"), None);
    }
}
