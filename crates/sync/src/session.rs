//! A paired device in its group's room: it says who it is, tells the others its profiles and takes
//! theirs, keeps the group's copy on the server, and notices devices arriving and leaving. Everything
//! it says is sealed with the group key; the server passes it on unread.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use nori_remote::wire::packed::GroupMessage;
use nori_remote::wire::{lenient, DeviceKind};
use nori_settings::settings::SavedServer;
use nori_settings::settings_store::Settings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::book::{Changes, Notice, MergeOffer};
use crate::group::{clean_name, Chosen, Group, KeepCopy, Kept, Names, ResetNotice, Seen};
use crate::home::AtHome;
use crate::keys::{b64, random, sha256, GroupKey, RoomName, Sealed};
use crate::parting::Parting;
use crate::profile::{Here, NeededPlugin, Plays, SignInCheck};
use crate::room::{Asked, Direct, Heard, Member, Refusal, Relay, Replaces, RoomKind, To, DIRECT, PAYLOAD_MOST};

/// The version of what devices say to each other. A change older devices cannot read raises
/// [`READ_BY`] too.
const VERSION: u32 = 5;
/// The oldest version that reads what this one says.
const READ_BY: u32 = 5;
/// Changing the live remote protocol does not invalidate the encrypted copy on disk.
pub(crate) const COPY_VERSION: u32 = 4;
/// The largest kept copy the server takes by default.
pub(crate) const COPY_BYTES: usize = 1 << 20;
/// The most bytes of pictures in one direct exchange: a door reads requests of up to 1 MiB, in which their
/// base64 leaves room for the profiles. The other device asks for the rest.
const DIRECT_PICTURES: usize = 200 << 10;
/// The wait before a kept copy the server refused is tried again, which doubles up to the longest: the
/// server's limits count by the minute.
pub(crate) const COPY_AGAIN_MS: i64 = 60 * 1000;
const COPY_AGAIN_MAX_MS: i64 = 60 * 60 * 1000;
/// A part's head: the message's id, the part's index and how many parts there are.
const PART_HEAD: usize = 8 + 2 + 2;
/// The most of a message one part carries: a payload less the seal's nonce and tag, and the head.
const PART_BYTES: usize = PAYLOAD_MOST - 24 - 16 - PART_HEAD;
/// The largest message taken in parts: what the server passes from one device in a minute by default.
const PARTS_MOST: usize = 4 << 20;

/// Who a device is, as it tells the others.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Card {
    /// It reads a change of playback on a broadcast to the group, even on a different profile.
    #[serde(default, rename = "p", skip_serializing_if = "std::ops::Not::not")]
    plays_on_broadcast: bool,
    #[serde(default)]
    contacts: Contacts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    public: Option<String>,
    device: String,
    /// What the user calls it, which is all a nori without [`Card::names`] can show.
    name: String,
    /// What it calls itself, when that is something else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    own: Option<String>,
    /// The names chosen for the group's devices.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    names: Names,
    #[serde(default, deserialize_with = "lenient")]
    kind: DeviceKind,
    plays: Plays,
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    open: Option<Open>,
    /// The invite of the jam it hosts, for the group's devices alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    jam: Option<String>,
    /// A hash of the profiles and the copy's choice the device holds ([`Session::held`]): a device that
    /// holds the same sends it nothing of them. An older device names none, and hears them all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    held: Option<String>,
}

/// Identity shown to other profiles. Never include a device's queue or state.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteCard {
    pub id: String,
    pub name: String,
    #[serde(deserialize_with = "lenient")]
    pub kind: DeviceKind,
}

/// The synced profile a device has open for remote control, and who its remote control says it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Open {
    #[serde(default)]
    pub playing: bool,
    /// Its sync identity.
    pub profile: String,
    /// Remote control's own card, passed on unread.
    pub remote: RemoteCard,
}

/// A device of the group with another profile open for remote control than the one asked about.
#[derive(Debug, Clone, PartialEq)]
pub struct Elsewhere {
    pub playing: bool,
    /// Its id in the group.
    pub device: String,
    /// Who its remote control says it is.
    pub remote: RemoteCard,
}

/// What a group's devices say to each other.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
enum Said {
    /// Each end challenges the other when the relay introduces them.
    Challenge { nonce: Token },
    Proof { echo: Token, card: Card, new: bool },
    /// LAN profile exchange and legacy version notices. `answer` to another's hello, `new` when it was just paired.
    Hello { card: Card, answer: bool, new: bool },
    /// Profiles and markers, and the kept copy's choice: `whole` when it is everything the device holds.
    Profiles {
        changes: Changes,
        keep: KeepCopy,
        whole: bool,
        /// The sender is saving this edit to the kept copy.
        #[serde(default, skip_serializing_if = "core::ops::Not::not")]
        saving: bool,
    },
    /// Names chosen for devices just now. A nori that knows none passes it over.
    Names {
        names: Names,
        /// The sender is saving them to the kept copy.
        #[serde(default, skip_serializing_if = "core::ops::Not::not")]
        saving: bool,
    },
    /// The device leaves the group.
    Bye,
    /// Remote control's, for the devices with synced profile `profile` open; sync passes it on unread.
    // Remote control only travels in live frames. Its compact header selects
    // a tuple directly, bypassing the tagged envelope's intermediate buffer.
    #[serde(skip)]
    Remote {
        profile: String,
        message: GroupMessage,
        /// The one bit other profiles need. Never inferred from remote control's private payload.
        playing: Option<bool>,
    },
    /// The profile the device has open for remote control now, if any, and the invite of the jam it hosts.
    Opened {
        open: Option<Open>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        jam: Option<String>,
    },
    /// Open synced profile `profile` here: a device of the group picked this one for it.
    Switch { profile: String },
}

impl Said {
    /// An introduction carries the versions a peer can compare before accepting the message.
    fn introduces(&self) -> bool {
        matches!(self, Said::Challenge { .. } | Said::Proof { .. } | Said::Hello { .. })
    }
}

/// What a device says, with the versions that can read it.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope<T> {
    v: u32,
    read_by: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    live: Option<Live>,
    said: T,
}

type Token = [u8; 16];

/// Inside the authenticated envelope. Relay-assigned member numbers are routing hints only.
#[derive(Serialize, Deserialize)]
struct Live {
    sender: Token,
    target: Option<Token>,
    sequence: u64,
}

enum Peer {
    Waiting { nonce: Token, sender: Option<Token> },
    Ready { sender: Token, last: u64 },
}

impl Peer {
    fn sender(&self) -> Option<Token> {
        match self {
            Self::Waiting { sender, .. } => *sender,
            Self::Ready { sender, .. } => Some(*sender),
        }
    }
}

/// The group's kept copy.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Copy<State = Changes> {
    #[serde(default)]
    contacts: Contacts,
    /// What the contacts are, for a device that has not met them yet.
    #[serde(default, deserialize_with = "lenient")]
    kinds: BTreeMap<String, DeviceKind>,
    /// The names chosen for them. An older nori saves the copy without.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    names: Names,
    v: u32,
    pub(crate) read_by: u32,
    changes: State,
    keep: KeepCopy,
    /// Its writer had read the note of the devices that left (parting.rs). An older nori leaves this out.
    #[serde(default)]
    noted: bool,
}

/// What a group's kept copy tells a device that joins by the group's key alone (home.rs).
pub(crate) struct Copied {
    pub profiles: Changes,
    pub keep: KeepCopy,
    /// The group's devices: their public keys, and what a list shows of them.
    pub pins: BTreeMap<String, String>,
    pub seen: Vec<Seen>,
    pub names: Names,
    pub departed: BTreeSet<String>,
}

impl Default for Copied {
    /// No copy: the group's own choice comes with its first word, and any of it is newer than this.
    fn default() -> Copied {
        let keep = KeepCopy { on: true, stamp: Default::default(), replaces: None };
        Copied { profiles: Changes::default(), keep, pins: BTreeMap::new(), seen: Vec::new(), names: Names::new(), departed: BTreeSet::new() }
    }
}

/// A record written as JSON, before MessagePack.
pub(crate) fn legacy(plain: &[u8]) -> bool {
    plain.trim_ascii_start().starts_with(b"{")
}

/// The next save replaces the relay's old records using the usual compare-and-swap.
pub(crate) fn stored<T: serde::de::DeserializeOwned>(plain: &[u8]) -> Option<T> {
    if legacy(plain) {
        serde_json::from_slice(plain).ok()
    } else {
        crate::packed::decode(plain)
    }
}

/// Reads `blob`, the kept copy of the group with `key`; an error when only a newer nori reads it.
pub(crate) fn read_copy(key: &GroupKey, blob: &[u8], now_ms: i64) -> Result<Copied, ()> {
    let copy: Copy = key.open(Sealed::Copy, blob).and_then(|p| stored(&p)).filter(|c: &Copy| c.read_by <= COPY_VERSION).ok_or(())?;
    let mut copied = Copied { profiles: copy.changes, keep: copy.keep, names: copy.names, ..Copied::default() };
    for (device, contact) in copy.contacts {
        let Some((name, public)) = contact else {
            copied.departed.insert(device);
            continue;
        };
        let kind = copy.kinds.get(&device).copied().unwrap_or_default();
        copied.seen.push(Seen { device: device.clone(), name, kind, last_ms: now_ms, online: false, own_name: String::new(), chosen_name: None });
        copied.pins.insert(device, public);
    }
    Ok(copied)
}

/// What a client shows of what happened in the group.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SyncEvent {
    /// "New device paired: `name`".
    NewDevice { name: String },
    /// `name` left the group: it was paired into another, or its pairing was reset.
    DeviceLeft { name: String },
    /// Device `name` unpaired this one: it keeps its profiles and music, in a group of its own.
    Unpaired { name: String },
    /// A device of the group said what only a newer nori reads: this one needs an update.
    UpdateThis,
    /// `name` runs a nori too old to read this one: it needs an update.
    UpdateOther { name: String },
    Refused { reason: Refusal },
    /// Profile `profile` was changed on devices `kept` and `other` at once: `kept`'s change stays, and
    /// [`crate::Syncing::use_other`] with `id` takes `other`'s instead.
    Conflict { id: String, profile: String, kept: String, other: String },
    /// Device `removed` removed profile `profile` while device `changed` changed it: it stays removed,
    /// and [`crate::Syncing::use_other`] with `id` restores it as `changed` left it.
    RemovedWhileChanged { id: String, profile: String, removed: String, changed: String },
    /// Another device moved profile `profile` to another server: this device's client certificate for
    /// it was dropped, and the client asks for one again.
    CertificateDropped { profile: String },
    /// The kept copy grew past what the server keeps: it is no longer saved.
    CopyTooLarge,
}

/// The kept copy on the server, as this device last knew it.
#[derive(Debug, PartialEq, Eq)]
enum OnServer {
    /// Not read since this session started: read before a save.
    Unknown,
    /// A read is in flight. Its reply merges all edits made in the meantime.
    Reading,
    /// Peers saving changes we received live. Read before our next write
    /// or if any of them leaves. Several can be editing at the same time.
    Writers(BTreeSet<Member>),
    /// What a save is to replace.
    Known(Replaces),
    /// An unreadable or newer copy must survive subsequent local changes.
    Unreadable,
}

impl OnServer {
    fn saving(&mut self, from: Member) {
        match self {
            Self::Unreadable | Self::Reading => {}
            Self::Writers(writers) => { writers.insert(from); }
            Self::Known(_) | Self::Unknown => *self = Self::Writers(BTreeSet::from([from])),
        }
    }
}

/// What remote control hears in the group room.
#[derive(Debug, Clone, PartialEq)]
pub enum RemoteHeard {
    /// A peer can now receive the initial playback state.
    Ready { device: String },
    /// Device `device` (its group id) said `message` for synced profile `profile`.
    Said { device: String, profile: String, message: GroupMessage },
    /// Device `device` left the room; `for_good` when it left the group itself, and is not only a
    /// connection that ended.
    Left { device: String, for_good: bool },
    /// A device opened another profile for remote control, or none.
    Opened,
}

/// What a call did, for the client to carry out.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// The profiles as they are now, when sync changed them: the client keeps this list.
    pub servers: Option<Vec<SavedServer>>,
    /// Changes already applied to the live settings. Only the notifications remain.
    pub applied: Vec<crate::ProfilesSynced>,
    /// The profile (its id here) a device of the group asked this one to open.
    pub switch: Option<String>,
    pub events: Vec<SyncEvent>,
    pub remote: Vec<RemoteHeard>,
}

/// A new login can be refused. A session found on this device must be preserved.
pub(crate) enum Login {
    New(Option<String>),
    Existing(String),
}

/// The profiles as an edit leaves them, and those a merge dropped, each with the one in its place.
pub(crate) struct Edited {
    pub(crate) servers: Vec<SavedServer>,
    pub(crate) replaced: Vec<(String, String)>,
}

impl From<Vec<SavedServer>> for Edited {
    fn from(servers: Vec<SavedServer>) -> Self {
        Edited { servers, replaced: Vec::new() }
    }
}

/// A standalone session works on its caller's list. A running client merges
/// against the latest settings in one edit, even if the UI is editing too.
#[derive(Clone, Copy)]
pub(crate) enum Profiles<'a> {
    Listed(&'a [SavedServer]),
    Stored(&'a Settings),
}

impl Profiles<'_> {
    /// Keep the lock only for the in-memory merge. Sending replies, saving
    /// the book and notifying the client all happen after releasing it.
    pub(crate) fn edit<T>(self, out: &mut Outcome, change: impl FnOnce(&[SavedServer]) -> (T, Option<Edited>)) -> Option<T> {
        match self {
            Self::Listed(list) => {
                let (value, next) = change(list);
                out.servers = next.map(|n| n.servers);
                Some(value)
            }
            Self::Stored(settings) => Self::edit_stored(settings, out, |current| change(current)),
        }
    }

    /// The caller can record a local sign-in before comparing the profiles for a merge. The
    /// sign-in itself is already visible to the client and should not reopen the player.
    fn edit_stored<T>(settings: &Settings, out: &mut Outcome, change: impl FnOnce(&mut [SavedServer]) -> (T, Option<Edited>)) -> Option<T> {
        let (mut local, mut replaced) = (Vec::new(), Vec::new());
        let result = settings.update(|prefs| {
            let (value, next) = change(&mut prefs.servers);
            if let Some(next) = next {
                let (mut after, synced) = crate::syncing::synced(prefs, next.servers, &next.replaced);
                // Reachable under its own id until it is known to hold no files.
                for (old, _) in &next.replaced {
                    if let Some(s) = prefs.servers.iter().find(|s| s.id == *old) {
                        local.push(SavedServer { sync_off: true, ..s.clone() });
                    }
                }
                after.servers.extend_from_slice(&local);
                replaced = next.replaced;
                *prefs = after;
                out.applied.push(synced);
            }
            value
        });
        // Outside the settings lock. In the order they merged, so what one had goes on with the next.
        let kept: Vec<&str> = replaced.iter().filter(|(old, into)| settings.merge_profile(old, into)).map(|(old, _)| old.as_str()).collect();
        local.retain(|s| !kept.contains(&s.id.as_str()));
        if !local.is_empty() {
            settings.update(|prefs| prefs.servers.retain(|s| !local.contains(s)));
            if let Some(told) = out.applied.last_mut() {
                told.removed.extend(local.into_iter().map(|s| s.id));
            }
        }
        result
    }
}

impl Outcome {
    fn profiles_changed(&self) -> bool {
        self.servers.is_some() || !self.applied.is_empty()
    }
}

/// Which nearby devices still need a direct exchange after a profile change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanTargets {
    /// An edit here or a change only this device received.
    Everyone,
    /// The relay already sent the same change to the whole room.
    OutsideRoom,
}

/// One paired device.
pub struct Session {
    /// One notification covers every change before the settings watcher runs.
    lan_targets: Option<LanTargets>,
    kept: Kept,
    store: Arc<Settings>,
    connection: Token,
    sequence: Cell<u64>,
    peers: BTreeMap<Member, Peer>,
    /// The members that said who they are.
    members: BTreeMap<Member, Card>,
    /// Just paired: its hellos say so while this session lasts, to the devices that reach the room late too.
    new: bool,
    /// The profile open here for remote control, as the others are told.
    open: Option<Open>,
    /// The invite of the jam hosted here.
    jam: Option<String>,
    /// Deadline to announce a play or pause if no other message reached the whole group.
    playing_at: Cell<Option<i64>>,
    on_server: OnServer,
    /// A removal awaiting the relay’s single committed handoff for this connection.
    removing: Option<String>,
    /// The group went on to a new key without this device, which nobody unpaired: they had not met yet.
    left_out: bool,
    /// The room of the group's note of who left, while this device reads it.
    notes: Option<RoomName>,
    /// It was read on this connection.
    note_seen: bool,
    /// The devices known when it was passed over because as many were in the room: any other there means
    /// that one of these may be missing.
    note_passed: Option<BTreeSet<String>>,
    /// The kept copy was last too large to save.
    too_large: bool,
    /// When a kept copy the server refused is read and saved again (Unix ms), and how often it was
    /// refused on this connection.
    copy_again: (Option<i64>, u32),
    /// The message each member is sending in parts, so far.
    parts: BTreeMap<Member, Parts>,
}

/// A message arriving in parts, in order.
struct Parts {
    id: [u8; 8],
    count: u16,
    /// The index of the part expected next.
    next: u16,
    bytes: Vec<u8>,
}

impl Parts {
    /// Takes one part, `plain` as sealed; the whole message once its last part came. Anything out of
    /// order drops what came so far.
    fn take(parts: &mut BTreeMap<Member, Parts>, from: Member, plain: &[u8]) -> Option<Vec<u8>> {
        let (head, piece) = plain.split_at_checked(PART_HEAD)?;
        let id: [u8; 8] = head[..8].try_into().expect("8 bytes");
        let (index, count) = (u16::from_be_bytes([head[8], head[9]]), u16::from_be_bytes([head[10], head[11]]));
        if count == 0 || index >= count {
            return None;
        }
        if index == 0 {
            parts.insert(from, Parts { id, count, next: 0, bytes: Vec::new() });
        }
        let at = parts.get_mut(&from)?;
        if at.id != id || at.count != count || index != at.next || at.bytes.len() + piece.len() > PARTS_MOST {
            parts.remove(&from);
            return None;
        }
        at.bytes.extend_from_slice(piece);
        at.next += 1;
        (at.next == count).then(|| parts.remove(&from).expect("taken above").bytes)
    }
}

impl Session {
    /// The group `store` keeps; None on a device that never paired, which then does nothing at all.
    pub fn open(store: Arc<Settings>) -> Option<Session> {
        Self::open_with(store, |_| {})
    }

    pub(crate) fn open_with(store: Arc<Settings>, reconcile: impl FnOnce(&mut Kept)) -> Option<Session> {
        let mut kept = Kept::load(&store).filter(|k| !k.unpaired)?;
        reconcile(&mut kept);
        // Persist an upgraded installation's seed before another device can pin its key.
        kept.save(&store);
        Some(Session::with(kept, store, false))
    }

    pub(crate) fn with(kept: Kept, store: Arc<Settings>, new: bool) -> Session {
        Session {
            lan_targets: None,
            kept,
            store,
            removing: None,
            connection: random(),
            sequence: Cell::new(0),
            peers: BTreeMap::new(),
            members: BTreeMap::new(),
            new,
            open: None,
            jam: None,
            playing_at: Cell::new(None),
            on_server: OnServer::Unknown,
            left_out: false,
            notes: None,
            note_seen: false,
            note_passed: None,
            too_large: false,
            copy_again: (None, 0),
            parts: BTreeMap::new(),
        }
    }

    /// Picture `name`, come with a synced profile.
    pub(crate) fn picture(&self, name: &str) -> Option<Vec<u8>> {
        self.kept.book.picture(name)
    }

    pub(crate) fn pictures_unsent(&self) -> Vec<String> {
        self.kept.book.pictures_unsent()
    }

    /// Include local edits made while sync was away before preparing a welcome or handoff.
    pub(crate) fn for_pairing(&mut self, servers: &[SavedServer], here: &Here, now_ms: i64) -> &Kept {
        let by = self.group().device.clone();
        self.kept.book.notice(servers, here, &by, now_ms);
        self.save();
        &self.kept
    }

    pub(crate) fn save(&self) {
        self.kept.save(&self.store);
    }

    /// Only a completed pairing can supply a default for future invitations. A device
    /// that already chose a relay keeps it, even when joining a group elsewhere.
    pub(crate) fn save_pairing(&self) {
        self.save();
        if !nori_remote::is_public_server(self.server()) && crate::wire::server_url(self.server()).is_some() {
            self.store.change(|p| {
                let mut next = p.clone();
                next.sync_server.get_or_insert_with(|| self.server().to_string());
                next
            });
        }
    }

    pub(crate) fn group(&self) -> &Group {
        &self.kept.group
    }

    /// A device this one just let into the group: it is no news when it says hello.
    pub(crate) fn admitted(&mut self, device: &str, name: &str, kind: DeviceKind, public: Option<&str>, now_ms: i64) {
        if let Some(public) = public {
            self.kept.group.pin(device, public);
        }
        self.kept.group.saw(device, name, kind, now_ms);
        self.copy_after_new_contact();
        self.save();
    }

    fn copy_after_new_contact(&mut self) {
        // The new device saves its contact on joining. A later write needs
        // the updated copy, even if the profiles still match.
        if matches!(self.on_server, OnServer::Known(_)) {
            self.on_server = OnServer::Unknown;
        }
    }

    pub(crate) fn key(&self) -> &GroupKey {
        &self.group().key
    }

    pub(crate) fn room(&self) -> RoomName {
        self.group().key.room()
    }

    /// The sync server the group uses: the client connects its [`Relay`] there.
    pub fn server(&self) -> &str {
        &self.group().server
    }

    /// Joins the group's room; the device then says who it is and catches up.
    pub fn connect(&self, relay: &dyn Relay) {
        relay.join(&self.room(), RoomKind::Group);
    }

    /// The group's other devices, with when each was last seen: those in the room first, then the most
    /// recently seen.
    pub fn devices(&self) -> Vec<Seen> {
        let online = |s: &Seen| self.members.values().any(|c| c.device == s.device);
        let mut seen: Vec<Seen> = self.group().seen.iter().map(|s| self.named(Seen { online: online(s), ..s.clone() })).collect();
        crate::group::in_order(&mut seen);
        seen
    }

    /// This device as the group's lists show it, a `kind` of device.
    pub(crate) fn this_device(&self, kind: DeviceKind, now_ms: i64) -> Seen {
        let group = self.group();
        self.named(Seen { device: group.device.clone(), name: group.name.clone(), kind, last_ms: now_ms, online: true, own_name: String::new(), chosen_name: None })
    }

    /// `seen`, under its own name, as a list shows it.
    fn named(&self, seen: Seen) -> Seen {
        let chosen_name = self.group().chosen(&seen.device).map(str::to_string);
        Seen { name: chosen_name.clone().unwrap_or_else(|| seen.name.clone()), own_name: seen.name, chosen_name, ..seen }
    }

    /// What the group calls this device.
    pub(crate) fn my_name(&self) -> String {
        self.group().called(&self.group().device, &self.group().name)
    }

    /// The name the user chose for this device.
    pub(crate) fn my_chosen_name(&self) -> Option<String> {
        self.group().chosen(&self.group().device).map(str::to_string)
    }

    /// What `device` is called, if the user ever renamed it: the name chosen, or its own again once that was
    /// taken back. What the device last said of itself may still be the former name.
    pub(crate) fn name_given(&self, device: &str) -> Option<String> {
        self.group().names.contains_key(device).then(|| self.device_name(device)).filter(|name| !name.is_empty())
    }

    /// Calls `device`, this one or another of the group, `name` on every device; blank or its own name, it
    /// goes by its own again. Whether that changed it, with what to tell the user; None for a device not in
    /// the group.
    pub(crate) fn rename_device(&mut self, relay: &dyn Relay, device: &str, name: &str) -> Option<(bool, Vec<SyncEvent>)> {
        let group = self.group();
        let own = if device == group.device { &group.name } else { &group.seen.iter().find(|s| s.device == device)?.name };
        let name = Some(clean_name(name)).filter(|n| n != own).unwrap_or_default();
        if group.chosen(device).unwrap_or_default() == name {
            return Some((false, Vec::new()));
        }
        let stamp = self.kept.book.next(&self.kept.group.device);
        let chosen = Chosen { name, stamp };
        self.kept.group.names.insert(device.to_string(), chosen.clone());
        if self.keeps_copy() || !self.peers.is_empty() {
            relay.probe(&self.room());
        }
        let saving = self.keeps_copy() && self.on_server != OnServer::Unreadable;
        self.say(relay, To::Everyone, &Said::Names { names: Names::from([(device.to_string(), chosen)]), saving });
        let events = self.keeps_copy().then(|| self.put_copy(relay)).flatten().into_iter().collect();
        self.save();
        Some((true, events))
    }

    /// Takes the names chosen elsewhere into the group; whether any was news.
    fn take_names(&mut self, names: Names) -> bool {
        names.values().for_each(|c| self.kept.book.seen(&c.stamp));
        self.kept.group.take_names(names)
    }

    /// Whether the group keeps a copy on the server.
    pub fn keeps_copy(&self) -> bool {
        self.group().keep.on && self.kept.observed_off.is_none()
    }

    /// Whether profile `local` syncs: removing it removes it from every paired device, and turning its
    /// sync off asks whether to remove it there.
    pub fn synced(&self, local: &str) -> bool {
        self.kept.book.synced(local)
    }

    /// Whether the other devices are to be asked about: saving `edited` over synced profile `saved` gives
    /// it an address they do not have.
    pub fn asks_address(&self, saved: &SavedServer, edited: &SavedServer) -> bool {
        self.kept.book.asks_address(saved, edited)
    }

    pub(crate) fn libraries_elsewhere(&self) -> Vec<String> {
        self.kept.book.libraries_elsewhere()
    }

    pub fn offers(&self, servers: &[SavedServer]) -> Vec<MergeOffer> {
        self.kept.book.offers(servers)
    }

    /// The plugins the synced profiles play from that `here` runs plugins for and lacks.
    pub fn needed(&self, here: &Here) -> Vec<NeededPlugin> {
        self.kept.book.needed(here)
    }

    /// Profile `local`'s sync identity, the same on every device, while it syncs.
    pub(crate) fn sync_id(&self, local: &str) -> Option<&str> {
        self.kept.book.sync_id(local)
    }

    /// Remote control's `message` for synced profile `profile`, to device `to` (its group id) or every
    /// other one; false when `to` is not in the room. Two clients over one app's data are one device of
    /// the group: each of its connections hears what is for it.
    pub(crate) fn remote_say(&self, relay: &dyn Relay, to: Option<&str>, profile: &str, message: GroupMessage,
        defer: impl Fn(usize, usize) -> Option<GroupMessage>,
    ) -> bool {
        if to.is_none() && message.is_reply() {
            return false;
        }
        // While every peer is still joining, none can read a broadcast. Each gets the
        // latest state from RemoteRoom::ready after its introduction finishes.
        if to.is_none() && self.members.is_empty() {
            return true;
        }
        // A directed state at introduction can also reach the whole group.
        let playing = if self.playing_at.get().is_some() && self.shares_playing(to) {
            self.open.as_ref().filter(|o| o.profile == profile).map(|o| o.playing)
        } else {
            None
        };
        if playing.is_some() {
            self.playing_at.set(None);
        }
        let said = Said::Remote { profile: profile.into(), message, playing };
        let Some(device) = to else {
            self.say(relay, To::Everyone, &said);
            return true;
        };
        let there: Vec<Member> = self.members.iter().filter(|(_, c)| c.device == device).map(|(m, _)| *m).collect();
        for member in &there {
            let to = To::Member(*member);
            let Some(plain) = self.encoded(to, &said) else { continue };
            // Only here do we know the compressed length and the number of sealed parts.
            // Account for the nonce, tag, frame header and, if split, each part's header.
            let (frames, overhead) = if plain.len() <= PART_BYTES + PART_HEAD {
                (1, 24 + 16 + 3)
            } else {
                (plain.len().div_ceil(PART_BYTES), 24 + 16 + 3 + PART_HEAD)
            };
            if let Some(message) = defer(frames, plain.len() + frames * overhead) {
                self.say(relay, to, &Said::Remote { profile: profile.into(), message, playing });
            } else {
                self.send_encoded(relay, to, &plain);
            }
        }
        !there.is_empty()
    }

    /// The device that unpaired this one, while the notice that says so stands.
    pub fn unpaired_by(&self) -> Option<&str> {
        self.group().unpaired_by.as_deref()
    }

    /// The user closed the notice that another device unpaired this one.
    pub(crate) fn unpaired_seen(&mut self) {
        if self.kept.group.unpaired_by.take().is_some() {
            self.save();
        }
    }

    /// The device is in no group anymore: its devices went on without it.
    pub(crate) fn unpaired(&self) -> bool {
        self.kept.unpaired
    }

    /// Whether that was no device's wish ([`Session::unpaired`]).
    pub(crate) fn left_out(&self) -> bool {
        self.left_out
    }

    /// The home room this device is done with, if any (home.rs).
    pub(crate) fn home(&self) -> Option<&AtHome> {
        self.kept.home.as_ref()
    }

    /// This device is done with home room `room`: its group is named there, or it stays in its group anyway.
    pub(crate) fn settled(&mut self, room: &RoomName, now_ms: i64) {
        self.kept.home = Some(AtHome::new(room, &self.room(), now_ms));
        self.save();
    }

    /// The group meets on `server` from now on. The client connects the session there.
    pub(crate) fn moved(&mut self, server: String) {
        self.kept.group.server = server;
        // An off marker on the server it leaves says nothing there.
        self.kept.group.keep.replaces = None;
        self.elsewhere_now();
        self.save();
    }

    /// This device, alone in its group, goes on in a new one of its own on `server`, and the copy kept
    /// where it was goes. The client connects the session there.
    pub(crate) fn moved_alone(&mut self, relay: &dyn Relay, server: String, now_ms: i64) {
        if self.keeps_copy() {
            let access = crate::auth::key(&self.store, self.server()).map(|key| key.access());
            let mut cleanup = Parting::new(self.group(), access, now_ms);
            cleanup.remove_copy = Some(self.off_marker());
            crate::parting::remember(&self.store, cleanup);
        }
        self.leave_rooms(relay);
        self.start_over();
        self.kept.group.server = server;
        self.save();
    }

    pub(crate) fn removing(&self) -> bool {
        self.removing.is_some()
    }

    /// Whether the group has no other device.
    pub(crate) fn alone(&self) -> bool {
        self.group().seen.is_empty()
    }

    /// Nothing heard from the group's room before counts in the one the device joins next.
    fn elsewhere_now(&mut self) {
        self.kept.observed_off = None;
        self.kept.prior_off.clear();
        self.removing = None;
        self.peers.clear();
        self.parts.clear();
        self.members.clear();
        self.playing_at.set(None);
        self.on_server = OnServer::Unknown;
        self.too_large = false;
        (self.notes, self.note_seen, self.note_passed) = (None, false, None);
    }

    /// Leaves the group for none, telling its devices: only the profiles stay here.
    pub(crate) fn leave_for_good(self, relay: &dyn Relay, now_ms: i64) {
        let store = self.store.clone();
        let mut kept = self.leave(relay, now_ms);
        kept.unpaired = true;
        kept.home = None;
        kept.group.alone();
        kept.save(&store);
    }

    pub fn reset_notice(&self) -> ResetNotice {
        ResetNotice { others: self.group().seen.len() as u32 }
    }

    fn card(&self, here: &Here) -> Card {
        Card {
            plays_on_broadcast: true,
            contacts: self.contacts(),
            public: Some(self.group().seed.device_lock().key().text()),
            device: self.group().device.clone(),
            name: self.my_name(),
            own: self.group().chosen(&self.group().device).map(|_| self.group().name.clone()),
            names: self.group().names.clone(),
            kind: here.kind,
            plays: here.plays,
            version: VERSION,
            open: self.open.clone(),
            jam: self.jam.clone(),
            held: Some(self.held()),
        }
    }

    /// Hash the shared order along with the profiles, removal markers and copy choice. The
    /// order in which the records arrived on each device is immaterial.
    fn held(&self) -> String {
        let mut state = self.kept.book.snapshot();
        state.profiles.sort_by(|a, b| a.id.cmp(&b.id));
        state.removed.sort_by(|a, b| a.id.cmp(&b.id));
        let held = nori_pack::to_vec_named(&(state, &self.group().keep)).expect("what is held serializes");
        b64(&sha256(&held)[..12])
    }

    /// A peer has finished its introduction and can already read remote commands.
    pub(crate) fn has_members(&self) -> bool {
        !self.members.is_empty()
    }

    fn shares_playing(&self, to: Option<&str>) -> bool {
        !self.members.is_empty() && self.peers.len() == self.members.len()
            && self.members.values().all(|m| m.plays_on_broadcast && to.is_none_or(|id| m.device == id))
    }

    pub(crate) fn playing_at(&self) -> Option<i64> {
        self.playing_at.get()
    }

    /// `open` is the profile open here for remote control now: the others in the room hear of a change,
    /// those who come later from the hello.
    pub(crate) fn opened(&mut self, relay: &dyn Relay, open: Option<Open>, in_room: bool, attached: bool, now: i64) {
        if !in_room {
            self.playing_at.set(None);
        }
        let due = self.playing_at.get().is_some_and(|at| now >= at);
        if self.open == open && !due {
            return;
        }
        let only_playing = self.open.as_ref().zip(open.as_ref()).is_some_and(|(a, b)| a.profile == b.profile && a.remote == b.remote);
        self.open = open;
        // The player normally queues its state in the same turn. A direct LAN send doesn't
        // reach the whole group, so fall back to a separate announcement within 50 ms.
        if in_room && !attached && !due && only_playing && self.shares_playing(None) {
            self.playing_at.set(Some(self.playing_at.get().unwrap_or(now + 50_000)));
        } else {
            self.playing_at.set(None);
            if in_room {
                self.say(relay, To::Everyone, &Said::Opened { open: self.open.clone(), jam: self.jam.clone() });
            }
        }
    }

    /// `jam` is the invite of the jam hosted here now: the others in the room hear of a change, whatever
    /// profile they have open, those who come later from the hello.
    pub(crate) fn hosts(&mut self, relay: &dyn Relay, jam: Option<String>, in_room: bool) {
        if self.jam != jam {
            self.jam = jam;
            if in_room {
                self.say(relay, To::Everyone, &Said::Opened { open: self.open.clone(), jam: self.jam.clone() });
            }
        }
    }

    /// The jams the group's other devices in the room host: the device's id in the group, its name and the
    /// invite.
    pub(crate) fn jams(&self) -> Vec<(String, String, String)> {
        let mut jams: Vec<_> = self.members.values().filter_map(|c| Some((c.device.clone(), self.group().called(&c.device, &c.name), c.jam.clone().filter(|link| nori_remote::is_invite(link))?))).collect();
        jams.sort();
        jams.dedup();
        jams
    }

    /// The devices in the room with another profile than `profile` (a sync identity) open for remote
    /// control, that play a profile of `kind`.
    pub(crate) fn elsewhere(&self, profile: &str, kind: &nori_settings::settings::ServerKind) -> Vec<Elsewhere> {
        let open = |c: &Card| c.open.as_ref().filter(|o| o.profile != profile && (c.plays.plays(kind) || o.playing && self.kept.book.local_of(&o.profile).is_some())).map(|o| Elsewhere { playing: o.playing, device: c.device.clone(), remote: o.remote.clone() });
        self.members.values().filter_map(open).collect()
    }

    /// The devices in the room by group id, each with the profile it has open, by this device's id for it.
    pub(crate) fn readers(&self) -> Vec<(String, String)> {
        self.members.values().filter_map(|c| Some((c.device.clone(), self.kept.book.local_of(&c.open.as_ref()?.profile)?.to_string()))).collect()
    }

    pub(crate) fn own_libraries(&self) -> Vec<String> {
        self.kept.book.own_libraries()
    }

    pub(crate) fn local_of(&self, profile: &str) -> Option<&str> {
        self.kept.book.local_of(profile)
    }

    pub(crate) fn playing_profile(&self, device: &str) -> Option<String> {
        let open = self.members.values().filter(|c| c.device == device).filter_map(|c| c.open.as_ref()).find(|o| o.playing)?;
        self.kept.book.local_of(&open.profile).map(str::to_string)
    }

    /// Asks device `device` (its group id) to open synced profile `profile`; false when it is not in the
    /// room.
    pub(crate) fn switch(&self, relay: &dyn Relay, device: &str, profile: &str) -> bool {
        let there: Vec<Member> = self.members.iter().filter(|(_, c)| c.device == device).map(|(m, _)| *m).collect();
        for member in &there {
            self.say(relay, To::Member(*member), &Said::Switch { profile: profile.into() });
        }
        !there.is_empty()
    }

    fn challenge(&mut self, relay: &dyn Relay, member: Member) {
        if self.peers.contains_key(&member) {
            return;
        }
        let nonce = random();
        self.peers.insert(member, Peer::Waiting { nonce, sender: None });
        self.say(relay, To::Member(member), &Said::Challenge { nonce });
    }

    /// Sends `said`; larger than the server passes, in parts.
    fn say(&self, relay: &dyn Relay, to: To, said: &Said) {
        if let Some(plain) = self.encoded(to, said) { self.send_encoded(relay, to, &plain); }
    }

    fn encoded(&self, to: To, said: &Said) -> Option<Vec<u8>> {
        // A broadcast has no history. A later arrival gets the current state at introduction.
        if to == To::Everyone && self.peers.is_empty() {
            return None;
        }
        let live = if to == To::Member(DIRECT) {
            None
        } else {
            let target = match to {
                To::Everyone => None,
                To::Member(_) if matches!(said, Said::Challenge { .. }) => None,
                To::Member(member) => Some(self.peers.get(&member).and_then(Peer::sender)?),
            };
            let sequence = self.sequence.get() + 1;
            self.sequence.set(sequence);
            Some(Live { sender: self.connection, target, sequence })
        };
        match live {
            Some(live) if !said.introduces() => compact::encode(said, &live),
            live => Some(self.plain(said, live)),
        }
    }

    fn send_encoded(&self, relay: &dyn Relay, to: To, plain: &[u8]) {
        let (key, room) = (&self.group().key, self.room());
        if plain.len() <= PART_BYTES + PART_HEAD {
            return relay.send(&room, to, key.seal(Sealed::Message, plain));
        }
        let (id, count) = (random::<8>(), plain.len().div_ceil(PART_BYTES) as u16);
        for (index, piece) in plain.chunks(PART_BYTES).enumerate() {
            let part = [&id[..], &(index as u16).to_be_bytes(), &count.to_be_bytes(), piece].concat();
            relay.send(&room, to, key.seal(Sealed::Part, &part));
        }
    }

    fn plain(&self, said: &Said, live: Option<Live>) -> Vec<u8> {
        nori_pack::to_vec_named(&Envelope { v: VERSION, read_by: READ_BY, live, said }).expect("an envelope serializes")
    }

    /// What this device says first to a device of the group it reaches directly, on one network: who
    /// it is. The other answers with who it is and everything it holds.
    pub(crate) fn direct_hello(&self, here: &Here) -> Vec<u8> {
        self.group().key.seal(Sealed::Message, &self.plain(&Said::Hello { card: self.card(here), answer: false, new: false }, None))
    }

    /// What a device of the group reached directly said, handled as from a member of the room, with
    /// what this device says back to it; what the client is to do. What the server is to hear goes to
    /// `server`.
    pub(crate) fn direct(&mut self, server: &dyn Relay, payloads: Vec<Vec<u8>>, settings: &Settings, here: &Here, now_ms: i64) -> (Outcome, Option<String>, Vec<Vec<u8>>) {
        let direct = Direct::new(Some(server));
        let mut out = Outcome::default();
        for payload in payloads {
            let o = self.message(&direct, DIRECT, &payload, Profiles::Stored(settings), here, now_ms);
            out.applied.extend(o.applied);
            out.events.extend(o.events);
        }
        let device = self.members.remove(&DIRECT).map(|card| card.device);
        if out.profiles_changed() {
            self.lan_targets = Some(LanTargets::Everyone);
        }
        (out, device, direct.answer())
    }

    /// When the kept copy is due again after the server refused it, Unix ms.
    pub(crate) fn copy_again_ms(&self) -> Option<i64> {
        self.copy_again.0
    }

    /// Reads the kept copy again once that time came. Its answer saves what the copy lacks, which another
    /// device may need while this one is off.
    pub(crate) fn copy_again(&mut self, relay: &dyn Relay, now_ms: i64) {
        if self.copy_again.0.is_some_and(|at| now_ms >= at) {
            self.read_copy(relay);
        }
    }

    /// The server refused to read, save or delete the kept copy, for `reason`: what it holds is no longer
    /// known. True when it was refused before on this connection.
    fn copy_refused(&mut self, reason: Refusal, now_ms: i64) -> bool {
        if self.on_server != OnServer::Unreadable {
            self.on_server = OnServer::Unknown;
        }
        let before = self.copy_again.1;
        if matches!(reason, Refusal::Limit | Refusal::Unavailable | Refusal::DailyWall) {
            let wait = (COPY_AGAIN_MS << before.min(6)).min(COPY_AGAIN_MAX_MS);
            self.copy_again = (Some(now_ms + wait), before + 1);
        }
        before > 0
    }

    fn read_copy(&mut self, relay: &dyn Relay) {
        self.copy_again.0 = None;
        self.on_server = OnServer::Reading;
        relay.get_copy(&self.room());
    }

    /// Saves the kept copy in place of the one this device last knew; unread, it is read first, and the
    /// answer's merge saves. Too large, it is not saved, and the event says so once.
    fn put_copy(&mut self, relay: &dyn Relay) -> Option<SyncEvent> {
        let replaces = match self.on_server {
            OnServer::Unreadable | OnServer::Reading => return None,
            OnServer::Unknown | OnServer::Writers(_) => {
                self.read_copy(relay);
                return None;
            }
            OnServer::Known(replaces) => replaces,
        };
        let mut blob = self.sealed_copy(self.kept.book.snapshot());
        // The profiles matter more than their pictures, which the devices still give each other.
        if blob.len() > COPY_BYTES {
            blob = self.sealed_copy(self.kept.book.state().with_pictures(0));
        }
        self.save_copy(relay, replaces, blob)
    }

    /// The group's kept copy with `changes`, borrowed or not, as its profiles.
    fn sealed_copy(&self, changes: impl Serialize) -> Vec<u8> {
        let group = self.group();
        let kinds = group.seen.iter().map(|s| (s.device.clone(), s.kind)).collect();
        let copy = Copy { contacts: self.contacts(), kinds, names: group.names.clone(), v: COPY_VERSION, read_by: COPY_VERSION, changes, keep: group.keep.clone(), noted: !self.kept.note_due };
        group.key.seal(Sealed::Copy, &nori_pack::to_vec_named(&copy).expect("a copy serializes"))
    }

    fn save_copy(&mut self, relay: &dyn Relay, replaces: Replaces, blob: Vec<u8>) -> Option<SyncEvent> {
        let was = std::mem::replace(&mut self.too_large, blob.len() > COPY_BYTES);
        if self.too_large {
            return (!was).then_some(SyncEvent::CopyTooLarge);
        }
        self.on_server = OnServer::Known(Replaces::Copy(sha256(&blob)));
        relay.swap_copy(&self.room(), self.key().copy_secret(), replaces, blob);
        None
    }

    /// After this device's own changes: tells the others and the kept copy.
    fn spread(&mut self, relay: &dyn Relay, changes: Changes) -> Vec<SyncEvent> {
        if changes.is_empty() {
            return Vec::new();
        }
        // The sender also uses the LAN. A peer can still look connected after
        // losing its route to the relay, while its local door works immediately.
        self.lan_targets = Some(LanTargets::Everyone);
        if self.keeps_copy() || !self.peers.is_empty() {
            relay.probe(&self.room());
        }
        if !self.peers.is_empty() {
            let saving = self.keeps_copy() && self.on_server != OnServer::Unreadable;
            self.say(relay, To::Everyone, &Said::Profiles { changes, keep: self.group().keep.clone(), whole: false, saving });
        }
        let events = self.keeps_copy().then(|| self.put_copy(relay)).flatten().into_iter().collect();
        self.save();
        events
    }

    pub(crate) fn take_lan_targets(&mut self) -> Option<LanTargets> {
        self.lan_targets.take()
    }

    /// The profiles in `servers` changed here (added, edited, removed): the group hears of it.
    pub fn changed(&mut self, relay: &dyn Relay, servers: &[SavedServer], here: &Here, now_ms: i64) -> Vec<SyncEvent> {
        let by = self.group().device.clone();
        let changes = self.kept.book.notice(servers, here, &by, now_ms);
        self.spread(relay, changes)
    }

    /// The name of device `device` of the group: this one's own, or as it last said.
    fn device_name(&self, device: &str) -> String {
        if device == self.group().device {
            return self.my_name();
        }
        self.group().seen.iter().find(|s| s.device == device).map(|s| self.group().called(device, &s.name)).unwrap_or_default()
    }

    fn notice_event(&self, notice: Notice) -> SyncEvent {
        match notice {
            Notice::Changed { id, name, kept, other } => SyncEvent::Conflict { id, profile: name, kept: self.device_name(&kept), other: self.device_name(&other) },
            Notice::Removed { id, name, removed, changed } => SyncEvent::RemovedWhileChanged { id, profile: name, removed: self.device_name(&removed), changed: self.device_name(&changed) },
            Notice::CertificateDropped { name } => SyncEvent::CertificateDropped { profile: name },
        }
    }

    /// Takes `theirs` into `servers` and the group's choice; what changed for the client.
    fn take(&mut self, theirs: Changes, keep: KeepCopy, servers: Profiles<'_>, here: &Here, now_ms: i64, relay: &dyn Relay) -> Outcome {
        let mut out = Outcome::default();
        let pictured = self.kept.book.keep_pictures(&theirs.profiles);
        let Some((local, notices)) = servers.edit(&mut out, |current| {
            let mut local = self.kept.book.notice(current, here, &self.kept.group.device, now_ms);
            let mut list = current.to_vec();
            let (changed, notices) = self.kept.book.take(theirs, &mut list, here, now_ms);
            let merged = self.kept.book.merge_accounts(&mut list, &self.kept.group.device, now_ms);
            let changed = changed || pictured || !merged.is_empty();
            local.removed.extend(merged.removed);
            ((local, notices), changed.then(|| Edited { servers: list, replaced: self.kept.book.took_place() }))
        }) else { return out };
        self.kept.book.seen(&keep.stamp);
        if keep.stamp > self.group().keep.stamp {
            // A peer may have enabled the copy without seeing our relay's later opt-out.
            // Read back its save before reporting the copy as enabled.
            if keep.on && !self.keeps_copy() {
                self.read_copy(relay);
            }
            self.kept.prior_off.clear();
            self.kept.group.keep = keep;
        }
        // Respect the merged choice before sending any edits made here.
        if local.is_empty() {
            self.save();
        } else {
            out.events = self.spread(relay, local);
        }
        out.events.extend(notices.into_iter().map(|c| self.notice_event(c)));
        out
    }

    /// Hands the session what the server said; what the client is to do follows.
    pub fn heard(&mut self, relay: &dyn Relay, heard: Heard, servers: &[SavedServer], here: &Here, now_ms: i64) -> Outcome {
        self.receive(relay, heard, Profiles::Listed(servers), here, now_ms)
    }

    pub(crate) fn receive(&mut self, relay: &dyn Relay, heard: Heard, servers: Profiles<'_>, here: &Here, now_ms: i64) -> Outcome {
        if self.notes.as_ref() == Some(heard.room()) {
            return self.note_heard(relay, heard, now_ms);
        }
        let room = self.room();
        match heard {
            Heard::Joined { room: r, members, .. } if r == room => {
                self.removing = None;
                self.connection = random();
                self.playing_at.set(None);
                self.peers.clear();
                self.members.clear();
                self.parts.clear();
                self.copy_again = (None, 0);
                (self.note_seen, self.note_passed) = (false, None);
                // A phone that rested dropped that connection before it answered.
                if let Some(notes) = self.notes.take() {
                    relay.leave(&notes);
                }
                for member in members {
                    self.challenge(relay, member);
                }
                // Read with the copy off too: a copy still there was turned off where the server never heard.
                self.read_copy(relay);
                Outcome::default()
            }
            Heard::Arrived { room: r, member } if r == room => {
                self.challenge(relay, member);
                Outcome::default()
            }
            Heard::Left { room: r, member } if r == room => {
                // One that never said who it is may have come to write that it left the group.
                let unknown = matches!(self.peers.remove(&member), Some(Peer::Waiting { .. }));
                self.parts.remove(&member);
                if matches!(&self.on_server, OnServer::Writers(writers) if writers.contains(&member)) {
                    // The live change can arrive just before the writer loses
                    // its connection. copy() fills in anything it didn't save.
                    if self.keeps_copy() {
                        self.read_copy(relay);
                    } else {
                        self.on_server = OnServer::Unknown;
                    }
                } else if unknown {
                    self.note_passed = None;
                    if self.keeps_copy() {
                        self.read_copy(relay);
                    } else {
                        self.read_note(relay);
                    }
                }

                let Some(card) = self.members.remove(&member) else { return Outcome::default() };
                self.kept.group.saw(&card.device, &card.name, card.kind, now_ms);
                self.save();
                Outcome { remote: vec![RemoteHeard::Left { device: card.device, for_good: false }], ..Outcome::default() }
            }
            Heard::Message { room: r, from, alone, payload } if r == room => {
                let out = self.message(relay, from, &payload, servers, here, now_ms);
                if out.profiles_changed() {
                    if alone {
                        self.lan_targets = Some(LanTargets::Everyone);
                    } else {
                        // Do not hide a local edit coalesced with this broadcast.
                        self.lan_targets.get_or_insert(LanTargets::OutsideRoom);
                    }
                }
                out
            }
            Heard::Retired { room: r, blob } if r == room => self.retired(relay, &blob, servers, here, now_ms),
            Heard::Copy { room: r, blob } if r == room => self.copy(relay, blob, servers, here, now_ms),
            Heard::OffMarker { room: r, marker } if r == room => {
                self.look_for_missing(relay);
                // Replies to earlier opt-outs may arrive after more toggles. They cannot
                // replace a newer local opt-out or retire approvals made after them.
                let prior = self.kept.prior_off.iter().position(|&approved| approved == marker);
                if prior.is_some() && !self.group().keep.on {
                    return Outcome::default();
                }
                if self.group().keep.on && (self.group().keep.replaces == Some(marker) || prior.is_some()) {
                    self.kept.prior_off.drain(..prior.unwrap_or(self.kept.prior_off.len()));
                    self.kept.observed_off = None;
                    // The copy saved now may still list a device that left.
                    self.kept.note_due = true;
                    self.save();
                    self.on_server = OnServer::Known(Replaces::Off(marker));
                    return Outcome { events: self.put_copy(relay).into_iter().collect(), ..Outcome::default() };
                }
                self.on_server = OnServer::Unknown;
                if self.kept.observed_off != Some(marker) || !self.kept.prior_off.is_empty() {
                    self.kept.prior_off.clear();
                    self.kept.observed_off = Some(marker);
                    self.save();
                }
                Outcome::default()
            }
            Heard::CopyOff { room: r } if r == room && self.removing.is_some() => {
                // An unseen opt-out beat our handoff. Retry once with backup disabled.
                if let Some(blob) = self.removing.as_ref().and_then(|device| rotation::Rotation::seal(self.group(), device, false)) {
                    relay.swap_copy(&room, self.key().copy_secret(), Replaces::Retire { keep: false }, blob);
                } else {
                    self.removing = None;
                }
                Outcome::default()
            }
            Heard::CopyChanged { room: r } | Heard::CopyOff { room: r } if r == room => {
                // Another device saved first: read its copy, and the merge saves over it.
                self.read_copy(relay);
                Outcome::default()
            }
            Heard::Refused { room: r, asked, reason } if r == room => {
                self.removing = None;
                // Trying a refused copy again is quiet: it was told the first time.
                let told = matches!(asked, Asked::GetCopy | Asked::PutCopy | Asked::CopyOff) && self.copy_refused(reason, now_ms);
                Outcome { events: (!told).then_some(SyncEvent::Refused { reason }).into_iter().collect(), ..Outcome::default() }
            }
            _ => Outcome::default(),
        }
    }

    /// Only a response to this connection's challenge can bind a sender to a room member.
    fn authenticate(&mut self, relay: &dyn Relay, from: Member, live: Live, said: &Said, here: &Here) -> bool {
        if live.sender == self.connection || live.target.is_some_and(|t| t != self.connection) {
            return false;
        }
        match said {
            Said::Challenge { nonce } => {
                if self.peers.values().any(|p| p.sender() == Some(live.sender)) {
                    return false;
                }
                if let Some(Peer::Waiting { sender: slot @ None, .. }) = self.peers.get_mut(&from) {
                    *slot = Some(live.sender);
                    self.say(relay, To::Member(from), &Said::Proof { echo: *nonce, card: self.card(here), new: self.new });
                }
                return false;
            }
            Said::Proof { echo, .. } => {
                let Some(Peer::Waiting { nonce, sender: Some(sender) }) = self.peers.get(&from) else { return false };
                if echo != nonce || *sender != live.sender || live.target != Some(self.connection) {
                    return false;
                }
                self.peers.insert(from, Peer::Ready { sender: live.sender, last: live.sequence });
            }
            Said::Hello { .. } => return false,
            _ => {
                let Some(Peer::Ready { sender, last }) = self.peers.get_mut(&from) else { return false };
                if *sender != live.sender || live.sequence <= *last {
                    return false;
                }
                *last = live.sequence;
            }
        }
        true
    }

    fn message(&mut self, relay: &dyn Relay, from: Member, payload: &[u8], servers: Profiles<'_>, here: &Here, now_ms: i64) -> Outcome {
        if from != DIRECT && !self.peers.contains_key(&from) {
            return Outcome::default();
        }
        let key = &self.group().key;
        let plain = match key.open(Sealed::Message, payload) {
            Some(plain) => Some(plain),
            // A challenge or proof fits in a single frame. A relay must not be able to
            // replay a large first part under thousands of invented member numbers.
            None if from != DIRECT && !matches!(self.peers.get(&from), Some(Peer::Ready { .. })) => return Outcome::default(),
            None => key.open(Sealed::Part, payload).and_then(|part| Parts::take(&mut self.parts, from, &part)),
        };
        let Some(plain) = plain else { return Outcome::default() };
        let (live, said) = if plain.first() == Some(&compact::TAG) {
            let Some((live, said)) = self.unpack(from, &plain) else { return Outcome::default() };
            (Some(live), said)
        } else {
            let Envelope { v, live, said, .. } = match crate::packed::decode::<Envelope<Said>>(&plain) {
                Some(envelope) if envelope.read_by <= VERSION => envelope,
                // A newer device may speak a message type we cannot decode yet.
                None if !crate::packed::decode::<Envelope<serde::de::IgnoredAny>>(&plain).is_some_and(|e| e.read_by > VERSION) => return Outcome::default(),
                _ => return Outcome { events: vec![SyncEvent::UpdateThis], ..Outcome::default() },
            };
            if v < READ_BY {
                // Version 4 can read a binary update notice before decoding the payload.
                // Never process a profile or establish a session on the old protocol.
                if said.introduces() {
                    let notice = Envelope { v: VERSION, read_by: READ_BY, live: None, said: () };
                    let bytes = nori_pack::to_vec_named(&notice).expect("an update notice serializes");
                    self.send_encoded(relay, To::Member(from), &bytes);
                }
                let mut out = Outcome::default();
                if let Said::Hello { card, .. } | Said::Proof { card, .. } = said {
                    out.events.push(SyncEvent::UpdateOther { name: card.name });
                }
                return out;
            }
            if from != DIRECT && !said.introduces() {
                return Outcome::default();
            }
            (live, said)
        };
        let mut out = Outcome::default();
        if from == DIRECT {
            // A LAN exchange has no room membership and only carries profile sync.
            if live.is_some() || !matches!(said, Said::Hello { .. } | Said::Profiles { .. }) {
                return out;
            }
        } else {
            let Some(live) = live else {
                if let Said::Hello { card, .. } = said {
                    out.events.push(SyncEvent::UpdateOther { name: card.name });
                }
                return out;
            };
            if !self.authenticate(relay, from, live, &said, here) {
                return out;
            }
        }
        if matches!(said, Said::Hello { answer: false, .. }) {
            self.say(relay, To::Member(from), &Said::Hello { card: self.card(here), answer: true, new: self.new });
        }
        if let Said::Remote { profile, playing: Some(now), .. } = &said {
            if let Some(open) = self.members.get_mut(&from).and_then(|c| c.open.as_mut()).filter(|o| o.profile == *profile) {
                if open.playing != *now {
                    open.playing = *now;
                    out.remote.push(RemoteHeard::Opened);
                }
            }
        }
        match said {
            Said::Challenge { .. } => unreachable!("handled above"),
            Said::Proof { mut card, new, .. } | Said::Hello { mut card, new, .. } => {
                if card.device == self.group().device || card.public.as_ref().is_some_and(|key| !self.kept.group.pin(&card.device, key)) {
                    return out;
                }
                // From here on it is under its own name, as in the list of devices.
                if let Some(own) = card.own.take() {
                    card.name = own;
                }
                if from != DIRECT && self.note_passed.as_ref().is_some_and(|known| !known.contains(&card.device)) {
                    self.note_passed = None;
                    self.read_note(relay);
                }
                let news = new && !self.group().seen.iter().any(|s| s.device == card.device);
                self.kept.group.saw(&card.device, &card.name, card.kind, now_ms);
                // First, for the events to name it as the lists do.
                let names = std::mem::take(&mut card.names);
                if self.take_names(names.clone()) {
                    if from == DIRECT {
                        // Only this device reached that one. It saves them too: the others need not.
                        let saving = self.keeps_copy() && self.on_server != OnServer::Unreadable;
                        self.say(relay, To::Everyone, &Said::Names { names, saving });
                    }
                    if self.keeps_copy() {
                        out.events.extend(self.put_copy(relay));
                    }
                }
                if news {
                    self.copy_after_new_contact();
                    out.events.push(SyncEvent::NewDevice { name: self.device_name(&card.device) });
                }
                self.learn(std::mem::take(&mut card.contacts), now_ms, &mut out);
                if card.version < READ_BY {
                    out.events.push(SyncEvent::UpdateOther { name: self.device_name(&card.device) });
                }
                if from != DIRECT {
                    out.remote.push(RemoteHeard::Ready { device: card.device.clone() });
                }
                if card.open.is_some() {
                    out.remote.push(RemoteHeard::Opened);
                }
                // A device that holds what this one holds hears nothing of it: their next change still goes.
                let same = card.held.as_ref().is_some_and(|held| *held == self.held());
                self.members.insert(from, card);
                if !same {
                    self.say(relay, To::Member(from), &Said::Profiles { changes: self.kept.book.state().with_pictures(0), keep: self.group().keep.clone(), whole: true, saving: false });
                }
                self.save();
            }
            Said::Profiles { changes, keep, whole, saving } => {
                let writer = saving && !whole && keep.on && from != DIRECT;
                let (said, their_keep) = (changes.clone(), keep.stamp.clone());
                out = self.take(changes, keep, servers, here, now_ms, relay);
                // What this device holds newer than the sender, or what a whole state lacked, goes back. A
                // device reached directly says who it is only in the first of its exchanges.
                let back = self.kept.book.answer(&said, whole);
                let back = if from == DIRECT { back.with_pictures(DIRECT_PICTURES) } else { back };
                if (from == DIRECT || self.members.contains_key(&from)) && (!back.is_empty() || self.group().keep.stamp > their_keep) {
                    self.say(relay, To::Member(from), &Said::Profiles { changes: back, keep: self.group().keep.clone(), whole: false, saving: false });
                }
                if out.profiles_changed() && self.keeps_copy() {
                    if writer && their_keep == self.group().keep.stamp {
                        self.on_server.saving(from);
                    } else {
                        out.events.extend(self.put_copy(relay));
                    }
                }
            }
            Said::Names { names, saving } => {
                if self.take_names(names) {
                    if self.keeps_copy() {
                        if saving {
                            self.on_server.saving(from);
                        } else {
                            out.events.extend(self.put_copy(relay));
                        }
                    }
                    self.save();
                }
            }
            Said::Bye => {
                self.peers.remove(&from);
                if let Some(card) = self.members.remove(&from) {
                    let name = self.group().called(&card.device, &card.name);
                    self.kept.group.depart(&card.device);
                    self.kept.group.seen.retain(|s| s.device != card.device);
                    self.save();
                    out.remote.push(RemoteHeard::Left { device: card.device.clone(), for_good: true });
                    out.events.push(SyncEvent::DeviceLeft { name });
                    if self.keeps_copy() {
                        out.events.extend(self.put_copy(relay));
                    }
                }
            }
            Said::Remote { profile, message, .. } => {
                if let Some(card) = self.members.get(&from) {
                    out.remote.push(RemoteHeard::Said { device: card.device.clone(), profile, message });
                }
            }
            Said::Opened { open, jam } => {
                if let Some(card) = self.members.get_mut(&from) {
                    (card.open, card.jam) = (open, jam);
                    out.remote.push(RemoteHeard::Opened);
                }
            }
            Said::Switch { profile } => out.switch = self.kept.book.local_of(&profile).map(str::to_string),
        }
        out
    }

    /// The kept copy arrived: older than what is here, it changes nothing, and what is here newer goes
    /// back into it.
    fn copy(&mut self, relay: &dyn Relay, blob: Option<Vec<u8>>, servers: Profiles<'_>, here: &Here, now_ms: i64) -> Outcome {
        let Some(blob) = blob else {
            // Whoever saves it next may not know yet who left. A later reader is then to look.
            if self.keeps_copy() && !self.alone() {
                self.kept.note_due = true;
                self.save();
            }
            self.look_for_missing(relay);
            self.on_server = OnServer::Known(self.group().keep.replaces.map_or(Replaces::Nothing, Replaces::Off));
            let events = self.keeps_copy().then(|| self.put_copy(relay)).flatten().into_iter().collect();
            return Outcome { events, ..Outcome::default() };
        };
        self.on_server = OnServer::Unreadable;
        let Some((copy, plain)) = self.key().open(Sealed::Copy, &blob).and_then(|plain| Some((stored::<Copy>(&plain)?, plain))) else {
            return Outcome { events: vec![SyncEvent::Refused { reason: Refusal::Invalid }], ..Outcome::default() };
        };
        if copy.read_by > COPY_VERSION {
            return Outcome { events: vec![SyncEvent::UpdateThis], ..Outcome::default() };
        }
        self.kept.observed_off = None;
        self.kept.prior_off.clear();
        let hash = sha256(&blob);
        self.on_server = OnServer::Known(Replaces::Copy(hash));
        let behind_contacts = self.contacts().keys().any(|id| !copy.contacts.contains_key(id)) || self.group().departed.iter().any(|id| matches!(copy.contacts.get(id), Some(Some(_))));
        let mut learned = Outcome::default();
        // Names first, for the events to name a new device as the lists do.
        let behind_names = self.group().names_ahead(&copy.names);
        if self.take_names(copy.names) {
            self.save();
        }
        self.learn(copy.contacts, now_ms, &mut learned);
        for seen in &mut self.kept.group.seen {
            seen.kind = copy.kinds.get(&seen.device).copied().unwrap_or(seen.kind);
        }
        let unnoted = !copy.noted && !self.alone();
        if self.kept.note_due || unnoted && !self.note_seen {
            self.kept.note_due = true;
            self.save();
            // Its answer saves the copy again.
            if self.notes.is_none() {
                self.read_note(relay);
            }
        }
        let behind = behind_contacts || behind_names || unnoted && !self.kept.note_due || !self.kept.book.answer(&copy.changes, true).is_empty() || copy.keep.stamp < self.group().keep.stamp;
        let mut out = self.take(copy.changes, copy.keep, servers, here, now_ms, relay);
        if out.profiles_changed() {
            self.lan_targets = Some(LanTargets::Everyone);
        }
        out.events.extend(learned.events);
        out.remote.extend(learned.remote);
        if !self.keeps_copy() {
            self.on_server = OnServer::Unknown;
            relay.copy_off(&self.room(), self.group().key.copy_secret(), self.off_marker(), Some(hash));
        } else if behind {
            out.events.extend(self.put_copy(relay));
        } else if legacy(&plain) && self.on_server == OnServer::Known(Replaces::Copy(hash)) {
            // Nothing changed in the merge. Transcode the original once so even fields this version
            // doesn't understand survive. A concurrent save still wins.
            if let Some(plain) = stored::<Value>(&plain).and_then(|v| nori_pack::to_vec_named(&v).ok()) {
                let blob = self.key().seal(Sealed::Copy, &plain);
                out.events.extend(self.save_copy(relay, Replaces::Copy(hash), blob));
            }
        }
        out
    }

    fn off_marker(&self) -> [u8; 32] {
        let stamp = &self.group().keep.stamp;
        sha256(&[&stamp.n.to_be_bytes()[..], stamp.by.as_bytes()].concat())
    }

    /// Turns the kept copy on or off for the whole group; off deletes it from the server and leaves a
    /// marker there that refuses saves from devices that have not heard.
    pub fn keep_copy(&mut self, relay: &dyn Relay, on: bool) -> Vec<SyncEvent> {
        if on == self.keeps_copy() {
            return Vec::new();
        }
        let stamp = self.kept.book.next(&self.group().device.clone());
        relay.probe(&self.room());
        let replaces = on.then(|| self.kept.observed_off.unwrap_or_else(|| self.off_marker()));
        if !on && self.group().keep.stamp.by == self.group().device {
            self.kept.prior_off.extend(self.kept.group.keep.replaces);
        }
        self.kept.observed_off = None;
        self.kept.group.keep = KeepCopy { on, stamp, replaces };
        self.say(relay, To::Everyone, &Said::Profiles { changes: Changes::default(), keep: self.group().keep.clone(), whole: false, saving: false });
        let mut events = Vec::new();
        if let Some(marker) = replaces {
            self.kept.note_due = true;
            (self.on_server, self.too_large) = (OnServer::Known(Replaces::Off(marker)), false);
            events.extend(self.put_copy(relay));
        } else {
            self.on_server = OnServer::Unknown;
            relay.copy_off(&self.room(), self.group().key.copy_secret(), self.off_marker(), None);
            // Once the relay has this marker, retire earlier approvals.
            if !self.kept.prior_off.is_empty() {
                relay.get_copy(&self.room());
            }
        }
        self.save();
        events
    }

    /// Sync this profile off for `local`; with `elsewhere`, it is removed from the other devices too.
    /// The client then sets the profile's `sync_off`.
    pub fn sync_off(&mut self, relay: &dyn Relay, local: &str, elsewhere: bool, now_ms: i64) -> Vec<SyncEvent> {
        let by = self.group().device.clone();
        let changes = self.kept.book.sync_off(local, elsewhere, &by, now_ms);
        let events = self.spread(relay, changes);
        self.save();
        events
    }

    /// Merges profile `drop` into `keep` on every device; this device's profiles as they are after.
    pub fn merge(&mut self, relay: &dyn Relay, keep: &str, drop: &str, servers: &[SavedServer], now_ms: i64) -> Outcome {
        self.merge_profiles(relay, keep, drop, Profiles::Listed(servers), now_ms)
    }

    pub(crate) fn merge_profiles(&mut self, relay: &dyn Relay, keep: &str, drop: &str, servers: Profiles<'_>, now_ms: i64) -> Outcome {
        let mut out = Outcome::default();
        let Some(changes) = servers.edit(&mut out, |current| {
            let mut list = current.to_vec();
            let changes = self.kept.book.merge(keep, drop, &mut list, &self.kept.group.device, now_ms);
            (changes, Some(Edited { servers: list, replaced: self.kept.book.took_place() }))
        }) else { return out };
        out.events = self.spread(relay, changes);
        out
    }

    /// Takes the side of profile `id` a conflict or a removal set aside, as this device's change.
    pub fn use_other(&mut self, relay: &dyn Relay, id: &str, servers: &[SavedServer], here: &Here) -> Outcome {
        self.restore_profile(relay, id, Profiles::Listed(servers), here)
    }

    pub(crate) fn restore_profile(&mut self, relay: &dyn Relay, id: &str, servers: Profiles<'_>, here: &Here) -> Outcome {
        let mut out = Outcome::default();
        self.kept.book.keep_pictures(self.kept.book.set_aside_of(id));
        let Some((changes, notices)) = servers.edit(&mut out, |current| {
            let mut list = current.to_vec();
            let result = self.kept.book.use_other(id, &mut list, here, &self.kept.group.device);
            let changed = !result.0.is_empty();
            (result, changed.then(|| list.into()))
        }) else { return out };
        out.events.extend(notices.into_iter().map(|n| self.notice_event(n)));
        out.events.extend(self.spread(relay, changes));
        out
    }

    /// Profiles `a` and `b` are not one: they are offered for merging no more.
    pub fn keep_apart(&mut self, a: &str, b: &str) {
        self.kept.book.keep_apart(a, b);
        self.save();
    }

    /// A sign-in on this device to `account` (the provider's stable identifier), called `name`, for
    /// profile `local`: accepted only for the account the profile syncs with.
    pub fn signed_in(&mut self, relay: &dyn Relay, local: &str, account: Option<String>, name: Option<String>) -> (SignInCheck, Vec<SyncEvent>) {
        let by = self.group().device.clone();
        let (check, changes) = self.kept.book.signed_in(local, account, name, &by);
        if !matches!(check, SignInCheck::OtherAccount { .. }) && changes.is_empty() {
            self.save();
        }
        (check, self.spread(relay, changes))
    }

    /// The profiles whose sign-in here is still to be named ([`Session::identify_account`]), by this device's ids.
    pub(crate) fn unnamed(&self) -> Vec<&str> {
        self.kept.book.unnamed()
    }

    /// Reconcile both a fresh sign-in and a session found after pairing before waiting for a peer.
    pub(crate) fn identify_account(&mut self, relay: &dyn Relay, local: &str, login: Login, name: Option<String>, here: &Here, now_ms: i64) -> (SignInCheck, Outcome) {
        let mut out = Outcome::default();
        let Some((check, changes)) = Profiles::edit_stored(&self.store, &mut out, |current| {
            let by = &self.kept.group.device;
            let book = &mut self.kept.book;
            // A sign-in can finish before the watcher reports the newly added profile.
            let mut said = book.notice(current, here, by, now_ms);
            let (check, named, mut list) = match login {
                Login::Existing(account) => {
                    let mut list = current.to_vec();
                    let named = book.named(local, account, name, &mut list, by);
                    (SignInCheck::Accepted, named, list)
                }
                Login::New(account) => {
                    let (check, named) = book.signed_in(local, account.clone(), name.clone(), by);
                    if matches!(check, SignInCheck::OtherAccount { .. }) {
                        return ((check, said), None);
                    }
                    // Android updates its form asynchronously. Rank this login as signed in now.
                    if let (Some(s), Some(name)) = (current.iter_mut().find(|s| s.id == local), name) {
                        s.user = name;
                    }
                    let mut list = current.to_vec();
                    if let Some(id) = account {
                        book.restore_pending(local, &id, &mut list);
                    }
                    (check, named, list)
                }
            };
            let merged = book.merge_accounts(&mut list, by, now_ms);
            let changed = list != current;
            said.profiles.retain(|p| !named.profiles.iter().any(|n| n.id == p.id));
            said.profiles.extend(named.profiles);
            said.removed.extend(merged.removed);
            ((check, said), changed.then(|| Edited { servers: list, replaced: book.took_place() }))
        }) else { return (SignInCheck::Accepted, out) };
        if changes.is_empty() {
            self.save();
        } else {
            out.events = self.spread(relay, changes);
        }
        (check, out)
    }

    /// Leaves the group. The devices connected now are told, and the others by the parting this stores
    /// (parting.rs).
    pub(crate) fn leave(mut self, relay: &dyn Relay, now_ms: i64) -> Kept {
        self.part(relay, now_ms);
        self.kept
    }

    fn part(&mut self, relay: &dyn Relay, now_ms: i64) {
        self.say(relay, To::Everyone, &Said::Bye);
        self.leave_rooms(relay);
        if !self.alone() {
            let access = crate::auth::key(&self.store, self.server()).map(|key| key.access());
            crate::parting::remember(&self.store, Parting::new(self.group(), access, now_ms));
        }
    }

    fn leave_rooms(&mut self, relay: &dyn Relay) {
        relay.leave(&self.room());
        if let Some(notes) = self.notes.take() {
            relay.leave(&notes);
        }
    }

    /// Without a kept copy: a device missing from the room may have left. With all of them there nothing
    /// is read, as after a short loss of the connection.
    fn look_for_missing(&mut self, relay: &dyn Relay) {
        if !self.kept.note_due && !self.note_seen && self.peers.len() >= self.group().seen.len() {
            self.note_passed = Some(self.group().seen.iter().map(|s| s.device.clone()).collect());
        } else {
            self.read_note(relay);
        }
    }

    /// Reads the note of the devices that left (parting.rs).
    fn read_note(&mut self, relay: &dyn Relay) {
        if self.alone() {
            return;
        }
        let notes = self.key().departures_room();
        relay.join(&notes, RoomKind::Group);
        self.notes = Some(notes);
    }

    fn note_heard(&mut self, relay: &dyn Relay, heard: Heard, now_ms: i64) -> Outcome {
        let mut out = Outcome::default();
        match heard {
            Heard::Joined { room, .. } => relay.get_copy(&room),
            Heard::Copy { room, blob } => {
                relay.leave(&room);
                self.notes = None;
                let Some(note) = crate::parting::Note::open(self.key(), blob.as_deref()) else { return out };
                let known = self.group().departed.len();
                self.learn(note.left.into_iter().map(|id| (id, None)).collect(), now_ms, &mut out);
                self.note_seen = true;
                let due = std::mem::take(&mut self.kept.note_due);
                if due || self.group().departed.len() != known {
                    // The copy may just have gone up with a device in it that left.
                    out.events.extend(self.keeps_copy().then(|| self.put_copy(relay)).flatten());
                    self.save();
                }
            }
            // Still due: read again when the group's room is joined next.
            Heard::Refused { room, .. } | Heard::Closed { room } | Heard::OffMarker { room, .. } | Heard::Retired { room, .. } => {
                relay.leave(&room);
                self.notes = None;
            }
            _ => {}
        }
        out
    }

    /// Reset pairing: this device leaves the group and starts a new one of its own, with a new key. The
    /// other devices keep their data and stop syncing with it.
    pub fn reset(&mut self, relay: &dyn Relay, now_ms: i64) {
        self.part(relay, now_ms);
        self.start_over();
        self.save();
        relay.join(&self.room(), RoomKind::Group);
    }

    /// The group becomes a new one of this device alone, with a new key and nothing on a server yet.
    fn start_over(&mut self) {
        self.kept.group.keep.on = self.keeps_copy();
        self.kept.group.keep.replaces = None;
        self.kept.prior_off.clear();
        self.kept.observed_off = None;
        self.kept.group.key = GroupKey::new();
        self.kept.group.departed.clear();
        self.removing = None;
        self.kept.group.pins.clear();
        self.kept.group.seen.clear();
        self.kept.group.only_my_name();
        self.kept.group.unpaired_by = None;
        self.kept.home = None;
        self.kept.note_due = false;
        self.peers.clear();
        self.parts.clear();
        self.on_server = OnServer::Unknown;
        self.playing_at.set(None);
        self.members.clear();
        (self.notes, self.note_seen, self.note_passed) = (None, false, None);
    }
}

/// The most one sealed message carries in a single frame of the sync server.
#[cfg(any(test, feature = "testing"))]
pub(crate) const FRAME_BYTES: usize = PART_BYTES + PART_HEAD + 24 + 16;

// Only enrolled public keys and display names travel. A missing entry is
// unknown, while None means the device explicitly left the group.
type Contacts = BTreeMap<String, Option<(String, String)>>;

impl Session {
    fn contacts(&self) -> Contacts {
        let group = self.group();
        let mut contacts: Contacts = group.departed.iter().map(|id| (id.clone(), None)).collect();
        for seen in &group.seen {
            if let Some(public) = group.pins.get(&seen.device) {
                contacts.insert(seen.device.clone(), Some((seen.name.clone(), public.clone())));
            }
        }
        contacts.insert(group.device.clone(), Some((group.name.clone(), group.seed.device_lock().key().text())));
        contacts
    }

    fn learn(&mut self, contacts: Contacts, now: i64, out: &mut Outcome) {
        let group = &mut self.kept.group;
        for (id, entry) in contacts {
            if id == group.device || group.departed.contains(&id) {
                continue;
            }
            if let Some((name, key)) = entry {
                if group.pin(&id, &key) && !group.seen.iter().any(|s| s.device == id) {
                    group.saw(&id, &name, DeviceKind::default(), now);
                    out.events.push(SyncEvent::NewDevice { name: group.called(&id, &name) });
                }
            } else {
                // A connection of its own still in the room has only yet to be noticed as lost.
                let peers = &mut self.peers;
                self.members.retain(|member, card| {
                    let stays = card.device != id;
                    if !stays {
                        peers.remove(member);
                        out.remote.push(RemoteHeard::Left { device: id.clone(), for_good: true });
                    }
                    stays
                });
                if let Some(at) = group.seen.iter().position(|d| d.device == id) {
                    let own = group.seen.remove(at).name;
                    out.events.push(SyncEvent::DeviceLeft { name: group.called(&id, &own) });
                }
                group.depart(&id);
            }
        }
    }
}

mod compact;
mod rotation;
pub(crate) use rotation::rotated;

#[cfg(test)]
mod tests;
