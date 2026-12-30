//! The group as a device keeps it: the key, the server, this device's name, the devices it has seen and
//! the kept copy's choice. It lives in the app database beside the saved profiles, whose sign-ins it
//! guards as well as they are guarded (the app's own storage on each platform), and never in a backup.

use std::collections::BTreeMap;

use nori_remote::wire::{lenient, DeviceKind};
use nori_settings::settings_store::Settings;
use serde::{Deserialize, Serialize};

use crate::book::Book;
use crate::home::AtHome;
use crate::keys::{b64, random, GroupKey};
use crate::profile::Stamp;

/// Where the group is kept: the app database's `app_kv`, which no backup holds.
const KEPT: &str = "syncGroup";

/// A device of the group as this one last saw it. A device names itself, so the list informs and does
/// not prove.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Seen {
    /// Its id in the group.
    pub device: String,
    /// What a list calls it: the name chosen for it, else its own.
    pub name: String,
    /// What it is, for its icon.
    #[serde(default, deserialize_with = "lenient")]
    pub kind: DeviceKind,
    /// Unix ms.
    pub last_ms: i64,
    /// In the group's room now.
    #[serde(skip)]
    pub online: bool,
    /// What it calls itself, for a rename field left empty.
    #[serde(skip)]
    pub own_name: String,
    /// The name the user chose for it ([`crate::Syncing::rename_device`]), for that field to start from.
    #[serde(skip)]
    pub chosen_name: Option<String>,
}

/// The most characters of a device's chosen name.
const NAME_MOST: usize = 64;

/// The name the user chose for a device on any device of the group; it syncs, the newer choice winning.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Chosen {
    /// Empty: the device goes by its own name again.
    pub name: String,
    pub stamp: Stamp,
}

/// The chosen names by the devices' ids in the group.
pub(crate) type Names = BTreeMap<String, Chosen>;

/// `name` as a list can show it: on one line, and not too long.
pub(crate) fn clean_name(name: &str) -> String {
    let line: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    line.trim().chars().take(NAME_MOST).collect::<String>().trim_end().to_string()
}

/// Puts `devices` in the order a list shows them: those in the group's room first, then the most recently
/// seen.
pub(crate) fn in_order(devices: &mut [Seen]) {
    devices.sort_by(|a, b| b.online.cmp(&a.online).then(b.last_ms.cmp(&a.last_ms)));
}

/// The group's choice to keep a copy on the server; it syncs, the newer choice winning.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct KeepCopy {
    pub on: bool,
    pub stamp: Stamp,
    /// The exact opt-out this choice supersedes. A later one always blocks a retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<[u8; 32]>,
}

pub(crate) mod key_text {
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::keys::GroupKey;

    pub fn serialize<S: Serializer>(key: &GroupKey, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&key.text())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<GroupKey, D::Error> {
        GroupKey::from_text(&String::deserialize(d)?).ok_or_else(|| serde::de::Error::custom("not a group key"))
    }
}

/// Addresses saved before the move can also arrive from a device still on an older release.
pub(crate) fn relay_address<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let mut server = String::deserialize(d)?;
    nori_model::migrate_relay(&mut server);
    Ok(server)
}

/// The group and this device's place in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Group {
    #[serde(with = "key_text")]
    pub key: GroupKey,
    /// Private to this installation. Never included in a welcome, profile or kept copy.
    #[serde(default = "GroupKey::new", with = "key_text")]
    pub seed: GroupKey,
    #[serde(default)]
    pub pins: BTreeMap<String, String>,
    /// Device IDs are single-use. A stale copy must not restore somebody who left.
    #[serde(default)]
    pub departed: std::collections::BTreeSet<String>,
    /// The sync server every device of the group uses.
    #[serde(deserialize_with = "crate::group::relay_address")]
    pub server: String,
    /// This device's id in the group, and its name.
    pub device: String,
    pub name: String,
    /// Under their own names. [`Group::called`] has what the user calls them.
    pub seen: Vec<Seen>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub names: Names,
    pub keep: KeepCopy,
    /// The name of the device that unpaired this one, until the user closes the notice that says so or
    /// pairs again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpaired_by: Option<String>,
}

impl Group {
    pub(crate) fn roster(&self) -> BTreeMap<String, String> {
        let mut keys = self.pins.clone();
        keys.insert(self.device.clone(), self.seed.device_lock().key().text());
        keys
    }

    /// Older installations publish a device key on their first authenticated hello after upgrading.
    pub(crate) fn pin(&mut self, device: &str, public: &str) -> bool {
        if self.departed.contains(device) {
            return false;
        }
        if let Some(pinned) = self.pins.get(device) {
            return pinned == public;
        }
        if crate::keys::LockKey::from_text(public).is_none() || self.pins.values().any(|key| key == public) || public == self.seed.device_lock().key().text() || device == self.device {
            return false;
        }
        self.pins.insert(device.to_owned(), public.to_owned());
        true
    }

    /// No group: nothing of the former one opens or proves anything here anymore.
    pub(crate) fn alone(&mut self) {
        self.key = GroupKey::new();
        self.seed = GroupKey::new();
        self.keep.on = false;
        self.keep.replaces = None;
        self.pins.clear();
        self.departed.clear();
        self.seen.clear();
        self.only_my_name();
        self.unpaired_by = None;
    }

    /// The others' names stay with the group this device left; its own goes with it to the next.
    pub(crate) fn only_my_name(&mut self) {
        let me = &self.device;
        self.names.retain(|device, _| device == me);
    }

    /// This device's own name with the one the user chose for it, for the group it goes to.
    pub(crate) fn renamed(&self) -> Option<(String, String)> {
        Some((self.name.clone(), self.chosen(&self.device)?.to_string()))
    }

    /// Goes by the name chosen for this device in the group it was in before ([`Group::renamed`]).
    pub(crate) fn keep_name(&mut self, renamed: Option<(String, String)>, book: &mut Book) {
        if let Some((own, name)) = renamed {
            self.name = own;
            self.names.insert(self.device.clone(), Chosen { name, stamp: book.next(&self.device) });
        }
    }

    /// The name the user chose for `device`, if any.
    pub(crate) fn chosen(&self, device: &str) -> Option<&str> {
        self.names.get(device).map(|c| c.name.as_str()).filter(|n| !n.is_empty())
    }

    /// What lists call `device`, which calls itself `own`.
    pub(crate) fn called(&self, device: &str, own: &str) -> String {
        self.chosen(device).unwrap_or(own).to_string()
    }

    /// `device` left the group for good.
    pub(crate) fn depart(&mut self, device: &str) {
        self.departed.insert(device.to_string());
        self.pins.remove(device);
        self.names.remove(device);
    }

    /// Takes the choices of `theirs` newer than the ones here; whether there were any.
    pub(crate) fn take_names(&mut self, theirs: Names) -> bool {
        let mut changed = false;
        for (device, mut chosen) in theirs {
            if self.departed.contains(&device) || self.names.get(&device).is_some_and(|c| c.stamp >= chosen.stamp) {
                continue;
            }
            chosen.name = clean_name(&chosen.name);
            self.names.insert(device, chosen);
            changed = true;
        }
        changed
    }

    /// Whether a choice here is newer than in `theirs`, or missing there.
    pub(crate) fn names_ahead(&self, theirs: &Names) -> bool {
        self.names.iter().any(|(device, c)| theirs.get(device).is_none_or(|t| t.stamp < c.stamp))
    }

    /// `device` was seen now as `name`, a `kind` of device.
    pub(crate) fn saw(&mut self, device: &str, name: &str, kind: DeviceKind, now_ms: i64) {
        match self.seen.iter_mut().find(|s| s.device == device) {
            Some(s) => (s.name, s.kind, s.last_ms) = (name.to_string(), kind, now_ms),
            None => {
                // Paired again: being unpaired is old news.
                self.unpaired_by = None;
                self.seen.push(Seen { device: device.to_string(), name: name.to_string(), kind, last_ms: now_ms, online: false, own_name: String::new(), chosen_name: None });
            }
        }
    }
}

pub(crate) fn new_device_id() -> String {
    b64(&random::<16>())
}

/// The group and the profile sync, kept together.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Kept {
    /// After removal keep the local profile identities and notice, with no group to contact.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unpaired: bool,
    pub group: Group,
    pub book: Book,
    /// An opt-out observed before the device that made it could send its choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_off: Option<[u8; 32]>,
    /// Local opt-outs explicitly superseded since the last relay read. If we lose
    /// the connection between toggles, any one of these may be the last one delivered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prior_off: Vec<[u8; 32]>,
    /// The home room of a private server this device looked in, or that its pairing settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<AtHome>,
    /// The note of the devices that left (parting.rs) is to be read, kept copy or not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub note_due: bool,
}

impl Kept {
    pub(crate) fn new(group: Group, book: Book) -> Kept {
        Kept { unpaired: false, group, book, observed_off: None, prior_off: Vec::new(), home: None, note_due: false }
    }

    /// The group kept in `settings`' database; None on a device that never paired.
    pub(crate) fn load(settings: &Settings) -> Option<Kept> {
        let mut kept: Kept = serde_json::from_str(&settings.app_value(KEPT)?).ok()?;
        // Older copies used only the pending notice to record a removal. Dismissing it
        // must not open a new group when the app next starts.
        kept.unpaired |= kept.group.unpaired_by.is_some();
        kept.book.pictures = settings.pictures();
        Some(kept)
    }

    /// Re-pairing still needs to know which local libraries belong to a different device.
    pub(crate) fn previous_book(settings: &Settings) -> Book {
        let mut book = Self::load(settings).filter(|k| k.unpaired).map(|k| k.book).unwrap_or_default();
        book.pictures = settings.pictures();
        book
    }

    /// [`Group::renamed`] of a device in no group anymore.
    pub(crate) fn previous_name(settings: &Settings) -> Option<(String, String)> {
        Self::load(settings).filter(|k| k.unpaired)?.group.renamed()
    }

    pub(crate) fn save(&self, settings: &Settings) {
        settings.keep_app_value(KEPT, serde_json::to_string(self).expect("the group serializes"));
    }
}

/// A synced local profile belongs to its original device. Even when temporarily disconnected
/// it must never fall back to scanning this device's own music.
pub fn imported_files(settings: &Settings, local: &str) -> bool {
    Kept::load(settings).is_some_and(|k| k.book.imported(local))
}

/// Check a candidate before replacing a stored login or opening its library. Sign-in
/// can run before the sync connection starts, including on an offline device.
pub fn accepts_account(settings: &Settings, local: &str, account: &str) -> bool {
    Kept::load(settings).is_none_or(|k| k.unpaired || k.book.check_account(local, Some(account)) == crate::SignInCheck::Accepted)
}

/// Whether this device belongs to a group.
pub fn paired(settings: &Settings) -> bool {
    Kept::load(settings).is_some_and(|k| !k.unpaired)
}

/// What Reset pairing does, for its confirmation and the screen after it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ResetNotice {
    /// The other devices that keep their data and stop syncing with this one.
    pub others: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_in_the_room_come_first_then_the_most_recently_seen() {
        let seen = |device: &str, last_ms: i64, online: bool| Seen { device: device.into(), name: device.into(), kind: DeviceKind::Desktop, last_ms, online, own_name: String::new(), chosen_name: None };
        let mut devices = vec![seen("iPad", 1_000, false), seen("MacBook", 5_000, false), seen("PC", 2_000, true)];
        in_order(&mut devices);
        assert_eq!(devices.iter().map(|d| d.device.as_str()).collect::<Vec<_>>(), ["PC", "MacBook", "iPad"]);
    }
}
