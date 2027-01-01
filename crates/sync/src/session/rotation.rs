//! The relay commits exactly one transition for an old room. Knowing the old
//! group key lets a device read the transition, but not any other device's box.
use super::*;
use crate::keys::{unb64, LockKey};
use crate::book::{Destination, GroupMerge};

/// Keep the original string on the wire for removals. A merge assigns fresh member IDs
/// because the destination can remember a previous departure under the same ID.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Transition {
    Remove(String),
    Merge { devices: BTreeMap<String, String>, profiles: Box<GroupMerge> },
}

impl Transition {
    fn removes(&self, id: &str) -> bool {
        matches!(self, Self::Remove(removed) if id == removed)
    }

    fn member(&self, id: &str) -> String {
        match self {
            Self::Remove(_) => id.to_owned(),
            Self::Merge { devices, .. } => devices[id].clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Rotation {
    keep: KeepCopy,
    sender: String,
    #[serde(rename = "removed")]
    change: Transition,
    keys: BTreeMap<String, String>,
    names: BTreeMap<String, String>,
    #[serde(deserialize_with = "read_boxes")]
    boxes: BTreeMap<String, Vec<u8>>,
}

/// Retired rooms are immutable. Devices returning after an upgrade may still find a JSON handoff.
fn read_boxes<'de, D: serde::Deserializer<'de>>(reader: D) -> Result<BTreeMap<String, Vec<u8>>, D::Error> {
    if !reader.is_human_readable() {
        return BTreeMap::deserialize(reader);
    }
    let old = BTreeMap::<String, String>::deserialize(reader)?;
    // A damaged box must still count in the roster, but can never open for its recipient.
    Ok(old.into_iter().map(|(id, text)| (id, unb64(&text).unwrap_or_default())).collect())
}

impl Rotation {
    fn info(&self, room: &RoomName, recipient: &str) -> Vec<u8> {
        // These exact bytes are HPKE context, independent of the handoff's storage format.
        serde_json::to_vec(&("nori rotate 1", room.as_str(), &self.keep, &self.sender, &self.change, &self.keys, &self.names, recipient)).expect("rotation context serializes")
    }

    pub(super) fn seal(group: &Group, removed: &str, keep: bool) -> Option<Vec<u8>> {
        if removed == group.device || !group.seen.iter().any(|d| d.device == removed) {
            return None;
        }
        let mut keys = group.roster();
        let excluded = keys.remove(removed);
        let mut names: BTreeMap<_, _> = group.seen.iter().filter(|d| d.device != removed).map(|d| (d.device.clone(), d.name.clone())).collect();
        names.insert(group.device.clone(), group.name.clone());
        // A handoff must never include a hidden recipient or an alias of the excluded key.
        if keys.keys().ne(names.keys()) || keys.values().any(|key| Some(key) == excluded.as_ref()) {
            return None;
        }
        let rotation = Rotation {
            keep: KeepCopy { on: keep, stamp: group.keep.stamp.clone(), replaces: None },
            sender: group.device.clone(),
            change: Transition::Remove(removed.to_owned()),
            keys,
            names,
            boxes: BTreeMap::new(),
        };
        rotation.boxes_for(group, &GroupKey::new())
    }

    fn boxes_for(mut self, group: &Group, next: &GroupKey) -> Option<Vec<u8>> {
        let lock = group.seed.device_lock();
        let room = group.key.room();
        for (device, key) in &self.keys {
            let public = LockKey::from_text(key)?;
            let sealed = public.seal(next.text().as_bytes(), &self.info(&room, device), Some(&lock))?;
            self.boxes.insert(device.clone(), sealed);
        }
        let mut plain = Vec::new();
        self.serialize(&mut rmp_serde::Serializer::new(&mut plain).with_struct_map().with_bytes(rmp_serde::config::BytesMode::ForceIterables)).ok()?;
        let blob = group.key.seal(Sealed::Rotation, &plain);
        (blob.len() <= PAYLOAD_MOST).then_some(blob)
    }

    fn open(&self, group: &Group) -> Option<GroupKey> {
        self.open_as(&group.key, &group.device, &group.seed, &group.pins)
    }

    /// The new key, for device `me` of the group with `key`.
    fn open_as(&self, key: &GroupKey, me: &str, seed: &GroupKey, pins: &BTreeMap<String, String>) -> Option<GroupKey> {
        let sender = LockKey::from_text(self.keys.get(&self.sender)?)?;
        let lock = seed.device_lock();
        if self.keys.keys().ne(self.names.keys())
            || self.keys.keys().ne(self.boxes.keys())
            || self.keys.get(me)? != &lock.key().text()
            || self.keys.keys().any(|id| self.change.removes(id))
            || matches!(&self.change, Transition::Merge { devices, .. } if devices.keys().ne(self.keys.keys()))
            || pins.iter().any(|(id, key)| self.keys.get(id).is_some_and(|k| k != key))
        {
            return None;
        }
        let plain = lock.open(self.boxes.get(me)?, &self.info(&key.room(), me), Some(&sender))?;
        GroupKey::from_text(std::str::from_utf8(&plain).ok()?)
    }
}

/// The key the group with `key` went on under, from the handoff `blob` in its old room: for its device `me`
/// with `seed`, if that one is still counted in.
pub(crate) fn rotated(key: &GroupKey, me: &str, seed: &GroupKey, pins: &BTreeMap<String, String>, blob: &[u8]) -> Option<(GroupKey, String)> {
    let rotation: Rotation = stored(&key.open(Sealed::Rotation, blob)?)?;
    Some((rotation.open_as(key, me, seed, pins)?, rotation.change.member(me)))
}

impl Session {
    pub(crate) fn missing_key(&self) -> Option<String> {
        let group = self.group();
        group.seen.iter().find(|d| !group.pins.contains_key(&d.device)).map(|d| group.called(&d.device, &d.name))
    }

    pub(crate) fn can_merge_group(&self) -> bool {
        let group = self.group();
        !self.removing() && group.seen.len() == group.pins.len() && self.missing_key().is_none()
    }

    /// Move every member of this room, including currently offline ones. Only pinned devices
    /// get a box. A stale roster must never silently evict an installation without a key.
    pub(crate) fn merge_group(&self, relay: &dyn Relay, destination: &Group, profiles: Destination) -> bool {
        let group = self.group();
        if !self.can_merge_group() || !crate::auth::same_server(self.server(), &destination.server) || group.key == destination.key {
            return false;
        }
        let keys = group.roster();
        let mut names: BTreeMap<_, _> = group.seen.iter().map(|d| (d.device.clone(), d.name.clone())).collect();
        names.insert(group.device.clone(), group.name.clone());
        if keys.values().any(|key| destination.pins.values().any(|other| other == key)) {
            return false;
        }
        // The scanner waits for this particular installation to arrive before reporting success.
        let devices: BTreeMap<_, _> = keys.keys().map(|id| {
            let fresh = if *id == group.device { destination.device.clone() } else { crate::group::new_device_id() };
            (id.clone(), fresh)
        }).collect();
        let profiles = Box::new(self.kept.book.group_merge(profiles));
        let change = Transition::Merge { devices, profiles };
        let rotation = Rotation { keep: destination.keep.clone(), sender: group.device.clone(), change, keys, names, boxes: BTreeMap::new() };
        let Some(blob) = rotation.boxes_for(group, &destination.key) else { return false };
        relay.probe(&self.room());
        // Retiring the old room never enables backups in it.
        relay.swap_copy(&self.room(), self.key().copy_secret(), Replaces::Retire { keep: false }, blob);
        true
    }

    pub(crate) fn remove_device(&mut self, relay: &dyn Relay, removed: &str) -> bool {
        if self.removing.is_some() {
            return false;
        }
        let Some(blob) = Rotation::seal(self.group(), removed, self.keeps_copy()) else {
            return false;
        };
        self.removing = Some(removed.to_owned());
        relay.probe(&self.room());
        relay.swap_copy(&self.room(), self.key().copy_secret(), Replaces::Retire { keep: self.keeps_copy() }, blob);
        true
    }

    pub(super) fn retired(&mut self, relay: &dyn Relay, blob: &[u8], servers: Profiles<'_>, here: &Here, now_ms: i64) -> Outcome {
        let mut out = Outcome::default();
        let Some(mut rotation) = self.key().open(Sealed::Rotation, blob).and_then(|plain| stored::<Rotation>(&plain)) else {
            return out;
        };
        let me = self.group().device.clone();
        let next = rotation.open(self.group());
        if next.is_none() && !rotation.change.removes(&me) && rotation.boxes.contains_key(&me) {
            return out;
        }
        if let Transition::Merge { profiles, .. } = &rotation.change {
            if next.is_some() {
                let book = &mut self.kept.book;
                let Some(notices) = servers.edit(&mut out, |current| {
                    book.notice(current, here, &me, now_ms);
                    let mut list = current.to_vec();
                    let (changed, notices) = book.merge_group(profiles, &mut list, now_ms);
                    (notices, changed.then(|| Edited { servers: list, replaced: book.took_place() }))
                }) else { return out };
                out.events.extend(notices.into_iter().map(|n| self.notice_event(n)));
            }
        }
        self.leave_rooms(relay);
        let group = &mut self.kept.group;
        group.departed.clear();
        if let Some(home) = self.kept.home.as_mut().filter(|_| next.is_some()) {
            home.renamed();
        }
        if let Some(key) = next {
            rotation.keys.remove(&me);
            if let Transition::Merge { devices, .. } = &rotation.change {
                group.device = devices[&me].clone();
                self.new = true;
            }
            group.key = key;
            group.keep = rotation.keep;
            group.pins = rotation.keys.into_iter().map(|(id, key)| (rotation.change.member(&id), key)).collect();
            let names = std::mem::take(&mut group.names);
            group.seen.retain_mut(|d| {
                if rotation.change.removes(&d.device) {
                    out.events.push(SyncEvent::DeviceLeft { name: names.get(&d.device).filter(|c| !c.name.is_empty()).map_or(&d.name, |c| &c.name).clone() });
                }
                if let Transition::Merge { devices, .. } = &rotation.change {
                    let Some(id) = devices.get(&d.device) else { return false };
                    d.device.clone_from(id);
                }
                group.pins.contains_key(&d.device)
            });
            // A device that left takes its name along; one of a merged group goes by it under its new id. A
            // name taken back is kept too, or a device that was away would bring it back.
            group.names = names.into_iter().filter(|(id, _)| rotation.names.contains_key(id)).map(|(id, chosen)| (rotation.change.member(&id), chosen)).collect();
            for (id, name) in rotation.names {
                let id = rotation.change.member(&id);
                if id != group.device && !group.seen.iter().any(|known| known.device == id) {
                    group.saw(&id, &name, DeviceKind::default(), now_ms);
                }
            }
        } else {
            // No box for this installation. Keep local music and profiles, but
            // never continue to advertise or accept the former group's LAN key.
            // The user of this device is told: it would otherwise only stop syncing.
            let name = group.called(&rotation.sender, &rotation.names.remove(&rotation.sender).unwrap_or_default());
            self.kept.unpaired = true;
            self.kept.home = None;
            self.left_out = !rotation.change.removes(&me);
            group.alone();
            group.unpaired_by = Some(name.clone());
            out.events.push(SyncEvent::Unpaired { name });
        }
        self.elsewhere_now();
        self.save();
        if !self.kept.unpaired { self.connect(relay); }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Hub;
    use crate::profile::tests::{navidrome, phone, youtube};
    use crate::testing::{pair, settle, Device};

    /// The handoff `blob` as nori wrote it before MessagePack.
    fn as_json(key: &GroupKey, blob: &[u8]) -> Vec<u8> {
        let rotation: Rotation = crate::packed::decode(&key.open(Sealed::Rotation, blob).unwrap()).unwrap();
        let mut json = serde_json::to_value(&rotation).unwrap();
        for (device, sealed) in &rotation.boxes {
            json["boxes"][device] = crate::keys::b64(sealed).into();
        }
        key.seal(Sealed::Rotation, &serde_json::to_vec(&json).unwrap())
    }

    #[test]
    fn old_group_and_removed_private_key_cannot_open_even_a_relabelled_box() {
        let hub = Hub::new(0);
        let mut a = Device::new(&hub, "A", phone(), vec![]);
        let mut b = Device::new(&hub, "B", phone(), vec![]);
        pair(&mut a, &mut b, 0);
        settle(&mut [&mut a, &mut b], 0);
        let sender = a.session().group();
        let removed = b.session().group();
        let mut blob = Rotation::seal(sender, &removed.device, false).unwrap();
        let plain = removed.key.open(Sealed::Rotation, &blob).unwrap();
        let mut change: Rotation = crate::packed::decode(&plain).unwrap();
        assert!(!change.boxes.contains_key(&removed.device));
        let next = change.open(sender).unwrap();
        let ciphertext = change.boxes.get(&sender.device).unwrap();
        let info = change.info(&removed.key.room(), &sender.device);
        let public = sender.seed.device_lock();
        assert!(removed.seed.device_lock().open(ciphertext, &info, Some(public.key())).is_none());
        let text = next.text();
        assert!(!plain.windows(text.len()).any(|window| window == text.as_bytes()));
        // A device that was offline when the room retired can still follow its old handoff.
        let old = as_json(&sender.key, &blob);
        assert_eq!(rotated(&sender.key, &sender.device, &sender.seed, &sender.pins, &old), Some((next, sender.device.clone())));
        assert!(rotated(&removed.key, &removed.device, &removed.seed, &removed.pins, &old).is_none());
        change.change = Transition::Remove("other".into());
        assert!(change.open(sender).is_none());
        blob[0] ^= 1;
        assert!(sender.key.open(Sealed::Rotation, &blob).is_none());
    }

    #[test]
    fn a_merge_handoff_opens_the_same_from_either_format() {
        let hub = Hub::new(0);
        let mut a = Device::new(&hub, "A", phone(), vec![navidrome("a", "https://music.example"), youtube("y")]);
        let mut b = Device::new(&hub, "B", phone(), vec![]);
        pair(&mut a, &mut b, 0);
        settle(&mut [&mut a, &mut b], 0);
        // Its removal marker has to survive the format, as it is part of what each box is sealed with.
        a.edit(1, |servers| { servers.pop(); });
        settle(&mut [&mut a, &mut b], 1);
        let (session, me) = (a.session(), b.session().group());
        let group = session.group();
        let keys = group.roster();
        let names = keys.keys().map(|id| (id.clone(), "name".to_string())).collect();
        let devices = keys.keys().map(|id| (id.clone(), format!("new {id}"))).collect();
        let book = &session.kept.book;
        let change = Transition::Merge { devices, profiles: Box::new(book.group_merge(book.destination())) };
        let keep = KeepCopy { replaces: Some([200; 32]), ..group.keep.clone() };
        let next = GroupKey::new();
        let blob = Rotation { keep, sender: group.device.clone(), change, keys, names, boxes: BTreeMap::new() }.boxes_for(group, &next).unwrap();
        for blob in [as_json(&group.key, &blob), blob] {
            assert_eq!(rotated(&me.key, &me.device, &me.seed, &me.pins, &blob), Some((next.clone(), format!("new {}", me.device))));
        }
    }
}
