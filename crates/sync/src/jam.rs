//! A jam's room on the sync server: its key, which names the room and seals every message there, and its
//! host's key, which signs what the host says. The invite carries both after `#`; a guest trusts only
//! what the host's key signed, so no guest can act as the host. Each time the host enters the room it
//! starts a session ([`JamSeal::new_session`]) whose random nonce its words carry. A guest is its own
//! key ([`JamGuest`]) and signs each of its words with it, naming the room, its number there, the host's
//! session and its own growing sequence, so the host knows who said what whatever the server claims.
//! What the host tells one guest alone is sealed to that guest's lock too ([`GuestLock`]), so none but
//! it reads it wherever the server passes it; the jam's state is sealed again with a key only the
//! members let in hold ([`JamEpoch`]). What the members say is the remote's (nori-remote's `JamSaid`);
//! this crate seals it and carries it ([`crate::Syncing::jam_open`]).

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hkdf::Hkdf;
use sha2::Sha256;

use crate::keys::{b64, bytes32, random, Lock, LockKey, RoomName};
use crate::room::Refusal;

/// What the host's signature is made over besides the message: a signature from another context opens
/// nothing here.
const SIGNED: &[u8] = b"nori jam host";

/// What a guest's signature is made over besides its room and the message.
const GUEST: &[u8] = b"nori jam guest";

/// What a host's word to one guest is sealed to that guest's lock with, besides the room.
const PRIVATE: &[u8] = b"nori jam private";

/// The largest sealed word the sync server passes.
pub const JAM_MOST: usize = crate::room::PAYLOAD_MOST;

/// The kinds of word in a room, after the jam's key opens it.
const HOST: u8 = 1;
const HOST_TO_ONE: u8 = 2;
const GUEST_SAID: u8 = 3;

/// A jam's keys as its members hold them: the jam's key, the host's public key, and on the host's device
/// its private key and its session's nonce; this device's lock, and the sequence of what it signed.
pub struct JamSeal {
    key: [u8; 32],
    host: VerifyingKey,
    signer: Option<SigningKey>,
    session: JamSession,
    lock: Lock,
    signed: AtomicU64,
}

/// The nonce of one of the host's sessions in the room, from when it entered until it leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JamSession(pub [u8; 16]);

/// Who signed a word: its member number in the room then, the host's session, and the word's place in
/// the signer's sequence, which only grows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedAs {
    pub by: u32,
    pub session: JamSession,
    pub seq: u64,
}

/// Whose key signed a word: the host's, or guest `id`'s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signed {
    Host(SignedAs),
    Guest { id: String, signed: SignedAs },
}

/// A guest's lock, as its hello names it: what the host says to that guest alone opens only there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestLock(LockKey);

impl GuestLock {
    pub fn from_text(text: &str) -> Option<GuestLock> {
        LockKey::from_text(text).map(GuestLock)
    }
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
        JamSeal { key: random(), host: signer.verifying_key(), signer: Some(signer), session: JamSession(random()), lock: Lock::new(), signed: AtomicU64::new(0) }
    }

    /// The jam an invite names by its key and its host's key, as [`JamSeal::key_text`] and
    /// [`JamSeal::host_text`] wrote them; None for anything else.
    pub fn joining(key: &str, host: &str) -> Option<JamSeal> {
        let host = VerifyingKey::from_bytes(&bytes32(host)?).ok()?;
        if host.is_weak() {
            return None;
        }
        Some(JamSeal { key: bytes32(key)?, host, signer: None, session: JamSession([0; 16]), lock: Lock::new(), signed: AtomicU64::new(0) })
    }

    /// What [`JamSeal::resuming`] makes the seal of a jam hosted here from again: the jam's key and the
    /// host's private key, a secret of this device. None on a guest's.
    pub fn kept_text(&self) -> Option<String> {
        Some(format!("{} {}", b64(&self.key), b64(self.signer.as_ref()?.as_bytes())))
    }

    /// The seal of a jam this device hosted before its app started again, as [`JamSeal::kept_text`] wrote
    /// it. Its words are numbered from `after`, past every one it said before: guests drop a number heard.
    pub fn resuming(kept: &str, after: u64) -> Option<JamSeal> {
        let (key, signer) = kept.split_once(' ')?;
        let signer = SigningKey::from_bytes(&bytes32(signer)?);
        Some(JamSeal { key: bytes32(key)?, host: signer.verifying_key(), signer: Some(signer), session: JamSession(random()), lock: Lock::new(), signed: AtomicU64::new(after) })
    }

    /// The number of the last word this device signed: a word with a higher one is newer.
    pub fn said(&self) -> u64 {
        self.signed.load(Ordering::Relaxed)
    }

    /// The next words are numbered from past `after`.
    pub fn number_from(&self, after: u64) {
        self.signed.fetch_max(after, Ordering::Relaxed);
    }

    pub fn key_text(&self) -> String {
        b64(&self.key)
    }

    pub fn host_text(&self) -> String {
        b64(self.host.as_bytes())
    }

    /// This device's lock, which the host seals what it tells this guest alone to.
    pub fn lock_text(&self) -> String {
        self.lock.key().text()
    }

    /// Even a room member with the invite must not be able to read another guest's ICE addresses.
    pub fn private_offer(&self, host: &GuestLock, sdp: &[u8]) -> Option<Vec<u8>> {
        host.0.seal(sdp, &self.private_info(), None)
    }

    pub fn open_offer(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        self.lock.open(bytes, &self.private_info(), None)
    }

    /// The host's session now.
    pub fn session(&self) -> JamSession {
        self.session
    }

    /// The host entered the room again: a new session, which no guest spoke in yet.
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

    fn head(&self, me: u32, session: JamSession) -> Vec<u8> {
        let seq = self.signed.fetch_add(1, Ordering::Relaxed) + 1;
        [&me.to_le_bytes()[..], &seq.to_le_bytes(), &session.0].concat()
    }

    fn private_info(&self) -> Vec<u8> {
        [PRIVATE, self.room().as_str().as_bytes()].concat()
    }

    /// `plain` as the host, member `me` of the room, says it: signed with the host's key, naming `me`, its
    /// session and the next of its sequence; sealed to guest `to`'s lock first when it is for that guest
    /// alone; then sealed with the jam's key. None on a guest's device, or for a lock nothing seals to.
    pub fn seal(&self, plain: &[u8], me: u32, to: Option<&GuestLock>) -> Option<Vec<u8>> {
        let signer = self.signer.as_ref()?;
        let (kind, plain) = match to {
            Some(GuestLock(lock)) => (HOST_TO_ONE, lock.seal(plain, &self.private_info(), None)?),
            None => (HOST, plain.to_vec()),
        };
        let head = self.head(me, self.session);
        let signature = signer.sign(&[SIGNED, &[kind], &head, &plain].concat()).to_bytes();
        Some(sealed_with(&self.derive(b"nori jam seal"), b"nori jam message", &[&[kind][..], &signature, &head, &plain].concat()))
    }

    /// `plain` as guest `guest`, member `me` of the room, says it in the host's `session`: signed with
    /// its key, naming the room, `me`, that session and the next of its sequence; then sealed with the
    /// jam's key.
    pub fn seal_guest(&self, plain: &[u8], me: u32, guest: &JamGuest, session: JamSession) -> Vec<u8> {
        let id = guest.0.verifying_key().to_bytes();
        let head = self.head(me, session);
        let signature = guest.0.sign(&[GUEST, self.room().as_str().as_bytes(), &id, &head, plain].concat()).to_bytes();
        sealed_with(&self.derive(b"nori jam seal"), b"nori jam message", &[&[GUEST_SAID][..], &id, &signature, &head, plain].concat())
    }

    /// What a member said, and whose key signed it; None for what does not open with the jam's key, is
    /// signed by no key it names, or is the host's to another guest alone.
    pub fn open(&self, sealed: &[u8]) -> Option<(Vec<u8>, Signed)> {
        let body = opened_with(&self.derive(b"nori jam seal"), b"nori jam message", sealed)?;
        let (&kind, rest) = body.split_first()?;
        let head = |head: &[u8]| -> Option<SignedAs> {
            Some(SignedAs { by: u32::from_le_bytes(head[..4].try_into().ok()?), seq: u64::from_le_bytes(head[4..12].try_into().ok()?), session: JamSession(head[12..28].try_into().ok()?) })
        };
        match kind {
            HOST | HOST_TO_ONE => {
                let (signature, head_bytes, plain) = (rest.get(..64)?, rest.get(64..92)?, rest.get(92..)?);
                self.host.verify_strict(&[SIGNED, &[kind], head_bytes, plain].concat(), &Signature::from_slice(signature).ok()?).ok()?;
                let plain = match kind {
                    HOST => plain.to_vec(),
                    _ => self.lock.open(plain, &self.private_info(), None)?,
                };
                Some((plain, Signed::Host(head(head_bytes)?)))
            }
            GUEST_SAID => {
                let (id, signature, head_bytes, plain) = (rest.get(..32)?, rest.get(32..96)?, rest.get(96..124)?, rest.get(124..)?);
                let key = VerifyingKey::from_bytes(id.try_into().ok()?).ok()?;
                key.verify_strict(&[GUEST, self.room().as_str().as_bytes(), id, head_bytes, plain].concat(), &Signature::from_slice(signature).ok()?).ok()?;
                Some((plain.to_vec(), Signed::Guest { id: b64(id), signed: head(head_bytes)? }))
            }
            _ => None,
        }
    }
}

fn sealed_with(key: &[u8; 32], aad: &[u8], plain: &[u8]) -> Vec<u8> {
    let nonce = random::<24>();
    let sealed = XChaCha20Poly1305::new(key.into()).encrypt(&nonce.into(), Payload { msg: plain, aad }).expect("a message fits");
    [&nonce[..], &sealed].concat()
}

fn opened_with(key: &[u8; 32], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let (nonce, body) = sealed.split_first_chunk::<24>()?;
    XChaCha20Poly1305::new(key.into()).decrypt(nonce.into(), Payload { msg: body, aad }).ok()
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

    pub fn seal(&self, plain: &[u8]) -> Vec<u8> {
        sealed_with(&self.0, b"nori jam epoch", plain)
    }

    pub fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        opened_with(&self.0, b"nori jam epoch", sealed)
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
    /// An audio wake on the host ([`crate::Syncing::woke`]), coalesced to at most one per second.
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
            crate::Here { kind: Default::default(), plays: crate::Plays::ServersAndPlugins, copied: Vec::new(), plugins: Vec::new() }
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

        let ann = JamGuest::default();
        assert!(guest.jam_say(None, theirs.seal_guest(b"hello", 0, &ann, seal.session())));
        let heard = sim.until("the guest heard", || said(&host_told).first().cloned());
        assert_eq!(seal.open(&heard), Some((b"hello".to_vec(), Signed::Guest { id: ann.id(), signed: SignedAs { by: 0, session: seal.session(), seq: 1 } })));
        assert!(host.jam_say(None, seal.seal(b"state", 1, None).unwrap()));
        let heard = sim.until("the host heard", || said(&guest_told).first().cloned());
        assert_eq!(theirs.open(&heard), Some((b"state".to_vec(), Signed::Host(SignedAs { by: 1, session: seal.session(), seq: 1 }))));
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
        let wakes = |told: &Told| told.0.lock().unwrap().iter().filter(|h| matches!(h, JamHeard::Woke)).count();
        for _ in 0..50 {
            host.woke();
            guest.woke();
        }
        assert_eq!(wakes(&host_told), 1, "one check of the share for a burst of audio wakes");
        assert_eq!(wakes(&guest_told), 0, "a guest has no share to extend");
        sim.pass(Duration::from_secs(10));
        assert_eq!(wakes(&host_told), 1, "the check sets no timer");
        host.woke();
        assert_eq!(wakes(&host_told), 2);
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
        let seal = |host: &JamSeal, plain: &[u8], me| host.seal(plain, me, None).unwrap();
        assert_eq!(guest.open(&seal(&host, b"state", 4)), Some((b"state".to_vec(), Signed::Host(SignedAs { by: 4, session: first, seq: 1 }))), "the host's words, signed");
        host.new_session();
        assert_ne!(host.session(), first);
        assert_eq!(guest.open(&seal(&host, b"state", 7)).map(|(_, s)| s), Some(Signed::Host(SignedAs { by: 7, session: host.session(), seq: 2 })), "by its number and session then, its sequence grown");
        assert_eq!(guest.seal(b"state", 1, None), None, "a guest signs nothing as the host");

        // Another host with the same jam key (a guest who made itself a key) signs nothing the guest trusts.
        let other = JamSeal::hosting();
        let forger = JamSeal { key: host.key, host: other.host, signer: other.signer, session: host.session, lock: Lock::new(), signed: AtomicU64::new(0) };
        assert_eq!(guest.open(&seal(&forger, b"end", 1)), None, "signed by another key");
        let mut tampered = seal(&host, b"state", 1);
        let at = tampered.len() - 3;
        tampered[at] ^= 1;
        assert_eq!(guest.open(&tampered), None, "tampered");
        let body = opened_with(&host.derive(b"nori jam seal"), b"nori jam message", &seal(&host, b"state", 1)).unwrap();
        let mut other_session = body.clone();
        other_session[80] ^= 1;
        assert_eq!(guest.open(&sealed_with(&host.derive(b"nori jam seal"), b"nori jam message", &other_session)), None, "another session than the host signed");
        let mut renumbered = seal(&host, b"state", 1);
        let body = opened_with(&host.derive(b"nori jam seal"), b"nori jam message", &renumbered).unwrap();
        let mut moved = body.clone();
        moved[65] ^= 2;
        renumbered = sealed_with(&host.derive(b"nori jam seal"), b"nori jam message", &moved);
        assert_eq!(guest.open(&renumbered), None, "another number than the host signed");
        assert_eq!(JamSeal::hosting().open(&seal(&host, b"state", 1)), None, "another jam's key");
        assert!(JamSeal::joining(&host.key_text(), "short").is_none() && JamSeal::joining("short", &host.host_text()).is_none());
        assert!(JamSeal::joining(&host.key_text(), &b64(&[0; 32])).is_none(), "reject a weak signing key");
        assert_ne!(host.room(), JamSeal::hosting().room());
    }

    #[test]
    fn a_guests_word_holds_for_its_key_its_room_its_number_and_the_hosts_session() {
        let host = JamSeal::hosting();
        let guest = JamSeal::joining(&host.key_text(), &host.host_text()).unwrap();
        let ann = JamGuest::default();
        let kept = JamGuest::from_text(&ann.text()).unwrap();
        assert_eq!(kept.id(), ann.id(), "kept, the same member");
        let now = JamSession([1; 16]);
        let said = guest.seal_guest(b"request", 3, &ann, now);
        assert_eq!(host.open(&said), Some((b"request".to_vec(), Signed::Guest { id: ann.id(), signed: SignedAs { by: 3, session: now, seq: 1 } })));
        assert_eq!(guest.open(&guest.seal_guest(b"next", 3, &ann, now)).map(|(_, s)| s), Some(Signed::Guest { id: ann.id(), signed: SignedAs { by: 3, session: now, seq: 2 } }), "its sequence grows");

        let body = opened_with(&host.derive(b"nori jam seal"), b"nori jam message", &said).unwrap();
        let altered = |at: usize| {
            let mut body = body.clone();
            body[at] ^= 1;
            host.open(&sealed_with(&host.derive(b"nori jam seal"), b"nori jam message", &body))
        };
        assert_eq!(altered(1), None, "another guest's id");
        assert_eq!(altered(97), None, "another number");
        assert_eq!(altered(101), None, "another place in its sequence");
        assert_eq!(altered(115), None, "another session of the host's");
        assert_eq!(altered(body.len() - 1), None, "another word");
        let elsewhere = JamSeal::hosting();
        let moved = sealed_with(&elsewhere.derive(b"nori jam seal"), b"nori jam message", &body);
        assert_eq!(elsewhere.open(&moved), None, "another jam");
    }

    #[test]
    fn what_the_host_tells_one_guest_opens_only_with_its_lock() {
        let host = JamSeal::hosting();
        let ann = JamSeal::joining(&host.key_text(), &host.host_text()).unwrap();
        let bo = JamSeal::joining(&host.key_text(), &host.host_text()).unwrap();
        let lock = GuestLock::from_text(&ann.lock_text()).unwrap();
        let said = host.seal(b"key", 0, Some(&lock)).unwrap();
        assert_eq!(ann.open(&said), Some((b"key".to_vec(), Signed::Host(SignedAs { by: 0, session: host.session(), seq: 1 }))));
        assert_eq!(bo.open(&said), None, "another holding the invite reads nothing of it");
        assert!(GuestLock::from_text("short").is_none());
    }

    #[test]
    fn only_an_epochs_key_opens_what_it_sealed() {
        let epoch = JamEpoch::default();
        let told = JamEpoch::from_text(&epoch.text()).unwrap();
        assert_eq!(told.open(&epoch.seal(b"queue")), Some(b"queue".to_vec()));
        assert_eq!(JamEpoch::default().open(&epoch.seal(b"queue")), None, "the next epoch's key");
        assert_eq!(told.open(b"garbage"), None);
    }
}
