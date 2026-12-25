//! The relay commits exactly one transition for an old room. Knowing the old
//! group key lets a device read the transition, but not any other device's box.
use super::*;
use crate::keys::{b64, unb64, LockKey};

#[derive(Serialize, Deserialize)]
pub(super) struct Rotation {
    keep: KeepCopy,
    sender: String,
    removed: String,
    keys: BTreeMap<String, String>,
    names: BTreeMap<String, String>,
    boxes: BTreeMap<String, String>,
}

impl Rotation {
    fn info(&self, room: &RoomName, recipient: &str) -> Vec<u8> {
        serde_json::to_vec(&("nori rotate 1", room.as_str(), &self.keep, &self.sender, &self.removed, &self.keys, &self.names, recipient)).expect("rotation context serializes")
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
        let mut rotation = Rotation {
            keep: KeepCopy { on: keep, stamp: group.keep.stamp.clone(), replaces: None },
            sender: group.device.clone(),
            removed: removed.to_owned(),
            keys,
            names,
            boxes: BTreeMap::new(),
        };
        let next = GroupKey::new();
        let lock = group.seed.device_lock();
        let room = group.key.room();
        for (device, key) in &rotation.keys {
            let public = LockKey::from_text(key)?;
            let sealed = public.seal(next.text().as_bytes(), &rotation.info(&room, device), Some(&lock))?;
            rotation.boxes.insert(device.clone(), b64(&sealed));
        }
        let blob = group.key.seal(Sealed::Rotation, &serde_json::to_vec(&rotation).ok()?);
        (blob.len() <= PAYLOAD_MOST).then_some(blob)
    }

    fn open(&self, group: &Group) -> Option<GroupKey> {
        let sender = LockKey::from_text(self.keys.get(&self.sender)?)?;
        let lock = group.seed.device_lock();
        if self.keys.keys().ne(self.names.keys())
            || self.keys.keys().ne(self.boxes.keys())
            || self.keys.get(&group.device)? != &lock.key().text()
            || self.keys.contains_key(&self.removed)
            || group.pins.iter().any(|(id, key)| self.keys.get(id).is_some_and(|k| k != key))
        {
            return None;
        }
        let sealed = unb64(self.boxes.get(&group.device)?)?;
        let plain = lock.open(&sealed, &self.info(&group.key.room(), &group.device), Some(&sender))?;
        GroupKey::from_text(std::str::from_utf8(&plain).ok()?)
    }
}

impl Session {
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

    /// The key the group `parting` left went on under, when the device that made it had not heard and
    /// still counted this one in.
    pub(super) fn rotated_past(&self, parting: &parting::Parting, blob: &[u8]) -> Option<GroupKey> {
        let group = self.group();
        // The seed that opens it is this device's only while it keeps its id.
        if parting.device != group.device {
            return None;
        }
        let rotation: Rotation = serde_json::from_slice(&parting.key.open(Sealed::Rotation, blob)?).ok()?;
        rotation.open(&Group { key: parting.key.clone(), pins: BTreeMap::new(), ..group.clone() })
    }

    pub(super) fn retired(&mut self, relay: &dyn Relay, blob: &[u8], now_ms: i64) -> Outcome {
        let mut out = Outcome::default();
        let Some(mut rotation) = self.key().open(Sealed::Rotation, blob).and_then(|plain| serde_json::from_slice::<Rotation>(&plain).ok()) else {
            return out;
        };
        let me = self.group().device.clone();
        let next = rotation.open(self.group());
        if next.is_none() && rotation.removed != me && rotation.boxes.contains_key(&me) {
            return out;
        }
        relay.leave(&self.room());
        let group = &mut self.kept.group;
        group.departed.clear();
        if let Some(home) = self.kept.home.as_mut().filter(|_| next.is_some()) {
            home.renamed();
        }
        if let Some(key) = next {
            rotation.keys.remove(&me);
            group.key = key;
            group.keep = rotation.keep;
            group.pins = rotation.keys;
            group.seen.retain(|d| {
                if d.device == rotation.removed {
                    out.events.push(SyncEvent::DeviceLeft { name: d.name.clone() });
                }
                group.pins.contains_key(&d.device)
            });
            for (id, name) in rotation.names {
                if id != me && !group.seen.iter().any(|known| known.device == id) {
                    group.saw(&id, &name, DeviceKind::default(), now_ms);
                }
            }
        } else {
            // No box for this installation. Keep local music and profiles, but
            // never continue to advertise or accept the former group's LAN key.
            // The user of this device is told: it would otherwise only stop syncing.
            let name = rotation.names.remove(&rotation.sender).unwrap_or_default();
            self.kept.unpaired = true;
            self.kept.home = None;
            // No session follows that could still say it.
            for p in std::mem::take(&mut self.kept.partings) {
                relay.leave(&p.key.room());
            }
            self.left_out = rotation.removed != me;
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
    use crate::profile::tests::phone;
    use crate::testing::{pair, settle, Device};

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
        let mut change: Rotation = serde_json::from_slice(&plain).unwrap();
        assert!(!change.boxes.contains_key(&removed.device));
        let next = change.open(sender).unwrap();
        let ciphertext = unb64(change.boxes.get(&sender.device).unwrap()).unwrap();
        let info = change.info(&removed.key.room(), &sender.device);
        let public = sender.seed.device_lock();
        assert!(removed.seed.device_lock().open(&ciphertext, &info, Some(public.key())).is_none());
        assert!(!String::from_utf8(plain).unwrap().contains(&next.text()));
        change.removed = "other".into();
        assert!(change.open(sender).is_none());
        blob[0] ^= 1;
        assert!(sender.key.open(Sealed::Rotation, &blob).is_none());
    }
}
