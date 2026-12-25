//! What a device that left its group still does in the old room. The server keeps no messages, so a
//! device that is away misses the goodbye, but reads the group's kept copy when it is back: the copy is
//! to say there that this device left.
use super::*;

/// How often one connection writes the copy when another device keeps saving over it.
const TRIES: u32 = 4;
/// The groups left whose copies are still to say so: more than one only when the server stays out of reach.
const MOST: usize = 4;

/// A group this device left, until its kept copy says so. It is stored: the app may close, or the server
/// be out of reach, before that is done.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Parting {
    #[serde(with = "crate::group::key_text")]
    pub key: GroupKey,
    /// Its id in that group.
    pub device: String,
    server: String,
    #[serde(skip)]
    tries: u32,
    /// Its room was left before this was done: again when the device's own room is joined next.
    #[serde(skip)]
    later: bool,
}

impl Parting {
    /// The group's kept copy `blob` with this device gone from it; None when there is nothing to change
    /// or it is not this nori's to change.
    fn without_me(&self, blob: &[u8]) -> Option<Vec<u8>> {
        // As plain JSON: what a newer nori keeps there stays.
        let mut copy: Value = serde_json::from_slice(&self.key.open(Sealed::Copy, blob)?).ok()?;
        if serde_json::from_value::<Copy>(copy.clone()).ok()?.read_by > VERSION {
            return None;
        }
        let was = copy.get_mut("contacts")?.as_object_mut()?.insert(self.device.clone(), Value::Null);
        if was == Some(Value::Null) {
            return None;
        }
        let blob = self.key.seal(Sealed::Copy, &serde_json::to_vec(&copy).ok()?);
        (blob.len() <= COPY_BYTES).then_some(blob)
    }
}

/// What becomes of a parting after what was heard in its room.
enum Then {
    Wait,
    /// Out of the room for now.
    Later,
    Done,
}

impl Session {
    /// Says goodbye to the devices connected now, and remembers to say it in the kept copy to the others.
    /// True when that is to be done: the session is still in the room then.
    pub(super) fn part(&mut self, relay: &dyn Relay) -> bool {
        self.say(relay, To::Everyone, &Said::Bye);
        if self.alone() || !self.keeps_copy() {
            relay.leave(&self.room());
            return false;
        }
        let partings = &mut self.kept.partings;
        if partings.len() == MOST {
            relay.leave(&partings.remove(0).key.room());
        }
        let group = &self.kept.group;
        partings.push(Parting { key: group.key.clone(), device: group.device.clone(), server: group.server.clone(), tries: 0, later: false });
        true
    }

    /// Goes back to the rooms of the groups left before whose copies do not say so yet.
    pub(crate) fn connect_partings(&self, relay: &dyn Relay) {
        self.kept.partings.iter().for_each(|p| relay.join(&p.key.room(), RoomKind::Group));
    }

    /// As [`Session::connect_partings`], only those given up on this connection.
    pub(super) fn partings_again(&mut self, relay: &dyn Relay) {
        for p in self.kept.partings.iter_mut().filter(|p| p.later) {
            p.later = false;
            relay.join(&p.key.room(), RoomKind::Group);
        }
    }

    /// Only groups on the server the session connects to can still hear anything.
    pub(crate) fn drop_partings_elsewhere(&mut self) {
        let Kept { group, partings, .. } = &mut self.kept;
        partings.retain(|p| crate::auth::same_server(&p.server, &group.server));
    }

    /// Takes what was heard in the room of a group left before; anything else comes back.
    pub(super) fn parting_heard(&mut self, relay: &dyn Relay, heard: Heard) -> Option<Heard> {
        let Some(at) = self.kept.partings.iter().position(|p| p.key.room() == *heard.room()) else { return Some(heard) };
        let rotated = match &heard {
            Heard::Retired { blob, .. } => self.rotated_past(&self.kept.partings[at], blob),
            _ => None,
        };
        let parting = &mut self.kept.partings[at];
        let room = parting.key.room();
        let then = match heard {
            Heard::Joined { .. } => {
                parting.tries = 0;
                relay.get_copy(&room);
                Then::Wait
            }
            Heard::Copy { blob: Some(blob), .. } => match parting.without_me(&blob) {
                Some(_) if parting.tries == TRIES => Then::Later,
                Some(without) => {
                    parting.tries += 1;
                    relay.swap_copy(&room, parting.key.copy_secret(), Replaces::Copy(sha256(&blob)), without);
                    // Read back: another device may have saved first.
                    relay.get_copy(&room);
                    Then::Wait
                }
                None => Then::Done,
            },
            // The group went on under a new key that still counts this device in: it says so there.
            Heard::Retired { .. } if rotated.is_some() => {
                relay.leave(&room);
                parting.key = rotated.expect("checked");
                relay.join(&parting.key.room(), RoomKind::Group);
                self.save();
                return None;
            }
            Heard::Copy { blob: None, .. } | Heard::OffMarker { .. } | Heard::CopyOff { .. } | Heard::Retired { .. } | Heard::Closed { .. } => Then::Done,
            Heard::Refused { reason: Refusal::WrongSecret, .. } => Then::Done,
            Heard::Refused { asked: Asked::GetCopy | Asked::PutCopy, .. } => Then::Later,
            // The connection tries a refused join again by itself, where that can help.
            _ => Then::Wait,
        };
        match then {
            Then::Wait => {}
            Then::Later => {
                parting.later = true;
                relay.leave(&room);
            }
            Then::Done => {
                relay.leave(&room);
                self.kept.partings.remove(at);
                self.save();
            }
        }
        None
    }
}
