//! The group key and what it seals, and the one-time locks two devices pair with. Every primitive is an
//! audited crate's: XChaCha20-Poly1305, HKDF-SHA256 and SHA-256 (RustCrypto), HPKE (RFC 9180) over X25519
//! (x25519-dalek).

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use hkdf::Hkdf;
use hpke::{Deserializable, Kem as _, OpModeR, OpModeS, Serializable};
use sha2::Sha256;

type Kem = hpke::kem::X25519HkdfSha256;
type Kdf = hpke::kdf::HkdfSha256;
type Aead1 = hpke::aead::ChaCha20Poly1305;

/// `N` random bytes from the system.
pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    getrandom::fill(&mut b).expect("the system has randomness");
    b
}

/// HPKE's and SPAKE2's randomness, from the system. SPAKE2 still asks through the older traits.
pub(crate) struct System;

impl rand_core::TryRng for System {
    type Error = std::convert::Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        Ok(u32::from_le_bytes(random()))
    }
    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        Ok(u64::from_le_bytes(random()))
    }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
        getrandom::fill(dst).expect("the system has randomness");
        Ok(())
    }
}

impl rand_core::TryCryptoRng for System {}

impl rand_core_06::RngCore for System {
    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes(random())
    }
    fn next_u64(&mut self) -> u64 {
        u64::from_le_bytes(random())
    }
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        getrandom::fill(dest).expect("the system has randomness");
    }
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core_06::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}

impl rand_core_06::CryptoRng for System {}

pub(crate) fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn unb64(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

/// 32 bytes from their base64url text (43 characters); None for anything else.
pub(crate) fn bytes32(text: &str) -> Option<[u8; 32]> {
    (text.len() == 43).then(|| unb64(text)?.try_into().ok()).flatten()
}

/// A room on the sync server: 32 bytes as 43 base64url characters. Whoever knows it may join.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RoomName(String);

impl RoomName {
    /// A new random room, for a meeting.
    pub fn random() -> RoomName {
        RoomName(b64(&random::<32>()))
    }

    /// The room named by 32 bytes, a fingerprint of what names it.
    pub(crate) fn from_bytes(bytes: &[u8; 32]) -> RoomName {
        RoomName(b64(bytes))
    }

    /// `text` when it is a room's name.
    pub fn parse(text: &str) -> Option<RoomName> {
        bytes32(text).map(|_| RoomName(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A private sync server's auth key, which its operator makes there and types into nori on each device: 24
/// random characters and one that checks them. The server is given only a hash of [`AuthKey::access`], so
/// what the other secrets made from the key seal stays closed to it. The server project's PROTOCOL.md has
/// the format.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct AuthKey(String);

impl std::fmt::Debug for AuthKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthKey(…)")
    }
}

impl AuthKey {
    const LENGTH: usize = 25;

    /// The key `typed` is, spaces, dashes and either case allowed; None for one with a typo.
    pub(crate) fn parse(typed: &str) -> Option<AuthKey> {
        let key: String = typed.chars().filter(|c| !c.is_whitespace() && *c != '-').map(|c| c.to_ascii_uppercase()).collect();
        let alphabet = crate::short::ALPHABET;
        if key.len() != Self::LENGTH || !key.bytes().all(|c| alphabet.contains(&c)) {
            return None;
        }
        let (random, check) = key.split_at(Self::LENGTH - 1);
        (check.as_bytes() == [alphabet[usize::from(sha256(random.as_bytes())[0]) % alphabet.len()]]).then_some(AuthKey(key))
    }

    /// As the server printed it: five groups of five.
    pub(crate) fn text(&self) -> String {
        self.0.as_bytes().chunks(5).map(|g| std::str::from_utf8(g).expect("ASCII")).collect::<Vec<_>>().join("-")
    }

    fn derive(&self, what: &[u8]) -> [u8; 32] {
        let mut out = [0; 32];
        Hkdf::<Sha256>::new(None, self.0.as_bytes()).expand(what, &mut out).expect("32 bytes is a valid HKDF length");
        out
    }

    /// What every connection to the server presents.
    pub(crate) fn access(&self) -> String {
        b64(&self.derive(b"nori sync access"))
    }

    /// The room where the operator's devices find their group (home.rs).
    pub(crate) fn home(&self) -> RoomName {
        RoomName(b64(&self.derive(b"nori sync home room")))
    }

    /// What seals the home room's kept copy.
    pub(crate) fn home_seal(&self) -> GroupKey {
        GroupKey(self.derive(b"nori sync home seal"))
    }

    /// The home room's write secret.
    pub(crate) fn home_secret(&self) -> [u8; 32] {
        self.derive(b"nori sync home secret")
    }
}

/// The key every device of a group holds; the server never has it.
#[derive(Clone, PartialEq, Eq)]
pub struct GroupKey([u8; 32]);

impl std::fmt::Debug for GroupKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GroupKey(…)")
    }
}

/// What a group key's seal is for: a sealed message opens only as what it was sealed as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sealed {
    /// Said by one device of the group to the others.
    Message,
    /// The kept copy on the server.
    Copy,
    /// The home room's word on which group is the operator's (home.rs).
    Home,
    /// One part of a message too large for the server to pass whole.
    Part,
    Rotation,
    /// The devices that left a group without a kept copy.
    Departures,
    LibraryRequest,
    LibraryReply,
    JamHandoff,
}

impl GroupKey {
    pub(crate) fn new() -> GroupKey {
        GroupKey(random())
    }

    pub(crate) fn from_text(text: &str) -> Option<GroupKey> {
        bytes32(text).map(GroupKey)
    }

    pub(crate) fn text(&self) -> String {
        b64(&self.0)
    }

    pub(crate) fn device_lock(&self) -> Lock {
        Lock::from_seed(&self.0)
    }

    fn derive(&self, what: &[u8]) -> [u8; 32] {
        let mut out = [0; 32];
        Hkdf::<Sha256>::new(None, &self.0).expand(what, &mut out).expect("32 bytes is a valid HKDF length");
        out
    }

    /// The group room: a one-way fingerprint of the key.
    pub fn room(&self) -> RoomName {
        RoomName(b64(&self.derive(b"nori sync room")))
    }

    /// What the group's devices with synced profile `profile` open sign their requests to each other's
    /// LAN doors with, and announce those doors by: 32 bytes, hex.
    pub(crate) fn lan_secret(&self, profile: &str) -> String {
        self.derive(format!("nori lan door {profile}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// What the kept copy's puts and deletes present; the server learns it with the first put.
    pub(crate) fn copy_secret(&self) -> [u8; 32] {
        self.derive(b"nori sync copy secret")
    }

    /// The room of the note that says which devices left a group without a kept copy (parting.rs).
    pub(crate) fn departures_room(&self) -> RoomName {
        RoomName(b64(&self.derive(b"nori sync departures room")))
    }

    /// What that note's saves present.
    pub(crate) fn departures_secret(&self) -> [u8; 32] {
        self.derive(b"nori sync departures secret")
    }

    /// `plain` sealed as `what`: a random nonce, then the ciphertext and its tag.
    pub(crate) fn seal(&self, what: Sealed, plain: &[u8]) -> Vec<u8> {
        let cipher = XChaCha20Poly1305::new(&self.derive(b"nori sync seal").into());
        let nonce = random::<24>();
        let sealed = cipher.encrypt(&nonce.into(), Payload { msg: plain, aad: what.aad() }).expect("a message fits");
        [&nonce[..], &sealed].concat()
    }

    /// What [`GroupKey::seal`] sealed as `what` with this key; None for anything else.
    pub(crate) fn open(&self, what: Sealed, sealed: &[u8]) -> Option<Vec<u8>> {
        let (nonce, body) = sealed.split_first_chunk::<24>()?;
        let cipher = XChaCha20Poly1305::new(&self.derive(b"nori sync seal").into());
        cipher.decrypt(nonce.into(), Payload { msg: body, aad: what.aad() }).ok()
    }

    /// A short check that a device holds this key, bound to `lock`; it tells nothing about the key.
    pub(crate) fn tag(&self, lock: &LockKey) -> String {
        let mut out = [0; 16];
        Hkdf::<Sha256>::new(Some(&lock.0), &self.0).expand(b"nori sync member tag", &mut out).expect("16 bytes is a valid HKDF length");
        b64(&out)
    }
}

impl Sealed {
    fn aad(self) -> &'static [u8] {
        match self {
            Sealed::Message => b"nori sync message",
            Sealed::Copy => b"nori sync copy",
            Sealed::Home => b"nori sync home",
            Sealed::Part => b"nori sync part",
            Sealed::Rotation => b"nori sync rotation v1",
            Sealed::Departures => b"nori sync departures v1",
            Sealed::LibraryRequest => b"nori library request",
            Sealed::LibraryReply => b"nori library reply",
            Sealed::JamHandoff => b"nori jam handoff",
        }
    }
}

/// Only a paired device with this profile open can read library traffic. Even two requests
/// for the same range have different nonces, so an earlier answer cannot stand in for a new one.
pub struct LibraryKey(GroupKey);

impl LibraryKey {
    pub(crate) fn new(group: &GroupKey, profile: &str) -> Self {
        Self(GroupKey(group.derive(format!("nori library {profile}").as_bytes())))
    }

    pub fn request(&self, plain: &[u8]) -> Vec<u8> {
        self.0.seal(Sealed::LibraryRequest, plain)
    }

    /// The request id lets the owner recognize a transport retry of the same authenticated edit.
    pub fn answer(&self, request: &[u8], read: impl FnOnce([u8; 24], &[u8]) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
        let plain = self.0.open(Sealed::LibraryRequest, request)?;
        let id = request.get(..24)?.try_into().ok()?;
        let mut reply = request[..24].to_vec();
        reply.extend(read(id, &plain)?);
        Some(self.0.seal(Sealed::LibraryReply, &reply))
    }

    pub fn reply(&self, request: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
        let plain = self.0.open(Sealed::LibraryReply, sealed)?;
        Some(plain.strip_prefix(request.get(..24)?)?.to_vec())
    }
}

/// Seals a jam handed from one device of the group to another, its host's private key in it: a device's
/// door is plain HTTP. It opens only for the profile, the device and the command it was sealed for.
pub struct HandoffKey(GroupKey);

impl HandoffKey {
    pub(crate) fn new(group: &GroupKey, profile: &str) -> Self {
        Self(GroupKey(group.derive(format!("nori jam handoff {profile}").as_bytes())))
    }

    fn of(&self, to: &str, command: u64) -> GroupKey {
        GroupKey(self.0.derive(format!("{command} {to}").as_bytes()))
    }

    /// `jam` for device `to` alone, brought by command `command`.
    pub fn seal(&self, to: &str, command: u64, jam: &[u8]) -> String {
        b64(&self.of(to, command).seal(Sealed::JamHandoff, jam))
    }

    /// What device `to` says it took `jam` (which jam, and whose turn at hosting it) with command
    /// `command` by: only a device of the group can, and it names no other offer.
    pub fn receipt(&self, to: &str, command: u64, jam: &str) -> String {
        b64(&self.of(to, command).derive(format!("taken {jam}").as_bytes()))
    }

    /// What [`HandoffKey::seal`] sealed for this device `me`; None for anything else.
    pub fn open(&self, me: &str, command: u64, sealed: &str) -> Option<Vec<u8>> {
        self.of(me, command).open(Sealed::JamHandoff, &unb64(sealed)?)
    }
}

/// A one-time lock: anyone may seal to its [`LockKey`], only this opens. Each side of a pairing makes one.
pub struct Lock {
    secret: <Kem as hpke::Kem>::PrivateKey,
    key: LockKey,
}

/// A lock's public half, as a pairing code carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockKey([u8; 32]);

impl Lock {
    pub(crate) fn new() -> Lock {
        Lock::from_seed(&random())
    }

    fn from_seed(seed: &[u8; 32]) -> Lock {
        let (secret, public) = Kem::derive_keypair(seed);
        Lock { secret, key: LockKey(public.to_bytes().into()) }
    }

    pub(crate) fn key(&self) -> &LockKey {
        &self.key
    }

    /// What [`LockKey::seal`] sealed to this lock with `info`, and from `from`'s lock when it is named;
    /// None for anything else.
    pub(crate) fn open(&self, sealed: &[u8], info: &[u8], from: Option<&LockKey>) -> Option<Vec<u8>> {
        let (encapped, body) = (sealed.get(..32)?, sealed.get(32..)?);
        let encapped = <Kem as hpke::Kem>::EncappedKey::from_bytes(encapped).ok()?;
        let mode = match from {
            Some(from) => OpModeR::Auth(from.public()?),
            None => OpModeR::Base,
        };
        hpke::single_shot_open::<Aead1, Kdf, Kem>(&mode, &self.secret, &encapped, info, body, &[]).ok()
    }
}

impl LockKey {
    pub(crate) fn from_text(text: &str) -> Option<LockKey> {
        bytes32(text).map(LockKey)
    }

    pub(crate) fn text(&self) -> String {
        b64(&self.0)
    }

    pub(crate) fn bytes(&self) -> &[u8; 32] {
        &self.0
    }

    fn public(&self) -> Option<<Kem as hpke::Kem>::PublicKey> {
        <Kem as hpke::Kem>::PublicKey::from_bytes(&self.0).ok()
    }

    /// `plain` sealed to this lock with `info`, which it opens only with, and from `from` when named, so
    /// that it opens only as from that lock: the encapsulated key, then the ciphertext. None for a lock
    /// no key seals to (a low-order point).
    pub(crate) fn seal(&self, plain: &[u8], info: &[u8], from: Option<&Lock>) -> Option<Vec<u8>> {
        let mode = match from {
            Some(from) => OpModeS::Auth((from.secret.clone(), from.key.public()?)),
            None => OpModeS::Base,
        };
        let (encapped, sealed) = hpke::single_shot_seal_with_rng::<Aead1, Kdf, Kem>(&mode, &self.public()?, info, plain, &[], &mut System).ok()?;
        Some([&encapped.to_bytes()[..], &sealed].concat())
    }
}

/// SHA-256 of `bytes`, as the server names a kept copy.
pub(crate) fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    Sha256::digest(bytes).into()
}

/// SHA-256 of `parts`, each after its length, so no two lists of parts hash alike.
pub(crate) fn digest(parts: &[&[u8]]) -> [u8; 32] {
    use sha2::Digest;
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u32).to_be_bytes());
        hash.update(part);
    }
    hash.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_seal_opens_only_with_its_key_as_what_it_was_sealed_as() {
        let (key, other) = (GroupKey::new(), GroupKey::new());
        let sealed = key.seal(Sealed::Message, b"hello");
        assert_eq!(key.open(Sealed::Message, &sealed).as_deref(), Some(&b"hello"[..]));
        assert_eq!(other.open(Sealed::Message, &sealed), None, "another group's key");
        assert_eq!(key.open(Sealed::Copy, &sealed), None, "a message is no kept copy");
        let mut tampered = sealed.clone();
        tampered[30] ^= 1;
        assert_eq!(key.open(Sealed::Message, &tampered), None, "tampered");
        assert_eq!(key.open(Sealed::Message, &sealed[..20]), None, "cut short");
        assert_ne!(key.seal(Sealed::Message, b"hello"), sealed, "a new nonce each time");
    }

    #[test]
    fn a_jam_handed_over_opens_only_for_its_device_and_command() {
        let group = GroupKey([7; 32]);
        let key = HandoffKey::new(&group, "home");
        let jam = b"\x81\xa3jam\xc3";
        let sealed = key.seal("desk", 7, jam);
        assert_eq!(key.open("desk", 7, &sealed).as_deref(), Some(jam.as_slice()));
        assert_eq!(key.open("tv", 7, &sealed), None, "another device");
        assert_eq!(key.open("desk", 8, &sealed), None, "another command");
        assert_eq!(HandoffKey::new(&group, "work").open("desk", 7, &sealed), None, "another profile");
        assert_eq!(HandoffKey::new(&GroupKey::new(), "home").open("desk", 7, &sealed), None, "another group");
        let receipt = key.receipt("desk", 7, "room 2");
        // A receiving device on a different version must return the same receipt.
        assert_eq!(receipt, "_7zMCrsFbbyVYfBub2Ad35z8duf5QYXlcg5CjditVvo");
        for other in [key.receipt("tv", 7, "room 2"), key.receipt("desk", 8, "room 2"), key.receipt("desk", 7, "room 4"), HandoffKey::new(&GroupKey::new(), "home").receipt("desk", 7, "room 2")] {
            assert_ne!(receipt, other);
        }
    }

    #[test]
    fn library_replies_belong_to_one_profile_and_one_read() {
        let group = GroupKey::new();
        let library = LibraryKey::new(&group, "desktop");
        let read = library.request(b"song");
        let reply = library.answer(&read, |_, request| (request == b"song").then(|| b"audio".to_vec())).unwrap();
        assert_eq!(library.reply(&read, &reply).unwrap(), b"audio");
        assert!(library.reply(&library.request(b"song"), &reply).is_none());
        assert!(library.reply(&read, &read).is_none());
        assert!(LibraryKey::new(&group, "other").answer(&read, |_, _| panic!()).is_none());
        assert!(LibraryKey::new(&GroupKey::new(), "desktop").reply(&read, &reply).is_none());
        let mut tampered = read;
        tampered[24] ^= 1;
        assert!(library.answer(&tampered, |_, _| panic!()).is_none());
    }

    #[test]
    fn the_room_is_a_fingerprint_of_the_key() {
        let key = GroupKey::new();
        let room = key.room();
        assert_eq!(room.as_str().len(), 43);
        assert_eq!(RoomName::parse(room.as_str()), Some(room.clone()));
        assert_eq!(GroupKey::from_text(&key.text()).unwrap().room(), room, "the same key, the same room");
        assert_ne!(GroupKey::new().room(), room);
        assert!(!room.as_str().contains(&key.text()) && room.as_str() != key.text());
        assert_ne!(key.copy_secret(), key.derive(b"nori sync seal"), "each use its own key");
    }

    /// The server project's PROTOCOL.md gives the same example: what a device presents must be what the
    /// server's hash was made from.
    #[test]
    fn an_auth_key_reads_however_it_is_typed_and_a_typo_does_not() {
        let key = AuthKey::parse("34567-89ABC-DEFGH-JKMNP-QRSTH").unwrap();
        assert_eq!(key.access(), "s8jlUKVH7Bn_gdKo0u2nb_XQh7pUYqKs-wGrFjQ4ts0");
        for typed in [" 34567 89abc\tdefgh jkmnp qrsth\n", "3456789ABCDEFGHJKMNPQRSTH", "34567-89ABC-DEFGH-JKMNP-QRSTH"] {
            assert_eq!(AuthKey::parse(typed), Some(key.clone()), "{typed:?}");
        }
        assert_eq!(key.text(), "34567-89ABC-DEFGH-JKMNP-QRSTH");
        for typo in ["", "34567-89ABC-DEFGH-JKMNP-QRST", "34567-89ABC-DEFGH-JKMNP-QRSTHH", "34567-89ABC-DEFGH-JKMNP-QRSTJ", "34567-89ABC-DEFGH-JKMNP-QRTSH", "34567-89ABC-DEFGH-JKMNP-QRS0H", "ä4567-89ABC-DEFGH-JKMNP-QRSTH", "ſ4567-89ABC-DEFGH-JKMNP-QRSTH"] {
            assert_eq!(AuthKey::parse(typo), None, "{typo:?}");
        }
        assert_eq!(RoomName::parse(key.home().as_str()), Some(key.home()));
        let made = [key.access(), key.home().as_str().to_string(), key.home_seal().text(), b64(&key.home_secret())];
        assert!(made.iter().enumerate().all(|(i, a)| made[i + 1..].iter().all(|b| a != b)), "each use its own secret");
    }

    #[test]
    fn a_seal_to_a_lock_opens_only_with_that_lock_for_its_context_and_sender() {
        let (lock, other, sender) = (Lock::new(), Lock::new(), Lock::new());
        let sealed = lock.key().seal(b"key", b"here", None).unwrap();
        assert_eq!(lock.open(&sealed, b"here", None).as_deref(), Some(&b"key"[..]));
        assert_eq!(other.open(&sealed, b"here", None), None, "another lock");
        assert_eq!(lock.open(&sealed, b"there", None), None, "another context");
        let mut tampered = sealed.clone();
        tampered[40] ^= 1;
        assert_eq!(lock.open(&tampered, b"here", None), None, "tampered");
        assert_eq!(LockKey::from_text(&lock.key().text()), Some(lock.key().clone()));
        let from = lock.key().seal(b"key", b"here", Some(&sender)).unwrap();
        assert_eq!(lock.open(&from, b"here", Some(sender.key())).as_deref(), Some(&b"key"[..]));
        assert_eq!(lock.open(&from, b"here", Some(other.key())), None, "not from that lock");
        assert_eq!(lock.open(&sealed, b"here", Some(sender.key())), None, "from no lock");
    }

    #[test]
    fn a_digest_tells_where_its_parts_end() {
        assert_ne!(digest(&[b"ab", b"c"]), digest(&[b"a", b"bc"]));
        // SHA-256 of 00000002 6162 00000001 63, as compared by two pairing clients.
        assert_eq!(b64(&digest(&[b"ab", b"c"])), "8pOfkDAW5bspseSmHNvTdiIMoDokGAs5mV8tUPLgpkc");
    }

    #[test]
    fn texts_that_are_not_32_bytes_are_refused() {
        for text in ["", "abc", &"A".repeat(42), &"A".repeat(44), &format!("{}*", "A".repeat(42))] {
            assert_eq!(RoomName::parse(text), None, "{text:?}");
            assert!(GroupKey::from_text(text).is_none(), "{text:?}");
        }
    }
}
