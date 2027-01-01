//! What a device that left its group still has to tell it. The server keeps no messages, so a device that is
//! away misses the goodbye. What it reads when it is back is to say that this device left: the group's kept
//! copy, and a note in a room of its own, which holds the ids of the devices that left and nothing else,
//! sealed with the group's key. The note outlives a copy that is turned off or goes missing.
//!
//! This is stored apart from the group and has its own connection, so it goes on when this device is in
//! no group, in one on another server, or was restarted. [`crate::Syncing`] runs it.

use std::collections::{BTreeMap, BTreeSet};

use nori_settings::settings_store::Settings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::group::{key_text, Group, Kept};
use crate::keys::{sha256, GroupKey, Sealed};
use crate::room::{Asked, Heard, Refusal, Relay, Replaces, RoomKind};
use crate::session::{stored, Copy, COPY_BYTES, COPY_VERSION};

/// Where they are kept: beside the group, and like it in no backup.
const KEPT: &str = "syncPartings";
/// How often one connection writes when another device keeps saving first.
const TRIES: u32 = 4;
/// The groups left that are still to be told: more than one only while a server stays out of reach.
const MOST: usize = 4;
/// Given up after this long, when the server has dropped the copy of a group nobody connects to.
const GIVEN_UP_MS: i64 = 56 * 24 * 60 * 60 * 1000;

/// A group this device left, until its other devices can read so on its server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Parting {
    #[serde(with = "key_text")]
    pub key: GroupKey,
    /// This device's id and secret in that group.
    pub device: String,
    #[serde(with = "key_text")]
    seed: GroupKey,
    #[serde(deserialize_with = "crate::group::relay_address")]
    pub server: String,
    /// What let this device in on a private server: leaving lets go of the auth key itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    /// A solo move leaves no other devices. Remove the old copy instead of
    /// publishing a departure and keep trying until the server confirms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove_copy: Option<[u8; 32]>,
    left_ms: i64,
    /// The devices that left before this one: the group may have nobody else who can note them.
    #[serde(default)]
    departed: BTreeSet<String>,
    #[serde(flatten)]
    newer: BTreeMap<String, Value>,
    #[serde(skip)]
    tries: u32,
    /// The group's note says so.
    #[serde(skip)]
    noted: bool,
}

/// What becomes of a parting after what was heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Then {
    Wait,
    /// It goes on under the group's new key: to be stored.
    Moved,
    /// Not on this connection.
    Later,
    Done,
}

/// The devices that left a group, in its note.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Note {
    pub left: BTreeSet<String>,
    #[serde(flatten)]
    newer: BTreeMap<String, Value>,
}

impl Note {
    /// An absent note starts empty. A damaged one must never be replaced or marked as read.
    pub(crate) fn open(key: &GroupKey, blob: Option<&[u8]>) -> Option<Self> {
        let Some(blob) = blob else { return Some(Self::default()) };
        stored(&key.open(Sealed::Departures, blob)?)
    }
}

impl Parting {
    pub(crate) fn new(group: &Group, access: Option<String>, left_ms: i64) -> Parting {
        let Group { key, device, seed, server, departed, .. } = group.clone();
        Parting { key, device, seed, server, access, remove_copy: None, left_ms, departed, newer: BTreeMap::new(), tries: 0, noted: false }
    }

    /// This device can leave a group twice, as another member each time.
    pub(crate) fn is(&self, key: &GroupKey, device: &str) -> bool {
        self.key == *key && self.device == device
    }

    /// Nobody can be told anymore.
    pub(crate) fn old(&self, now_ms: i64) -> bool {
        now_ms - self.left_ms >= GIVEN_UP_MS
    }

    pub(crate) fn start(&mut self, relay: &dyn Relay) {
        (self.tries, self.noted) = (0, false);
        relay.join(&self.key.room(), RoomKind::Group);
    }

    /// The group's kept copy `blob` with this device gone from it; None when there is nothing to change
    /// or it is not this nori's to change.
    fn without_me(&self, blob: &[u8]) -> Option<Vec<u8>> {
        // Change just the contacts, keeping unknown fields even inside the profiles and markers.
        let mut copy: Value = stored(&self.key.open(Sealed::Copy, blob)?)?;
        if <Copy>::deserialize(&copy).ok()?.read_by > COPY_VERSION {
            return None;
        }
        let contacts = copy.get_mut("contacts")?.as_object_mut()?;
        let mut changed = contacts.insert(self.device.clone(), Value::Null) != Some(Value::Null);
        for id in &self.departed {
            if let Some(listed) = contacts.get_mut(id).filter(|c| !c.is_null()) {
                *listed = Value::Null;
                changed = true;
            }
        }
        if !changed {
            return None;
        }
        let blob = self.key.seal(Sealed::Copy, &nori_pack::to_vec_named(&copy).ok()?);
        (blob.len() <= COPY_BYTES).then_some(blob)
    }

    /// Takes what was heard on this parting's own connection. The group's room is left last: a device
    /// connected there reads again once a visitor that never said who it is leaves.
    pub(crate) fn heard(&mut self, relay: &dyn Relay, heard: Heard) -> Then {
        let (room, notes) = (self.key.room(), self.key.departures_room());
        let at_notes = *heard.room() == notes;
        if !at_notes && *heard.room() != room {
            return Then::Wait;
        }
        if let Some(marker) = self.remove_copy {
            return match heard {
                Heard::Joined { .. } => {
                    self.tries = 0;
                    relay.get_copy(&room);
                    Then::Wait
                }
                Heard::Copy { blob: Some(blob), .. } => {
                    // A private server may have admitted another device since the move.
                    // Never delete its copy or a newer one that won the race.
                    let Ok(copy) = crate::session::read_copy(&self.key, &blob, self.left_ms) else { return Then::Done };
                    if copy.seen.iter().any(|d| d.device != self.device && !self.departed.contains(&d.device)) {
                        return Then::Done;
                    }
                    if self.tries == TRIES {
                        return Then::Later;
                    }
                    self.tries += 1;
                    relay.copy_off(&room, self.key.copy_secret(), marker, Some(sha256(&blob)));
                    relay.get_copy(&room);
                    Then::Wait
                }
                Heard::Copy { blob: None, .. } | Heard::OffMarker { .. } | Heard::Retired { .. } => Then::Done,
                Heard::Refused { asked: Asked::GetCopy | Asked::CopyOff, .. } => Then::Later,
                _ => Then::Wait,
            };
        }
        match heard {
            Heard::Joined { room, .. } => {
                self.tries = 0;
                relay.get_copy(&room);
                Then::Wait
            }
            Heard::Copy { blob, .. } if at_notes => {
                let Some(mut note) = Note::open(&self.key, blob.as_deref()) else { return Then::Later };
                let before = note.left.len();
                note.left.extend(self.departed.iter().chain([&self.device]).cloned());
                if note.left.len() == before {
                    relay.leave(&notes);
                    (self.noted, self.tries) = (true, 0);
                    relay.get_copy(&room);
                } else {
                    if self.tries == TRIES { return Then::Later }
                    let with_me = self.key.seal(Sealed::Departures, &nori_pack::to_vec_named(&note).expect("a note serializes"));
                    self.tries += 1;
                    let replaces = blob.map_or(Replaces::Nothing, |blob| Replaces::Copy(sha256(&blob)));
                    relay.swap_copy(&notes, self.key.departures_secret(), replaces, with_me);
                    // Read back: another device may have saved first.
                    relay.get_copy(&notes);
                }
                Then::Wait
            }
            // The note first: a copy says so only until it is turned off or runs out.
            Heard::Copy { .. } | Heard::OffMarker { .. } if !at_notes && !self.noted => {
                relay.join(&notes, RoomKind::Group);
                Then::Wait
            }
            Heard::Copy { blob: Some(blob), .. } => match self.without_me(&blob) {
                Some(_) if self.tries == TRIES => Then::Later,
                Some(without) => {
                    self.tries += 1;
                    relay.swap_copy(&room, self.key.copy_secret(), Replaces::Copy(sha256(&blob)), without);
                    relay.get_copy(&room);
                    Then::Wait
                }
                None => Then::Done,
            },
            // The group went on under a new key. That still counts this device in unless it was the one
            // removed: it says so there.
            Heard::Retired { blob, .. } => match crate::session::rotated(&self.key, &self.device, &self.seed, &BTreeMap::new(), &blob) {
                Some((next, id)) => {
                    if self.device != id {
                        self.device = id;
                        self.departed.clear();
                    }
                    relay.leave(&room);
                    relay.leave(&notes);
                    self.key = next;
                    self.start(relay);
                    Then::Moved
                }
                None => Then::Done,
            },
            Heard::Copy { blob: None, .. } | Heard::OffMarker { .. } | Heard::Closed { .. } | Heard::Refused { reason: Refusal::WrongSecret, .. } => Then::Done,
            Heard::Refused { asked: Asked::GetCopy | Asked::PutCopy, .. } => Then::Later,
            // A save that came too late is read back anyway, and the connection tries a refused join again
            // by itself where that can help.
            _ => Then::Wait,
        }
    }
}

/// The groups still to be told, the oldest first.
pub(crate) fn load(settings: &Settings) -> Vec<Parting> {
    settings.app_record(KEPT).ok().flatten().unwrap_or_default()
}

fn keep(settings: &Settings, partings: &[Parting]) {
    if partings.is_empty() {
        return settings.forget_app_value(KEPT);
    }
    settings.keep_app_record(KEPT, partings);
}

pub(crate) fn remember(settings: &Settings, parting: Parting) {
    // A previous departure may still be recoverable even when this version cannot read it.
    let Ok(saved) = settings.app_record::<Vec<Parting>>(KEPT) else { return };
    let mut all = saved.unwrap_or_default();
    if all.len() >= MOST {
        all.remove(0);
    }
    all.push(parting);
    keep(settings, &all);
}

/// Stores `now` for the parting of `device` from the group with `key`; None forgets it.
pub(crate) fn update(settings: &Settings, key: &GroupKey, device: &str, now: Option<&Parting>) {
    let mut all = load(settings);
    match (all.iter().position(|p| p.is(key, device)), now) {
        (Some(at), Some(now)) => all[at] = now.clone(),
        (Some(at), None) => drop(all.remove(at)),
        (None, _) => return,
    }
    keep(settings, &all);
}

/// The ids this device had before in the group with `key`, which it is in again.
pub(crate) fn before(settings: &Settings, key: &GroupKey) -> Vec<String> {
    load(settings).into_iter().filter(|p| p.key == *key).map(|p| p.device).collect()
}

/// Forgets those whose group's devices can no longer be told, and one this device did not leave after all:
/// nori ended before the new group was stored.
pub(crate) fn drop_old(settings: &Settings, now_ms: i64) {
    let mut all = load(settings);
    if all.is_empty() {
        return;
    }
    let member = Kept::load(settings).filter(|k| !k.unpaired).map(|k| (k.group.key, k.group.device));
    let before = all.len();
    all.retain(|p| !p.old(now_ms) && !member.as_ref().is_some_and(|(key, device)| p.is(key, device)));
    if all.len() != before {
        keep(settings, &all);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Hub;
    use crate::profile::tests::phone;
    use crate::testing::{pair, settle, Device};

    #[test]
    fn old_private_server_keys_and_partings_survive_a_restart() {
        let hub = Hub::new(0);
        let (mut a, mut b) = (Device::new(&hub, "A", phone(), vec![]), Device::new(&hub, "B", phone(), vec![]));
        pair(&mut a, &mut b, 0);
        let dir = nori_testdir::TempDir::new("old-parting");
        let path = dir.join("app.db").display().to_string();
        let settings = Settings::new();
        settings.open(&path).unwrap();
        let mut parting = Parting::new(a.session().group(), Some("access".into()), 123);
        parting.newer.insert("future".into(), serde_json::json!([u64::MAX, "音楽"]));
        settings.keep_app_value(KEPT, serde_json::to_string(std::slice::from_ref(&parting)).unwrap());
        settings.keep_app_value("syncAuth", r#"{"name":"Phone","keys":{"https://mine.example":"34567-89ABC-DEFGH-JKMNP-QRSTH"}}"#.into());
        settings.writer.flush();
        for _ in 0..2 {
            settings.open(&path).unwrap();
            assert_eq!(load(&settings), std::slice::from_ref(&parting));
            assert_eq!(crate::auth::name(&settings), "Phone");
            assert!(crate::auth::key(&settings, "https://mine.example").is_some());
            assert!(settings.app_blob(KEPT).is_some() && settings.app_blob("syncAuth").is_some());
        }
        settings.keep_app_value(KEPT, "[{".into());
        settings.writer.flush();
        remember(&settings, parting);
        assert_eq!(settings.app_value(KEPT).as_deref(), Some("[{"));
    }

    #[test]
    fn it_writes_again_over_a_newer_copy_and_ends_for_now_on_a_refusal() {
        let hub = Hub::new(0);
        let (mut pixel, mut mac) = (Device::new(&hub, "Pixel", phone(), vec![]), Device::new(&hub, "MacBook", phone(), vec![]));
        pair(&mut pixel, &mut mac, 0);
        settle(&mut [&mut pixel, &mut mac], 0);
        let mut parting = Parting::new(pixel.session().group(), None, 0);
        let (key, room) = (parting.key.clone(), parting.key.room());
        let link = hub.link();
        parting.start(&link);
        let refused = |asked, reason| Heard::Refused { room: room.clone(), asked, reason };
        assert_eq!(parting.heard(&link, refused(Asked::Join, Refusal::Unavailable)), Then::Wait, "the connection tries that again");
        assert_eq!(parting.heard(&link, refused(Asked::GetCopy, Refusal::Limit)), Then::Later);
        assert_eq!(parting.heard(&link, refused(Asked::PutCopy, Refusal::WrongSecret)), Then::Done);
        // The first read only starts the departure note. Race the read after the note is stored.
        let mut replies = std::iter::from_fn(|| Some(link.heard()).filter(|h| !h.is_empty())).flatten();
        while !parting.noted {
            assert_eq!(parting.heard(&link, replies.next().unwrap()), Then::Wait);
        }
        let read = hub.copy(&room).unwrap();
        let mut newer: Value = crate::packed::decode(&key.open(Sealed::Copy, &read).unwrap()).unwrap();
        newer["future"] = serde_json::json!({"values": [null, true, u64::MAX, "音楽"]});
        newer["changes"]["future"] = serde_json::json!([42]);
        let seal = |copy: &Value| key.seal(Sealed::Copy, &serde_json::to_vec(copy).unwrap());
        newer["readBy"] = (COPY_VERSION + 1).into();
        assert!(parting.without_me(&seal(&newer)).is_none());
        newer["readBy"] = COPY_VERSION.into();
        mac.link.swap_copy(&room, key.copy_secret(), Replaces::Copy(sha256(&read)), seal(&newer));
        let mut raced = false;
        let last = replies.map(|h| {
            raced |= matches!(h, Heard::CopyChanged { .. });
            parting.heard(&link, h)
        }).last();
        assert!(raced, "the stale write was refused");
        assert_eq!(last, Some(Then::Done));
        let copy: Value = crate::packed::decode(&key.open(Sealed::Copy, &hub.copy(&room).unwrap()).unwrap()).unwrap();
        newer["contacts"][&parting.device] = Value::Null;
        assert_eq!(copy, newer, "only this contact changed, including on a retry");
    }

    #[test]
    fn a_departure_migrates_a_legacy_note_and_leaves_damaged_notes_untouched() {
        let hub = Hub::new(0);
        let (mut a, mut b) = (Device::new(&hub, "A", phone(), vec![]), Device::new(&hub, "B", phone(), vec![]));
        pair(&mut a, &mut b, 0);
        let mut parting = Parting::new(a.session().group(), None, 0);
        let key = parting.key.clone();
        let room = key.departures_room();
        let link = hub.link();
        link.join(&room, RoomKind::Group);
        let old = serde_json::json!({"left": ["before"], "future": [u64::MAX, "音楽"]});
        let mut trailing = nori_pack::to_vec_named(&old).unwrap();
        trailing.push(0);
        for damaged in [br#"{"left":["before"]"#.to_vec(), trailing] {
            let blob = key.seal(Sealed::Departures, &damaged);
            link.swap_copy(&room, key.departures_secret(), Replaces::Nothing, blob.clone());
            assert_eq!(parting.heard(&link, Heard::Copy { room: room.clone(), blob: Some(blob.clone()) }), Then::Later);
            assert_eq!(hub.copy(&room), Some(blob));
            hub.forget_copy(&room);
        }
        let blob = key.seal(Sealed::Departures, &serde_json::to_vec(&old).unwrap());
        link.swap_copy(&room, key.departures_secret(), Replaces::Nothing, blob.clone());
        assert_eq!(parting.heard(&link, Heard::Copy { room: room.clone(), blob: Some(blob) }), Then::Wait);
        let saved = hub.copy(&room).unwrap();
        let note: Note = crate::packed::decode(&key.open(Sealed::Departures, &saved).unwrap()).unwrap();
        assert_eq!(note.left, BTreeSet::from(["before".into(), parting.device]));
        assert_eq!(note.newer["future"], old["future"]);
        println!("departure note sealed bytes, JSON {} binary {}", key.seal(Sealed::Departures, &serde_json::to_vec(&note).unwrap()).len(), saved.len());
    }

    #[test]
    fn two_devices_leaving_at_once_are_both_in_the_note() {
        let hub = Hub::new(0);
        let (mut a, mut b) = (Device::new(&hub, "A", phone(), vec![]), Device::new(&hub, "B", phone(), vec![]));
        pair(&mut a, &mut b, 0);
        settle(&mut [&mut a, &mut b], 0);
        hub.forget_copies();
        let mut both = [&a, &b].map(|d| (Parting::new(d.session().group(), None, 0), hub.link(), Then::Wait));
        both.iter_mut().for_each(|(p, link, _)| p.start(link));
        for _ in 0..20 {
            for (p, link, then) in &mut both {
                for h in link.heard() {
                    *then = p.heard(link, h);
                }
            }
        }
        assert!(both.iter().all(|(_, _, then)| *then == Then::Done));
        let key = &both[0].0.key;
        let blob = hub.copy(&key.departures_room()).unwrap();
        let note: Note = crate::packed::decode(&key.open(Sealed::Departures, &blob).unwrap()).unwrap();
        let noted = note.left;
        assert!(noted.len() == 2 && both.iter().all(|(p, ..)| noted.contains(&p.device)));
    }
}
