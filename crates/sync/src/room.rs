//! The sync server as this crate sees it: rooms that pass opaque messages between their members, the
//! server's time, and a group room's kept copy. A client hands a [`Relay`] to one server in, and gives
//! back what it hears as [`Heard`], in order. A real server's is [`crate::Link`] (link.rs); its wire is
//! wire.rs.

use std::cell::RefCell;

use crate::keys::RoomName;

/// The largest payload the sync server passes by default: its 64 KiB frame less the frame's kind and the
/// member it names.
pub const PAYLOAD_MOST: usize = 65_536 - 3;

/// A member of a room: the short number the server gave its connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Member(pub u32);

/// What a room is for. The server holds each to its limits: a meeting room has two members and closes
/// after about five minutes; only a group room keeps a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomKind {
    /// A person's devices, long-lived.
    Group,
    /// One pairing: the new device and the one that lets it in.
    Meeting,
    /// A jam's host and guests.
    Jam,
}

/// Who a message goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To {
    /// Every other member.
    Everyone,
    Member(Member),
}

/// Why the server refused a request. A refusal is a normal state: the client goes on without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Refusal {
    /// A limit: the room is full, or too many messages, bytes or rooms.
    Limit,
    /// The server's daily wall: it refuses everything until midnight UTC.
    DailyWall,
    /// The server does not speak this nori's protocol version.
    Version,
    /// A kept copy's put or delete with another write secret than the first put's.
    WrongSecret,
    /// The server could not run the room or reach its store now; it is tried again later.
    Unavailable,
    /// The server is private, and this device has no auth key for it or another than its own: not tried again
    /// until the key changes ([`crate::Syncing::set_auth_key`]) or nori starts again.
    AuthKey,
    /// The server found what this nori sent invalid, or this nori what the server sent: a bug in one of
    /// them, not tried again until nori starts again.
    Invalid,
}

/// The request a refusal answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    Join,
    Send,
    Time,
    PutCopy,
    GetCopy,
    CopyOff,
}

/// What the server said, handed back to the crate in the order it arrived.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// This connection joined `room` as `me`; `members` are the others there.
    Joined { room: RoomName, me: Member, members: Vec<Member> },
    Arrived { room: RoomName, member: Member },
    Left { room: RoomName, member: Member },
    /// The server closed `room` (a meeting room's time ran out).
    Closed { room: RoomName },
    /// A payload as `from` sent it. The relay sets `alone` on a message for this member only.
    Message { room: RoomName, from: Member, alone: bool, payload: Vec<u8> },
    /// The server's clock, Unix ms, as asked in `room`, and the way there and back, µs: of several
    /// answers, the shortest way is the truest.
    Time { room: RoomName, ms: i64, rtt_us: i64 },
    /// The kept copy of `room`; None when it has none.
    Copy { room: RoomName, blob: Option<Vec<u8>> },
    /// The relay sealed this room. The handoff goes to all members, including the sender.
    Retired {
        room: RoomName,
        blob: Vec<u8>,
    },
    /// An opt-out, identified so only an explicit re-enable can replace it.
    OffMarker { room: RoomName, marker: [u8; 32] },
    /// A save of `room`'s kept copy named another copy than the one stored: read it again and merge.
    CopyChanged { room: RoomName },
    /// The group turned `room`'s kept copy off: nothing saves until it is turned on.
    CopyOff { room: RoomName },
    Refused { room: RoomName, asked: Asked, reason: Refusal },
}

impl Heard {
    /// The room it was heard in.
    pub fn room(&self) -> &RoomName {
        match self {
            Heard::Joined { room, .. }
            | Heard::Arrived { room, .. }
            | Heard::Left { room, .. }
            | Heard::Closed { room }
            | Heard::Message { room, .. }
            | Heard::Time { room, .. }
            | Heard::Copy { room, .. }
            | Heard::Retired { room, .. }
            | Heard::OffMarker { room, .. }
            | Heard::CopyChanged { room }
            | Heard::CopyOff { room }
            | Heard::Refused { room, .. } => room,
        }
    }
}

/// One connection to one sync server. Every call returns at once; answers come back as [`Heard`].
pub trait Relay {
    fn join(&self, room: &RoomName, kind: RoomKind);
    fn leave(&self, room: &RoomName);
    fn send(&self, room: &RoomName, to: To, payload: Vec<u8>);
    /// Check the route when a local change needs delivery. Direct and in-memory
    /// exchanges have no persistent transport to check.
    fn probe(&self, _room: &RoomName) {}
    /// Asks the server's clock through the connection to `room`.
    fn ask_time(&self, room: &RoomName);
    /// Stores `blob` as the kept copy of group room `room`, only in place of what `replaces` names; the
    /// first save sets `secret`, later ones present it.
    fn swap_copy(&self, room: &RoomName, secret: [u8; 32], replaces: Replaces, blob: Vec<u8>);
    fn get_copy(&self, room: &RoomName);
    /// Deletes the kept copy and leaves the server's off marker, which refuses saves until one turns it
    /// on again. A retry supplies the hash of the copy read, so it cannot delete a newer one.
    fn copy_off(&self, room: &RoomName, secret: [u8; 32], marker: [u8; 32], expected: Option<[u8; 32]>);
}

/// What a save of the kept copy replaces on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Replaces {
    /// Replace the room with a handoff. A stored opt-out blocks a handoff with backup enabled.
    Retire { keep: bool },
    /// Nothing is stored, and the copy was not turned off.
    Nothing,
    /// The copy with this SHA-256.
    Copy([u8; 32]),
    /// No copy: keeping one is turned on again, over the off marker if there is one.
    Off([u8; 32]),
}

/// The member a device reached directly, through its LAN door, stands for while its messages are
/// handled: no server numbers it.
pub(crate) const DIRECT: Member = Member(u32::MAX);

/// The relay a direct exchange is handled over: what is said to [`DIRECT`] is its answer, and the rest
/// goes to the server; without a server, everything said is the answer.
pub(crate) struct Direct<'a> {
    server: Option<&'a dyn Relay>,
    answer: RefCell<Vec<Vec<u8>>>,
}

impl<'a> Direct<'a> {
    pub(crate) fn new(server: Option<&'a dyn Relay>) -> Direct<'a> {
        Direct { server, answer: RefCell::default() }
    }

    /// What was said to [`DIRECT`].
    pub(crate) fn answer(self) -> Vec<Vec<u8>> {
        self.answer.into_inner()
    }
}

impl Relay for Direct<'_> {
    fn join(&self, room: &RoomName, kind: RoomKind) {
        self.server.inspect(|s| s.join(room, kind));
    }
    fn leave(&self, room: &RoomName) {
        self.server.inspect(|s| s.leave(room));
    }
    fn send(&self, room: &RoomName, to: To, payload: Vec<u8>) {
        match (to, self.server) {
            (to, Some(server)) if to != To::Member(DIRECT) => server.send(room, to, payload),
            _ => self.answer.borrow_mut().push(payload),
        }
    }
    fn ask_time(&self, room: &RoomName) {
        self.server.inspect(|s| s.ask_time(room));
    }
    fn swap_copy(&self, room: &RoomName, secret: [u8; 32], replaces: Replaces, blob: Vec<u8>) {
        self.server.inspect(|s| s.swap_copy(room, secret, replaces, blob));
    }
    fn get_copy(&self, room: &RoomName) {
        self.server.inspect(|s| s.get_copy(room));
    }
    fn copy_off(&self, room: &RoomName, secret: [u8; 32], marker: [u8; 32], expected: Option<[u8; 32]>) {
        self.server.inspect(|s| s.copy_off(room, secret, marker, expected));
    }
}
