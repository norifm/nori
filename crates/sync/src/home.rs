//! How a device finds its owner's group without pairing. A private sync server's auth key names one more
//! room there, its home room, whose kept copy says which group is the owner's: the group's key, sealed
//! with a secret made from the auth key. A device given the auth key reads it, takes the group's kept
//! copy, and is in the group, with no other device on. Where the home room says nothing yet, the device
//! names its own group there, or one it makes. Of two devices doing so at once the server takes the first,
//! and the other joins that one's.
//!
//! A device looks once, then leaves the home room. It comes back to name its group's new key there (a device
//! was unpaired), with another auth key, and once a week, because the server drops a copy nobody visits.

use serde::{Deserialize, Serialize};

use crate::keys::{sha256, AuthKey, GroupKey, RoomName, Sealed};
use crate::link::Link;
use crate::room::{Asked, Heard, Relay, Replaces, RoomKind};
use crate::session::{legacy, read_copy, stored, Copied};

const VERSION: u32 = 1;
/// The wait before looking again where the group named was just left by its devices for a new key, or the
/// server refused; it doubles up to the longest.
const AGAIN_US: i64 = 60 * 1_000_000;
const AGAIN_MAX_US: i64 = 60 * 60 * 1_000_000;
/// How long a device leaves the home room alone: well under the eight weeks a server keeps its copy.
const VISIT_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// A home room this device is done with, kept with its group: it looked there, or a pairing put it in this
/// group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct AtHome {
    /// The home room.
    room: String,
    /// The group room named there when this device last looked, as far as it knows.
    names: String,
    /// The group got a new key since: this device is to name it there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    renamed: bool,
    /// When it last looked, Unix ms.
    looked_ms: i64,
}

impl AtHome {
    pub(crate) fn new(room: &RoomName, group: &RoomName, now_ms: i64) -> AtHome {
        AtHome { room: room.as_str().into(), names: group.as_str().into(), renamed: false, looked_ms: now_ms }
    }

    /// The group got a new key.
    pub(crate) fn renamed(&mut self) {
        self.renamed = true;
    }

    /// Whether the device is to look again.
    pub(crate) fn due(&self, now_ms: i64) -> bool {
        self.renamed || now_ms - self.looked_ms > VISIT_MS
    }

    pub(crate) fn is(&self, room: &RoomName) -> bool {
        self.room == room.as_str()
    }
}

/// What a device looks for, and where.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Look {
    pub server: String,
    pub key: AuthKey,
    /// What this device knows of the home room its group is named in: it stays in its group, whatever the
    /// room says. None when it is to join the group named there.
    pub stays: Option<AtHome>,
}

/// The home room's word.
#[derive(Serialize, Deserialize)]
struct Pointer {
    v: u32,
    /// The group's key.
    key: String,
}

/// What a look came to.
pub(crate) enum Found {
    /// The home room names this device's group; the one it is to make, with this key, if it has none.
    Own(GroupKey),
    /// The group to join, with what its kept copy says; None when it keeps none.
    Theirs(GroupKey, Option<Box<Copied>>),
    /// This device is in another group than the one named there, by a pairing: both stay as they are.
    Elsewhere,
    /// Only a newer nori reads what is there. The look goes on, with a long wait; said once.
    Newer,
}

/// A look under way, over a connection of its own.
pub(crate) struct Home {
    pub link: Link,
    pub look: Look,
    room: RoomName,
    own: GroupKey,
    /// The group named there, while its kept copy is read.
    theirs: Option<GroupKey>,
    /// Named its group on this connection: read back, it tells whether that went through.
    named: bool,
    again: Option<i64>,
    tries: u32,
    newer: bool,
}

impl Home {
    /// Starts looking over `link`, for a device whose group has key `own`, or that would make one with it.
    pub(crate) fn start(link: Link, look: Look, own: GroupKey) -> Home {
        let room = look.key.home();
        link.join(&room, RoomKind::Group);
        Home { link, look, room, own, theirs: None, named: false, again: None, tries: 0, newer: false }
    }

    /// Whether it names the group with key `own`.
    pub(crate) fn names(&self, own: &GroupKey) -> bool {
        self.own == *own
    }

    /// The room whose connection says where the look stands.
    pub(crate) fn at(&self) -> RoomName {
        self.theirs.as_ref().map_or_else(|| self.room.clone(), GroupKey::room)
    }

    /// When it looks again.
    pub(crate) fn again_at(&self) -> Option<i64> {
        self.again
    }

    pub(crate) fn tick(&mut self, now: i64) {
        if self.again.take_if(|at| now >= *at).is_some() {
            self.theirs = None;
            self.link.join(&self.room, RoomKind::Group);
        }
    }

    fn later(&mut self, now: i64) {
        self.link.leave_all();
        self.again = Some(now + (AGAIN_US << self.tries.min(6)).min(AGAIN_MAX_US));
        self.tries += 1;
    }

    fn newer(&mut self, now: i64) -> Option<Found> {
        self.tries = self.tries.max(6);
        self.later(now);
        (!std::mem::replace(&mut self.newer, true)).then_some(Found::Newer)
    }

    /// What the server said; `now` is the link's clock and `now_ms` the Unix time.
    pub(crate) fn heard(&mut self, heard: Heard, now: i64, now_ms: i64) -> Option<Found> {
        let theirs = self.theirs.as_ref().filter(|k| k.room() == *heard.room()).cloned();
        if theirs.is_none() && *heard.room() != self.room {
            return None;
        }
        match heard {
            Heard::Joined { room, .. } => {
                self.named = false;
                self.link.get_copy(&room);
            }
            Heard::Copy { blob, .. } => match theirs {
                Some(key) => {
                    let copied = match blob.map(|b| read_copy(&key, &b, now_ms)) {
                        Some(Err(())) => return self.newer(now),
                        copied => copied.and_then(Result::ok),
                    };
                    return Some(Found::Theirs(key, copied.map(Box::new)));
                }
                None => return self.pointed(blob, now),
            },
            // The group keeps no copy on the server.
            Heard::OffMarker { .. } => return theirs.map(|key| Found::Theirs(key, None)),
            // The group moved on to a new key, and no device of it has said so here yet.
            Heard::Retired { .. } => self.later(now),
            // A refused connection is the link's to try again.
            Heard::Refused { asked: Asked::Join, .. } => {}
            Heard::Refused { reason, .. } => {
                nori_model::alog::info(&format!("sync: the home room refused: {reason:?}"));
                self.later(now);
            }
            _ => {}
        }
        None
    }

    /// The home room says `blob`.
    fn pointed(&mut self, blob: Option<Vec<u8>>, now: i64) -> Option<Found> {
        let Some(blob) = blob else {
            self.name(self.own.text(), Replaces::Nothing, now);
            return None;
        };
        let Some(plain) = self.look.key.home_seal().open(Sealed::Home, &blob) else { return self.newer(now) };
        let Some(key) = stored::<Pointer>(&plain).filter(|p| p.v <= VERSION).and_then(|p| GroupKey::from_text(&p.key)) else { return self.newer(now) };
        // A home pointer can live unchanged for years. Upgrade it once, without undoing a concurrent move.
        if !self.named && legacy(&plain) && (key == self.own || self.look.stays.is_none()) {
            self.name(key.text(), Replaces::Copy(sha256(&blob)), now);
            return None;
        }
        if key == self.own {
            return Some(Found::Own(key));
        }
        if let Some(at) = &self.look.stays {
            if at.names != key.room().as_str() {
                return Some(Found::Elsewhere);
            }
            self.name(self.own.text(), Replaces::Copy(sha256(&blob)), now);
            return None;
        }
        self.link.leave(&self.room);
        self.link.join(&key.room(), RoomKind::Group);
        self.theirs = Some(key);
        None
    }

    /// Names the group in place of what `replaces` says, and reads back what the room then says:
    /// its own word, or that of a device that was first.
    fn name(&mut self, key: String, replaces: Replaces, now: i64) {
        if std::mem::replace(&mut self.named, true) && replaces == Replaces::Nothing {
            return self.later(now);
        }
        let pointer = rmp_serde::to_vec(&Pointer { v: VERSION, key }).expect("a pointer serializes");
        self.link.swap_copy(&self.room, self.look.key.home_secret(), replaces, self.look.key.home_seal().seal(Sealed::Home, &pointer));
        self.link.get_copy(&self.room);
    }
}
