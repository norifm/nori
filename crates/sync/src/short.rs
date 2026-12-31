//! A pairing code short enough to type, for a TV or a terminal: nine characters such as
//! `K7M-2QX-9HD`, shown beside the QR code. Its first four characters only name a meeting room on the
//! sync server; the last five never leave the two devices. In that room the two run SPAKE2 with the
//! whole code as the password, and each proves it holds the same key before anything else is said. Only
//! then does the device that shows the code hand over its pairing link, sealed under that key, and
//! pairing goes on from the link as when it is scanned, the three words included.
//!
//! The room's name comes from the public part alone: if it came from the whole code, the server could
//! try every code offline. A wrong code gives nothing to try offline either: SPAKE2 gives each run one
//! guess. The showing device throws its code away after every attempt, right or wrong, so each code
//! is guessed once, and it stops showing one after [`MOST_ROOMS`] rooms. The server limits joins to
//! a meeting room too.
//!
//! 1. The typing device joins the room. Nobody there: no device shows this code on this server.
//! 2. It sends its SPAKE2 message (`Start`).
//! 3. The showing device answers with its own and its proof of the key (`Answer`).
//! 4. The typing device checks that proof and sends its own (`Proof`).
//! 5. The showing device checks it and sends its link, sealed (`Link`), then shows a new code.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use subtle::ConstantTimeEq;

use crate::keys::{digest, random, RoomName, System};
use crate::pairing::{binary, PairingRefused};
use crate::room::{Asked, Heard, Member, Refusal, Relay, RoomKind, To};

/// What a short code is written in: digits and capitals without the look-alikes 0, O, 1, I and L.
pub(crate) const ALPHABET: &[u8; 31] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
/// The characters that name the room: 31⁴, close to a million rooms, so two codes shown at once on one
/// server rarely meet.
const PUBLIC: usize = 4;
/// The characters only the two devices know: 31⁵, about 28.6 million, one guess each.
const SECRET: usize = 5;
const LENGTH: usize = PUBLIC + SECRET;
/// The rooms one pairing shows codes in, counting each code thrown away after an attempt or found taken.
/// A server that plays the typing device itself gets this many guesses at most.
pub(crate) const MOST_ROOMS: u8 = 6;

const TYPED: &[u8] = b"nori pairing: typed";
const SHOWN: &[u8] = b"nori pairing: shown";

/// A short code: its characters, each one of [`ALPHABET`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShortCode([u8; LENGTH]);

impl ShortCode {
    fn random() -> ShortCode {
        let mut code = [0; LENGTH];
        let mut at = 0;
        while at < LENGTH {
            // 248 is the largest multiple of 31 a byte holds: each character is equally likely.
            for b in random::<16>() {
                if at < LENGTH && b < 248 {
                    code[at] = ALPHABET[usize::from(b % 31)];
                    at += 1;
                }
            }
        }
        ShortCode(code)
    }

    /// `text` as typed: spaces and dashes anywhere, either case. None when it is no short code.
    pub(crate) fn parse(text: &str) -> Option<ShortCode> {
        let chars: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace() && *b != b'-').map(|b| b.to_ascii_uppercase()).collect();
        let code: [u8; LENGTH] = chars.try_into().ok()?;
        code.iter().all(|c| ALPHABET.contains(c)).then_some(ShortCode(code))
    }

    /// As a screen shows it: three groups of three.
    pub(crate) fn text(&self) -> String {
        self.0.chunks(3).map(|g| String::from_utf8_lossy(g).into_owned()).collect::<Vec<_>>().join("-")
    }

    /// The meeting room: a fingerprint of the public part alone.
    pub(crate) fn room(&self) -> RoomName {
        RoomName::from_bytes(&digest(&[b"nori short code room", &self.0[..PUBLIC]]))
    }

    fn password(&self) -> Password {
        Password::new([b"nori short code v1 ".as_slice(), &self.0].concat())
    }
}

/// What the two devices say in the short code's room.
#[derive(Serialize, Deserialize)]
enum Say<'a> {
    /// The typing device's SPAKE2 message.
    Start(#[serde(serialize_with = "binary")] &'a [u8]),
    /// The showing device's SPAKE2 message and its proof of the key.
    Answer {
        #[serde(serialize_with = "binary")]
        message: &'a [u8],
        #[serde(serialize_with = "binary")]
        proof: &'a [u8],
    },
    /// The typing device's proof of the key.
    Proof(#[serde(serialize_with = "binary")] &'a [u8]),
    /// The showing device's pairing link, sealed under the key.
    Link(#[serde(serialize_with = "binary")] &'a [u8]),
}

impl<'a> Say<'a> {
    fn bytes(&self) -> Vec<u8> {
        rmp_serde::to_vec(self).expect("a short code message serializes")
    }

    fn read(payload: &'a [u8]) -> Option<Self> {
        nori_remote::lan::read_body(payload).ok()
    }
}

/// The key both devices came to, and what each use of it is.
struct Agreed {
    key: Vec<u8>,
    room: RoomName,
}

impl Agreed {
    fn derive(&self, what: &[u8]) -> [u8; 32] {
        let mut out = [0; 32];
        Hkdf::<Sha256>::new(Some(self.room.as_str().as_bytes()), &self.key).expand(what, &mut out).expect("32 bytes is a valid HKDF length");
        out
    }

    /// One side's proof: each side's differs, so neither can send the other's back.
    fn proof(&self, side: &[u8]) -> [u8; 32] {
        self.derive(&[b"nori short code proof ", side].concat())
    }

    fn proves(&self, side: &[u8], proof: &[u8]) -> bool {
        bool::from(proof.ct_eq(&self.proof(side)))
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new(&self.derive(b"nori short code link").into())
    }

    fn seal(&self, link: &str) -> Vec<u8> {
        let nonce = random::<24>();
        let sealed = self.cipher().encrypt(&nonce.into(), Payload { msg: link.as_bytes(), aad: b"nori short code link" }).expect("a link fits");
        [&nonce[..], &sealed].concat()
    }

    fn open(&self, sealed: &[u8]) -> Option<String> {
        let (nonce, body) = sealed.split_first_chunk::<24>()?;
        let plain = self.cipher().decrypt(nonce.into(), Payload { msg: body, aad: b"nori short code link" }).ok()?;
        String::from_utf8(plain).ok()
    }
}

/// Where the showing device's code stands.
enum Shown {
    /// Joining its room.
    Joining,
    /// Alone in its room: the code is on screen.
    Open,
    /// `from` started an attempt and was answered under `agreed`; its proof is awaited.
    Answered { from: Member, agreed: Agreed },
}

/// The new device's short code, while it shows its pairing code.
pub(crate) struct Showing {
    code: ShortCode,
    room: RoomName,
    state: Shown,
    /// The rooms this pairing has joined.
    rooms: u8,
}

impl Showing {
    /// Joins the first code's room.
    pub(crate) fn start(relay: &dyn Relay) -> Showing {
        let code = ShortCode::random();
        let room = code.room();
        relay.join(&room, RoomKind::Meeting);
        Showing { code, room, state: Shown::Joining, rooms: 1 }
    }

    pub(crate) fn room(&self) -> &RoomName {
        &self.room
    }

    /// The code to show, once the device waits alone in its room.
    pub(crate) fn text(&self) -> Option<String> {
        (!matches!(self.state, Shown::Joining)).then(|| self.code.text())
    }

    /// Throws the code away and joins a new one's room; None once this pairing joined its last room.
    fn next(self, relay: &dyn Relay) -> Option<Showing> {
        relay.leave(&self.room);
        if self.rooms >= MOST_ROOMS {
            return None;
        }
        let code = ShortCode::random();
        let room = code.room();
        relay.join(&room, RoomKind::Meeting);
        Some(Showing { code, room, state: Shown::Joining, rooms: self.rooms + 1 })
    }

    /// What the server said in the code's room; `link` is the pairing link on screen, which only a device
    /// that proved it holds the code gets. Returns what shows a code next: this one, a new one, or none.
    pub(crate) fn heard(mut self, relay: &dyn Relay, heard: Heard, link: Option<&str>) -> Option<Showing> {
        match heard {
            // Someone is there already: two codes met in one room, or a stranger waits in it.
            Heard::Joined { members, .. } if !members.is_empty() => self.next(relay),
            Heard::Joined { .. } => {
                self.state = Shown::Open;
                Some(self)
            }
            // The room is in its closed hour, or used up its joins: another code.
            Heard::Closed { .. } => self.next(relay),
            // Full: someone took the room before this device's join came.
            Heard::Refused { asked: Asked::Join, reason: Refusal::Limit, .. } => self.next(relay),
            // The server refuses or cannot run rooms now: the QR code still pairs.
            Heard::Refused { asked: Asked::Join, .. } => {
                relay.leave(&self.room);
                None
            }
            Heard::Refused { .. } => self.next(relay),
            Heard::Left { member, .. } => match &self.state {
                // An attempt that ended without its proof was still a guess.
                Shown::Answered { from, .. } if *from == member => self.next(relay),
                _ => Some(self),
            },
            Heard::Message { from, payload, .. } => self.message(relay, from, &payload, link),
            _ => Some(self),
        }
    }

    fn message(mut self, relay: &dyn Relay, from: Member, payload: &[u8], link: Option<&str>) -> Option<Showing> {
        match (Say::read(payload), &self.state, link) {
            (Some(Say::Start(message)), Shown::Open, Some(_)) => {
                let (pake, answer) = Spake2::<Ed25519Group>::start_b_with_rng(&self.code.password(), &Identity::new(TYPED), &Identity::new(SHOWN), System);
                let Ok(key) = pake.finish(message) else { return self.next(relay) };
                let agreed = Agreed { key, room: self.room.clone() };
                relay.send(&self.room, To::Member(from), Say::Answer { message: &answer, proof: &agreed.proof(SHOWN) }.bytes());
                self.state = Shown::Answered { from, agreed };
                Some(self)
            }
            (Some(Say::Proof(proof)), Shown::Answered { from: answered, agreed }, Some(link)) if *answered == from => {
                if agreed.proves(TYPED, proof) {
                    relay.send(&self.room, To::Member(from), Say::Link(&agreed.seal(link)).bytes());
                }
                // Right or wrong, this code had its one attempt.
                self.next(relay)
            }
            // Another member while one attempt is under way, or something this side never asked for.
            _ => Some(self),
        }
    }
}

/// What a typed code came to on the device with the profiles.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Sought {
    /// The showing device's pairing link: take it as a scanned one.
    Link(String),
    Refused(PairingRefused),
}

enum Seek {
    Joining,
    /// Sent its SPAKE2 message to `to`.
    Started { to: Member, pake: Spake2<Ed25519Group> },
    /// Proved it holds the key; the link is awaited.
    Proved { to: Member, agreed: Agreed },
    Done,
}

/// The device with the profiles, looking for the device that shows a typed code.
pub(crate) struct Seeking {
    code: ShortCode,
    room: RoomName,
    /// The server looked on, as the user named it: a code that finds nobody says where it looked.
    server: String,
    state: Seek,
}

impl Seeking {
    /// Joins `code`'s room on `server`, through `relay`.
    pub(crate) fn start(relay: &dyn Relay, code: ShortCode, server: String) -> Seeking {
        let room = code.room();
        relay.join(&room, RoomKind::Meeting);
        Seeking { code, room, server, state: Seek::Joining }
    }

    pub(crate) fn room(&self) -> &RoomName {
        &self.room
    }

    /// Nobody answered in time: no device shows this code here.
    pub(crate) fn unanswered(&self) -> PairingRefused {
        PairingRefused::NoDevice { server: self.server.clone() }
    }

    fn end(&mut self, relay: &dyn Relay, sought: Sought) -> Option<Sought> {
        self.state = Seek::Done;
        relay.leave(&self.room);
        Some(sought)
    }

    /// What the server said; None while the exchange goes on.
    pub(crate) fn heard(&mut self, relay: &dyn Relay, heard: Heard) -> Option<Sought> {
        if *heard.room() != self.room || matches!(self.state, Seek::Done) {
            return None;
        }
        let peer = match self.state {
            Seek::Started { to, .. } | Seek::Proved { to, .. } => Some(to),
            _ => None,
        };
        match heard {
            Heard::Joined { members, .. } => match members.first() {
                None => self.end(relay, Sought::Refused(self.unanswered())),
                Some(&to) => {
                    let (pake, start) = Spake2::<Ed25519Group>::start_a_with_rng(&self.code.password(), &Identity::new(TYPED), &Identity::new(SHOWN), System);
                    relay.send(&self.room, To::Member(to), Say::Start(&start).bytes());
                    self.state = Seek::Started { to, pake };
                    None
                }
            },
            // Past its five minutes, or used up: the device that showed it moved on to another code.
            Heard::Closed { .. } => self.end(relay, Sought::Refused(self.unanswered())),
            // Full: another device is trying this code now, and it will be spent.
            Heard::Refused { asked: Asked::Join, reason: Refusal::Limit, .. } => self.end(relay, Sought::Refused(PairingRefused::Gone)),
            Heard::Refused { reason, .. } => self.end(relay, Sought::Refused(PairingRefused::Server { reason })),
            Heard::Left { member, .. } if Some(member) == peer => self.end(relay, Sought::Refused(PairingRefused::Gone)),
            Heard::Message { from, payload, .. } if Some(from) == peer => self.message(relay, &payload),
            _ => None,
        }
    }

    fn message(&mut self, relay: &dyn Relay, payload: &[u8]) -> Option<Sought> {
        match (Say::read(payload), std::mem::replace(&mut self.state, Seek::Done)) {
            (Some(Say::Answer { message, proof }), Seek::Started { to, pake }) => {
                let agreed = pake.finish(message).ok().map(|key| Agreed { key, room: self.room.clone() });
                let Some(agreed) = agreed.filter(|a| a.proves(SHOWN, proof)) else { return self.end(relay, Sought::Refused(PairingRefused::WrongCode)) };
                relay.send(&self.room, To::Member(to), Say::Proof(&agreed.proof(TYPED)).bytes());
                self.state = Seek::Proved { to, agreed };
                None
            }
            (Some(Say::Link(sealed)), Seek::Proved { agreed, .. }) => match agreed.open(sealed) {
                Some(link) => self.end(relay, Sought::Link(link)),
                None => self.end(relay, Sought::Refused(PairingRefused::Tampered)),
            },
            // Out of turn: changed or replayed on the way, and this exchange can no longer finish.
            _ => self.end(relay, Sought::Refused(PairingRefused::Tampered)),
        }
    }
}

#[cfg(test)]
mod tests;
