//! A device's profile sync: which of its profiles is which synced profile, the versions of each, the
//! removal markers, and the merge with what the group's other devices say.
//!
//! The merge is git's: every change names the versions it was made over. A change made over the version a
//! device holds lays over it; two changes made over one version are a conflict, where the later counter
//! is kept and the other set aside for the user to take instead. A removal wins over a change made
//! without knowing it, which is set aside to restore. A profile is one value: a change replaces it whole.

use std::collections::BTreeMap;

use nori_settings::pictures::Pictures;
use nori_settings::settings::{new_server_id, SavedServer, ServerKind};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::keys::{b64, random};
use crate::picture::Picture;
use crate::profile::{bases, body, guest, moves, sign_in_check, Here, NeededPlugin, Shared, SignInCheck, Stamp};

/// How long a removal marker stays: a device away longer may bring the profile back.
pub(crate) const MARKER_MS: i64 = 90 * 24 * 60 * 60 * 1000;

/// One synced profile and this device's profile it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Record {
    /// As this device last sent or took it.
    shared: Shared,
    /// This device's own id for the profile, which its downloads, history and queue are kept under.
    local: String,
    /// The account verified here. A concurrent rename can arrive before the other device signs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verified: Option<String>,
    /// An imported profile can acquire a session even if the provider cannot name it yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unchecked: bool,
    /// Original local ID awaiting the provider's answer, kept apart even across a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<String>,
    /// Added on this device by sync, not by the user here.
    from_sync: bool,
    /// Sync this profile is off here: the device keeps it, and what the others say about it is ignored.
    off: bool,
}

/// A profile removed everywhere; it stays [`MARKER_MS`], so the profile does not come back from another
/// device. A merge's marker names the profile it became.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Marker {
    pub id: String,
    pub stamp: Stamp,
    /// The version removed and those it was made over.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base: Vec<Stamp>,
    /// When it was made, by its device's clock: only for when it is dropped.
    #[serde(default)]
    pub at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub into: Option<String>,
}

/// Only identities and deletion stamps are needed before the rooms have joined.
#[derive(Serialize, Deserialize)]
pub(crate) struct Destination {
    live: Vec<String>,
    deleted: BTreeMap<String, Stamp>,
}

/// A redirect is a deletion too if its final profile is gone. Keep each redirect's
/// own stamp so the surviving profile supersedes the marker for its original ID.
fn deletions<'a>(markers: impl Iterator<Item = &'a Marker> + Clone) -> BTreeMap<String, Stamp> {
    let mut deleted = BTreeMap::new();
    loop {
        let before = deleted.len();
        for m in markers.clone() {
            if m.into.as_ref().is_none_or(|target| deleted.contains_key(target)) {
                deleted.insert(m.id.clone(), m.stamp.clone());
            }
        }
        if deleted.len() == before { return deleted }
    }
}

/// Every member carries the same removal history into the new group.
#[derive(Serialize, Deserialize)]
pub(crate) struct GroupMerge {
    destination: Destination,
    removed: Vec<Marker>,
}

/// What a merge did that the user is to hear of.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Notice {
    /// Two changes to profile `id`, called `name`, made over one version: device `kept`'s stays,
    /// device `other`'s is set aside.
    Changed { id: String, name: String, kept: String, other: String },
    /// Device `removed` removed profile `id` while device `changed` changed it; the change is set aside.
    Removed { id: String, name: String, removed: String, changed: String },
    /// Another device moved profile `name` to another server: this device's client certificate for it
    /// was dropped, to be picked again.
    CertificateDropped { name: String },
}

/// Moving a profile and editing it on another device are independent changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ProfileOrder {
    stamp: Stamp,
    ids: Vec<String>,
}

/// Profiles and markers, as one device tells another.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Changes<Profile = Shared, Removal = Marker> {
    #[serde(skip_serializing_if = "Option::is_none")]
    order: Option<Box<ProfileOrder>>,
    pub profiles: Vec<Profile>,
    pub removed: Vec<Removal>,
}

impl<Profile, Removal> Default for Changes<Profile, Removal> {
    fn default() -> Self {
        Self { order: None, profiles: Vec::new(), removed: Vec::new() }
    }
}

impl Changes {
    pub(crate) fn is_empty(&self) -> bool {
        self.profiles.is_empty() && self.removed.is_empty() && self.order.is_none()
    }

    /// These with at most `most` bytes of pictures, the rest only said to be held.
    pub(crate) fn with_pictures(self, most: usize) -> Changes {
        let mut left = most;
        let profiles = self.profiles.into_iter().map(|p| match left.checked_sub(p.picture().map_or(0, Picture::bytes)) {
            Some(after) => {
                left = after;
                p
            }
            None => p.picture_held(),
        });
        Changes { profiles: profiles.collect(), ..self }
    }
}

/// Two profiles here that nori cannot tell are one (a home address on one device, a public one on the
/// other): both show, and the user may merge them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MergeOffer {
    /// This device's ids of the two profiles.
    pub a: String,
    pub b: String,
}

impl MergeOffer {
    /// The profile a merge keeps and the one it drops: the one in use, `active`, else the first.
    pub fn kept(&self, active: &str) -> (&str, &str) {
        if self.b == active {
            (&self.b, &self.a)
        } else {
            (&self.a, &self.b)
        }
    }
}

/// This device's profile sync.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Book {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    order: Option<Box<ProfileOrder>>,
    records: Vec<Record>,
    removed: Vec<Marker>,
    /// The highest counter seen.
    clock: u64,
    /// The profiles here a merge dropped since last taken ([`Book::took_place`]), each with the one that
    /// took its place, by this device's ids.
    #[serde(skip)]
    replaced: Vec<(String, String)>,
    /// Pairs of profiles (sync ids) the user chose to keep apart.
    #[serde(default)]
    apart: Vec<[String; 2]>,
    /// The side of each clash that was not kept, one per profile: what Use the other or Restore takes.
    #[serde(default)]
    aside: Vec<Shared>,
    /// Where the pictures picked for profiles are on this device.
    #[serde(skip)]
    pub(crate) pictures: Pictures,
}

/// An address as two devices may write it.
fn address(url: &str) -> String {
    url.trim().trim_end_matches('/').to_ascii_lowercase()
}

/// Fills in a blank second address `alt` beside `first` with the first of `others` that is another one. An
/// address naming the device it was typed on is no use on this one.
fn second(alt: &mut String, first: &str, others: [&str; 2]) {
    if alt.trim().is_empty() {
        if let Some(other) = others.into_iter().find(|o| !address(o).is_empty() && address(o) != address(first) && !nori_remote::is_this_device(o)) {
            *alt = other.to_string();
        }
    }
}

/// Only carry device-local secrets over to a profile that can still use them.
fn on_device(profile: &Shared, local: &SavedServer, notices: &mut Vec<Notice>) -> Option<SavedServer> {
    let mut made = profile.server(Some(local), &local.id)?;
    if local.url != made.url || local.alt_url != made.alt_url || local.user != made.user || local.kind != made.kind {
        made.jam_user.clear();
        made.jam_password.clear();
    }
    if !made.client_cert.is_empty() && (address(&local.url) != address(&made.url) || address(&local.alt_url) != address(&made.alt_url)) {
        (made.client_cert, made.client_cert_password) = (String::new(), String::new());
        notices.push(Notice::CertificateDropped { name: made.name.clone() });
    }
    Some(made)
}

impl Record {
    /// A plugin session may live entirely under its local ID, without a saved password.
    fn other_account(&self, incoming: Option<&str>, servers: &[SavedServer]) -> bool {
        let Some(incoming) = incoming else { return false };
        match &self.verified {
            Some(verified) => verified != incoming,
            None => match self.shared.kind() {
                ServerKind::Plugin { .. } => !self.from_sync || self.unchecked || self.has_credentials(servers),
                ServerKind::Jellyfin => self.has_credentials(servers),
                _ => false,
            },
        }
    }

    fn has_credentials(&self, servers: &[SavedServer]) -> bool {
        // A provider that copies its login already supplied those fields with the profile.
        servers.iter().any(|s| s.id == self.local && [("user", &s.user), ("apiKey", &s.api_key), ("password", &s.password)]
            .iter().any(|(key, value)| !value.is_empty() && self.shared.profile.get(*key).and_then(Value::as_str) != Some(value.as_str())))
    }

    /// A book saved before isolation was enforced may already name an unverified session.
    fn isolate_existing(&mut self, servers: &mut Vec<SavedServer>) {
        if self.off || !self.other_account(self.shared.account.as_deref(), servers) { return }
        let id = new_server_id();
        if let Some(made) = self.shared.server(None, &id) {
            self.isolate_account(servers, id);
            servers.push(made);
        }
    }

    /// Legacy profiles lack an origin. They could be two channels of one account.
    fn same_account(&self, other: &Shared) -> bool {
        let a = &self.shared;
        // Old clients sometimes saved the same edit under both IDs, copying its origin
        // too. A nonempty stamp identifies one edit, even for two channels of one account.
        let same_edit = a.stamp != Stamp::default() && a.stamp == other.stamp;
        a.origin.as_deref().zip(other.origin.as_deref()).is_some_and(|(x, y)| !x.is_empty() && !y.is_empty() && (x != y || same_edit))
            && !a.beside && !other.beside && a.kind() == other.kind()
            && a.account.as_ref().is_some_and(|id| !id.is_empty()) && a.account == other.account
    }

    /// `s`, this device's profile, at the address the others know it by.
    fn at_shared_address(&self, s: &SavedServer) -> SavedServer {
        SavedServer { url: self.shared.address("url").into(), alt_url: self.shared.address("altUrl").into(), own_address: false, ..s.clone() }
    }

    /// Whether giving `s`, this device's profile as edited, another address concerns the other devices:
    /// not when they have that address already.
    fn asks_address(&self, saved: &SavedServer, s: &SavedServer) -> bool {
        let at = |s: &SavedServer| (address(&s.url), address(&s.alt_url));
        at(s) != at(saved) && at(s) != at(&self.at_shared_address(s))
    }

    /// Plugins keep sessions by local ID. If two first sign-ins disagree, leave the original
    /// account and its downloads local and give the synced account an unused ID.
    fn isolate_account(&mut self, servers: &mut [SavedServer], new: String) {
        let old = std::mem::replace(&mut self.local, new);
        if self.verified.is_none() {
            self.pending = Some(old.clone());
        }
        self.unchecked = false;
        self.verified = None;
        self.from_sync = true;
        for server in servers {
            if server.id == old {
                server.sync_off = true;
            }
            if server.sync_off {
                continue;
            }
            for member in server.members.iter_mut().chain(&mut server.playback_only).filter(|id| **id == old) {
                member.clone_from(&self.local);
            }
        }
    }
}

fn merge_source(group: &mut SavedServer, drop: &String, keep: &String) {
    merge_member(&mut group.members, drop, keep);
    merge_member(&mut group.playback_only, drop, keep);
}

/// A group that contained both profiles keeps the merged one at their first position.
fn merge_member<T: Clone + PartialEq>(members: &mut Vec<T>, drop: &T, keep: &T) {
    if !members.contains(drop) { return }
    let mut found = false;
    members.retain_mut(|id| {
        if id != drop && id != keep { return true }
        if found { return false }
        id.clone_from(keep);
        found = true;
        true
    });
}

/// The shared address and user fields cannot distinguish these providers' accounts.
/// Each device must confirm the provider's account ID with its own sign-in.
fn identifies_account(kind: &ServerKind) -> bool {
    matches!(kind, ServerKind::Plugin { .. } | ServerKind::Jellyfin)
}

fn same_server(a: &SavedServer, b: &SavedServer) -> bool {
    a.kind == b.kind && !identifies_account(&a.kind) && !a.url.trim().is_empty()
        && address(&a.url) == address(&b.url) && a.user == b.user
}

/// Whether `a` and `b` may be one profile nori cannot tell apart: the same kind and user at two
/// addresses, one of them reached only at home or named as the other's second address.
fn maybe_same(a: &SavedServer, b: &SavedServer) -> bool {
    let (ua, ub) = (address(&a.url), address(&b.url));
    let home = nori_remote::is_home_only(&a.url) != nori_remote::is_home_only(&b.url);
    let second = address(&a.alt_url) == ub || address(&b.alt_url) == ua;
    a.kind == b.kind && !a.user.is_empty() && a.user == b.user && !ua.is_empty() && !ub.is_empty() && ua != ub && (home || second)
}

/// A new sync identity.
fn new_sync_id() -> String {
    b64(&random::<16>())
}

impl Book {
    /// A stamp past every one seen.
    pub(crate) fn next(&mut self, by: &str) -> Stamp {
        self.clock += 1;
        Stamp { n: self.clock, by: by.to_string() }
    }

    pub(crate) fn seen(&mut self, stamp: &Stamp) {
        self.clock = self.clock.max(stamp.n);
    }

    fn mark(&mut self, marker: Marker) {
        self.removed.retain(|m| m.id != marker.id);
        self.removed.push(marker);
    }

    /// Drops the removal markers older than [`MARKER_MS`].
    fn forget(&mut self, now_ms: i64) {
        self.removed.retain(|m| now_ms - m.at_ms < MARKER_MS);
    }

    /// Keeps `other`, the side of a clash not kept, in place of any set aside before for its profile.
    fn set_aside(&mut self, other: Shared) {
        self.aside.retain(|s| s.id != other.id);
        self.aside.push(other);
    }

    /// A removed device can bring the profiles it still has to a new pairing. A deletion while
    /// unpaired is local, and removals from the former group do not travel to the next one.
    pub(crate) fn rejoining(mut self, servers: &mut [SavedServer]) -> Self {
        let (kept, gone): (Vec<_>, Vec<_>) = self.records.into_iter().partition(|r| servers.iter().any(|s| s.id == r.local));
        self.records = kept;
        // Deleting a profile also removes it from every local group. Keep its old place by
        // sync ID, as for a member that has yet to arrive. A peer can still have that source.
        for group in servers.iter_mut().filter(|s| s.is_group() && !s.sync_off) {
            let Some(before) = self.record(&group.id).and_then(|r| r.shared.profile.get("members")).and_then(Value::as_array) else { continue };
            for (at, id) in before.iter().enumerate() {
                let Some(id) = id.as_str() else { continue };
                if gone.iter().any(|r| r.shared.id == id) && !group.members.iter().any(|m| m == id) {
                    group.members.insert(at.min(group.members.len()), id.into());
                }
            }
        }
        self.removed.clear();
        self.order = None;
        self
    }

    /// A locally hidden or pending identity may still be in use elsewhere in the group.
    /// No name, sign-in or other profile data goes in the handoff.
    pub(crate) fn destination(&self) -> Destination {
        let deleted = deletions(self.removed.iter());
        let live = self.records.iter().map(|r| r.shared.id.clone()).filter(|id| !deleted.contains_key(id)).collect();
        Destination { live, deleted }
    }

    pub(crate) fn group_merge(&self, destination: Destination) -> GroupMerge {
        GroupMerge { destination, removed: self.removed.clone() }
    }

    pub(crate) fn merge_group(&mut self, merge: &GroupMerge, servers: &mut Vec<SavedServer>, now_ms: i64) -> (bool, Vec<Notice>) {
        let mut notices = Vec::new();
        let mut changed = false;
        // A deletion on one side of a split cannot erase a surviving profile on the
        // other. Keep every other deletion, including ones made while offline.
        let deleted = deletions(self.removed.iter().chain(&merge.removed));
        let keep = |m: &Marker| !deleted.contains_key(&m.id) || !merge.destination.live.contains(&m.id);
        self.removed.retain(keep);
        for m in &merge.removed {
            if keep(m) && now_ms - m.at_ms < MARKER_MS {
                changed |= self.fold(m, servers, &mut notices);
            }
        }
        for (id, stamp) in &merge.destination.deleted {
            self.seen(stamp);
            // Reuniting is not an edit. Preserve the ancestry of a rename made by
            // another member, even if the device showing the code never saw it.
            if let Some(record) = self.records.iter_mut().find(|r| r.shared.id == *id) {
                record.shared.acknowledge_removal(stamp);
            }
        }
        (changed, notices)
    }

    /// [`Book::notice`] as sync starts. Settings a repair lost, or that no longer decode, hold none of the
    /// synced profiles. Read as removals, that would take them from every device and the kept copy. The
    /// records go instead, and the others or the copy bring the profiles back.
    pub(crate) fn resume(&mut self, servers: &mut Vec<SavedServer>, here: &Here, by: &str, now_ms: i64) {
        if !self.records.iter().any(|r| !r.off && servers.iter().any(|s| s.id == r.local)) {
            // The last shared profile may just have been disabled here. Keep the
            // identity of every local copy still present, even across a restart.
            self.records.retain(|r| r.off && servers.iter().any(|s| s.id == r.local));
        }
        self.notice(servers, here, by, now_ms);
        for r in &mut self.records {
            r.isolate_existing(servers);
        }
        // Earlier clients could save both verified accounts and never receive a reply.
        self.merge_accounts(servers, by, now_ms);
    }

    /// Takes this device's changes to `servers` into the book, each with a new stamp: a profile added,
    /// edited, removed or switched back on. A profile switched off here without the question is kept
    /// on the other devices.
    pub(crate) fn notice(&mut self, servers: &[SavedServer], here: &Here, by: &str, now_ms: i64) -> Changes {
        self.forget(now_ms);
        let mut out = Changes::default();
        // A group after the profiles it plays from, so it names them by their sync identities.
        let (groups, profiles): (Vec<&SavedServer>, Vec<&SavedServer>) = servers.iter().filter(|s| !guest(s)).partition(|s| s.kind == ServerKind::Group);
        for s in profiles.into_iter().chain(groups) {
            match self.records.iter().position(|r| r.local == s.id) {
                Some(i) if s.sync_off => self.records[i].off = true,
                None if s.sync_off => {}
                Some(i) => {
                    self.records[i].shared.omit_unsent();
                    self.records[i].shared.name_plugin(here);
                    let before = &self.records[i].shared;
                    let picture = self.picked(s, Some(before));
                    let profile = self.members_out(body(s, here, Some(&before.profile)));
                    let plugin = here.plugin(&s.kind).or_else(|| before.plugin.clone());
                    // One added here before profiles said where they are from says so now.
                    let origin = before.origin.clone().or_else(|| (!self.records[i].from_sync && identifies_account(&s.kind)).then(|| by.into()));
                    if self.records[i].off || profile != before.profile || plugin != before.plugin || origin != before.origin {
                        // Switched back on after a removal: made over it, so it is not a change the removal beats.
                        let marker = self.removed.iter().find(|m| m.id == before.id).map(|m| [m.stamp.clone()].into_iter().chain(m.base.iter().cloned()));
                        let base = bases(before.as_base().into_iter().chain(marker.into_iter().flatten()));
                        let stamp = self.next(by);
                        let r = &mut self.records[i];
                        if !s.own_address && moves(&profile, &r.shared.profile) {
                            r.shared.moved = Some(stamp.clone());
                        }
                        (r.off, r.shared.profile, r.shared.plugin, r.shared.origin, r.shared.stamp, r.shared.base) = (false, profile, plugin, origin, stamp, base);
                        let same = r.shared.picture() == picture.as_ref();
                        r.shared.picture = picture;
                        let id = r.shared.id.clone();
                        self.removed.retain(|m| m.id != id);
                        // A picture the others have is not sent again with each edit.
                        let said = self.records[i].shared.clone();
                        out.profiles.push(if same { said.picture_held() } else { said });
                    } else {
                        // Named before pictures traveled: the others take it as they meet ([`Shared::completes`]).
                        self.records[i].shared.picture = picture;
                    }
                }
                None => {
                    let profile = self.members_out(body(s, here, None));
                    let shared = Shared { id: new_sync_id(), stamp: self.next(by), base: Vec::new(), moved: None, profile, account: None, account_name: None, beside: false, origin: identifies_account(&s.kind).then(|| by.into()), plugin: here.plugin(&s.kind), picture: self.picked(s, None), newer: Default::default() };
                    out.profiles.push(shared.clone());
                    self.records.push(Record { shared, local: s.id.clone(), verified: None, unchecked: false, pending: None, from_sync: false, off: false });
                }
            }
            // Password edits can save a session without reopening the player. Verify it
            // before applying a peer's next edit, even for an inactive profile.
            if s.kind == ServerKind::Jellyfin && !s.sync_off && !s.api_key.is_empty()
                && self.record(&s.id).is_some_and(|r| r.verified.is_none()) {
                if let Some(session) = nori_jellyfin::session::Session::read(&s.api_key, &s.url, &s.alt_url, &s.user) {
                    let (_, named) = self.signed_in(&s.id, Some(session.account()), Some(session.user), by);
                    for profile in named.profiles {
                        // Only the final version of a newly added or edited profile travels.
                        if out.profiles.last().is_some_and(|p| p.id == profile.id) {
                            out.profiles.pop();
                        }
                        out.profiles.push(profile);
                    }
                }
            }
        }
        let (kept, gone): (Vec<Record>, Vec<Record>) = std::mem::take(&mut self.records).into_iter().partition(|r| servers.iter().any(|s| s.id == r.local));
        self.records = kept;
        for r in gone.into_iter().filter(|r| !r.off) {
            let marker = Marker { base: r.shared.as_base(), id: r.shared.id, stamp: self.next(by), at_ms: now_ms, into: None };
            self.mark(marker.clone());
            out.removed.push(marker);
        }
        if self.notice_order(servers, by) {
            out.order = self.order.clone();
        }
        out
    }

    fn notice_order(&mut self, servers: &[SavedServer], by: &str) -> bool {
        let ids: Vec<_> = servers.iter().filter_map(|s| self.sync_id(&s.id)).collect();
        if ids.len() < 2 || ids == self.ordered_ids() { return false }
        // Preserve the slots of profiles switched off here or not yet received.
        let mut local = ids.into_iter();
        let mut ids = Vec::new();
        for id in self.shared_order() {
            if self.local_of(id).is_none() {
                ids.push(id.to_owned());
            } else if let Some(next) = local.next() {
                ids.push(next.to_owned());
            }
        }
        ids.extend(local.map(str::to_owned));
        self.order = Some(Box::new(ProfileOrder { stamp: self.next(by), ids }));
        true
    }

    /// A merge keeps the first of the two places. Only a known deletion frees a slot.
    fn shared_order(&self) -> Vec<&str> {
        let mut ids = Vec::new();
        for id in self.order.iter().flat_map(|o| &o.ids) {
            let id = match self.removed.iter().find(|m| m.id == *id) {
                Some(m) => match &m.into { Some(target) => target, None => continue },
                None => id,
            };
            if !ids.contains(&id.as_str()) { ids.push(id.as_str()); }
        }
        ids
    }

    fn ordered_ids(&self) -> Vec<&str> {
        self.shared_order().into_iter().filter(|id| self.local_of(id).is_some()).collect()
    }

    /// Fill only synced slots. Profiles added independently follow in their existing order.
    fn apply_order(&self, servers: &mut [SavedServer]) -> bool {
        let ids = self.ordered_ids();
        if ids.is_empty() { return false }
        let slots: Vec<_> = servers.iter().enumerate().filter_map(|(i, s)| self.synced(&s.id).then_some(i)).collect();
        let mut changed = false;
        for (at, local) in ids.into_iter().filter_map(|id| self.local_of(id)).enumerate() {
            let Some(from) = slots.iter().position(|&i| servers[i].id == local) else { continue };
            for i in (at + 1..=from).rev() {
                servers.swap(slots[i - 1], slots[i]);
                changed = true;
            }
        }
        changed
    }

    /// The picture `s` shows, as it travels: as in `before`, else read from this device's.
    fn picked(&self, s: &SavedServer, before: Option<&Shared>) -> Option<Picture> {
        let name = s.own_picture.as_deref()?;
        let known = before.and_then(|b| b.picture.as_ref()).filter(|p| p.name == name);
        known.cloned().or_else(|| Picture::new(name, &self.pictures.read(name)?))
    }

    /// Keeps the pictures that came with `theirs` on this device, before their profiles are; whether one is
    /// new here, for circles to look again.
    pub(crate) fn keep_pictures(&self, theirs: &[Shared]) -> bool {
        let mut new = false;
        for p in theirs.iter().filter_map(Shared::picture) {
            new |= p.png().is_some_and(|png| self.pictures.keep(&p.name, &png));
        }
        new
    }

    /// Picture `name` as it came with a profile.
    pub(crate) fn picture(&self, name: &str) -> Option<Vec<u8>> {
        self.records.iter().find_map(|r| r.shared.picture().filter(|p| p.name == name))?.png()
    }

    /// The pictures profiles here name whose files aren't in the book: those a browser is to hand.
    pub(crate) fn pictures_unsent(&self) -> Vec<String> {
        let named = self.records.iter().filter(|r| !r.off && r.shared.picture().is_none());
        named.filter_map(|r| Some(r.shared.profile.get("ownPicture")?.as_str()?.to_string())).collect()
    }

    /// The side of profile `id` a clash set aside.
    pub(crate) fn set_aside_of(&self, id: &str) -> &[Shared] {
        self.aside.iter().position(|s| s.id == id).map_or(&[], |at| &self.aside[at..=at])
    }

    fn shared_profiles(&self) -> impl Iterator<Item = &Shared> {
        self.records.iter().filter(|r| !r.off && r.shared.stamp != Stamp::default()).map(|r| &r.shared)
    }

    /// The kept copy and its digest only need to order and serialize the records.
    pub(crate) fn snapshot(&self) -> Changes<&Shared, &Marker> {
        Changes { profiles: self.shared_profiles().collect(), removed: self.removed.iter().collect(), order: self.order.clone() }
    }

    /// Everything this device holds, as a device that knows nothing would need it.
    pub(crate) fn state(&self) -> Changes {
        Changes { profiles: self.shared_profiles().cloned().collect(), removed: self.removed.clone(), order: self.order.clone() }
    }

    /// What this device holds newer than `theirs`, and when `theirs` is a whole state, what it lacks. Of a
    /// change alone it also asks for the pictures `theirs` only names, by its profile without them; a whole
    /// state's sender learns that from this device's own.
    pub(crate) fn answer(&self, theirs: &Changes, whole: bool) -> Changes {
        let profile = |id: &str| theirs.profiles.iter().find(|p| p.id == id);
        let removal = |id: &str| theirs.removed.iter().find(|m| m.id == id);
        let stamp_of = |id: &str| profile(id).map(|p| &p.stamp).or_else(|| removal(id).map(|m| &m.stamp));
        let newer = |id: &str, stamp: &Stamp| stamp_of(id).map_or(whole, |theirs| stamp > theirs);
        // A removal wins over a change made without knowing it, whatever their counters.
        let removes = |m: &Marker| profile(&m.id).map_or_else(|| newer(&m.id, &m.stamp), |p| !p.knows(&m.stamp));
        Changes {
            profiles: self.shared_profiles().filter(|p| {
                newer(&p.id, &p.stamp) || removal(&p.id).is_some_and(|m| p.knows(&m.stamp))
                    || profile(&p.id).is_some_and(|theirs| p.completes(theirs) || !whole && p.wants(theirs))
            }).cloned().collect(),
            removed: self.removed.iter().filter(|m| removes(m)).cloned().collect(),
            order: self.order.as_ref().filter(|ours| theirs.order.as_ref().map_or(whole, |other| ours.stamp > other.stamp)).cloned(),
        }
    }

    /// Takes what another device said into `servers`, this device's profiles: whether they changed, and
    /// what the merge set aside.
    pub(crate) fn take(&mut self, theirs: Changes, servers: &mut Vec<SavedServer>, here: &Here, now_ms: i64) -> (bool, Vec<Notice>) {
        self.take_as(theirs, servers, here, now_ms, false)
    }

    /// Takes the profiles of the device that let this one, `by`, into its group into `servers`: a profile
    /// on both is one under that device's sync identity.
    pub(crate) fn welcomed(&mut self, theirs: Changes, servers: &mut Vec<SavedServer>, here: &Here, by: &str, now_ms: i64) {
        self.notice(servers, here, by, now_ms);
        self.take_as(theirs, servers, here, now_ms, true);
        self.merge_accounts(servers, by, now_ms);
        // Include profiles this device brought to the group in its first exchange.
        self.notice_order(servers, by);
    }

    /// [`Book::take`]; with `adopt`, a profile here that is one of theirs takes their sync identity.
    fn take_as(&mut self, theirs: Changes, servers: &mut Vec<SavedServer>, here: &Here, now_ms: i64, adopt: bool) -> (bool, Vec<Notice>) {
        self.forget(now_ms);
        let (mut changed, mut notices) = (false, Vec::new());
        for m in theirs.removed.iter().filter(|m| now_ms - m.at_ms < MARKER_MS) {
            changed |= self.fold(m, servers, &mut notices);
        }
        // A group after the profiles it plays from, so it finds them.
        let (groups, profiles): (Vec<Shared>, Vec<Shared>) = theirs.profiles.into_iter().partition(|p| p.kind() == ServerKind::Group);
        for p in profiles.into_iter().chain(groups) {
            changed |= self.take_one(p, servers, here, &mut notices, adopt);
        }
        if let Some(order) = theirs.order {
            self.seen(&order.stamp);
            if adopt || self.order.as_ref().is_none_or(|ours| order.stamp > ours.stamp) {
                self.order = Some(order);
            }
        }
        changed |= self.apply_order(servers);
        (changed, notices)
    }

    /// Lays the side of profile `id` that a clash set aside over what is here, as a change of this
    /// device's: Use the other, or Restore after a removal.
    pub(crate) fn use_other(&mut self, id: &str, servers: &mut Vec<SavedServer>, here: &Here, by: &str) -> (Changes, Vec<Notice>) {
        let Some(at) = self.aside.iter().position(|s| s.id == id) else { return Default::default() };
        let other = self.aside.remove(at);
        let here_now = self.records.iter().position(|r| r.shared.id == id && !r.off);
        let marker = self.removed.iter().position(|m| m.id == id).map(|m| self.removed.remove(m));
        let over = here_now.map(|i| self.records[i].shared.as_base()).or(marker.map(|m| bases([m.stamp].into_iter().chain(m.base)))).unwrap_or_default();
        let p = Shared { base: bases(over.into_iter().chain(other.as_base())), stamp: self.next(by), ..other };
        let mut notices = Vec::new();
        let changed = match here_now {
            Some(i) => self.apply(i, p, servers, here, &mut notices),
            None => self.add(p, servers, here),
        };
        let shared = self.records.iter().find(|r| r.shared.id == id).map(|r| r.shared.clone());
        (Changes { profiles: shared.filter(|_| changed).into_iter().collect(), ..Changes::default() }, notices)
    }

    /// The plugins the synced profiles here play from that this device runs plugins for and lacks, once
    /// each, as the device that installed them knows them.
    pub(crate) fn needed(&self, here: &Here) -> Vec<NeededPlugin> {
        let mut out: Vec<NeededPlugin> = Vec::new();
        for r in self.records.iter().filter(|r| !r.off) {
            let kind = r.shared.kind();
            let Some(plugin) = r.shared.plugin.as_ref().filter(|_| here.plays.plays(&kind) && here.plugin(&kind).is_none()) else { continue };
            if !out.iter().any(|p| p.id == plugin.id) {
                out.push(plugin.clone());
            }
        }
        out
    }

    /// Applies marker `m`; true when this device's profiles changed. It wins over a change made without
    /// knowing it, which is set aside; a profile restored after it stays.
    fn fold(&mut self, m: &Marker, servers: &mut Vec<SavedServer>, notices: &mut Vec<Notice>) -> bool {
        self.seen(&m.stamp);
        if self.removed.iter().any(|k| k.id == m.id && k.stamp >= m.stamp) {
            return false;
        }
        let at = self.records.iter().position(|r| r.shared.id == m.id && !r.off);
        if at.is_some_and(|at| self.records[at].shared.knows(&m.stamp)) {
            return false;
        }
        // Merges can arrive in either order. Keep each redirect one hop from its final
        // profile, including for a group that still names the first of several old ids.
        let mut marker = m.clone();
        if let Some(into) = &mut marker.into {
            if let Some(target) = self.removed.iter().find(|r| r.id == *into).and_then(|r| r.into.as_ref()) {
                into.clone_from(target);
            }
            if *into == m.id { return false }
            for older in self.removed.iter_mut().filter(|r| r.into.as_ref() == Some(&m.id)) {
                older.into = Some(into.clone());
            }
        }
        let m = &marker;
        self.mark(m.clone());
        // A group that arrived before its sources also remembers the new id on the wire,
        // so no device mistakes a merge for a fresh edit of the group.
        if let Some(into) = &m.into {
            let (drop, keep) = (Value::from(m.id.clone()), Value::from(into.clone()));
            for record in &mut self.records {
                for key in ["members", "playbackOnly"] {
                    let Some(Value::Array(members)) = record.shared.profile.get_mut(key) else { continue };
                    merge_member(members, &drop, &keep);
                }
            }
        }
        let Some(at) = at else {
            let Some(into) = &m.into else { return false };
            let keep = self.records.iter().find(|r| r.shared.id == *into).map_or(into, |r| &r.local);
            let mut changed = false;
            for group in servers.iter_mut().filter(|s| s.members.contains(&m.id)) {
                merge_source(group, &m.id, keep);
                changed = true;
            }
            return changed;
        };
        let mut gone = self.records.remove(at);
        let unknown = gone.shared.stamp != Stamp::default() && !m.base.contains(&gone.shared.stamp);
        if unknown && m.into.is_none() {
            notices.push(Notice::Removed { id: m.id.clone(), name: gone.shared.name(), removed: m.stamp.by.clone(), changed: gone.shared.stamp.by.clone() });
            self.set_aside(gone.shared.clone());
        }
        let Some(into) = &m.into else {
            servers.retain(|s| s.id != gone.local);
            // Turning sync back on brings the member back with a new local ID.
            // Keep its place by sync ID, as for a member that has yet to arrive.
            for group in servers {
                merge_source(group, &gone.local, &m.id);
            }
            return true;
        };
        let into_here = self.records.iter().position(|r| &r.shared.id == into && !r.off);
        // One server at two addresses: every device gets the one it did not use as its second.
        let dropped = [gone.shared.address("url").to_string(), gone.shared.address("altUrl").to_string()];
        let dropped = [dropped[0].as_str(), dropped[1].as_str()];
        if let Some(kept) = into_here.map(|t| &mut self.records[t]) {
            // Older peers may send a merge based on the account alone. Keep an ambiguous
            // channel locally even if that peer already dropped its sync identity.
            if gone.shared.account.is_some() && gone.shared.account == kept.shared.account && !gone.same_account(&kept.shared) {
                gone.isolate_account(servers, kept.local.clone());
                return true;
            }
            kept.isolate_existing(servers);
            if kept.pending.is_none() {
                kept.pending = gone.pending.take();
            }
            if gone.other_account(kept.shared.account.as_deref(), servers) {
                gone.isolate_account(servers, kept.local.clone());
                kept.pending = gone.pending.or(kept.pending.take());
                return true;
            }
            let mut alt = kept.shared.address("altUrl").to_string();
            second(&mut alt, kept.shared.address("url"), dropped);
            if alt != kept.shared.address("altUrl") {
                kept.shared.profile.insert("altUrl".into(), alt.into());
            }
            if let Some(s) = servers.iter_mut().find(|s| s.id == kept.local) {
                if s.own_address {
                    second(&mut s.alt_url, &s.url, dropped);
                } else {
                    s.alt_url = kept.shared.address("altUrl").into();
                }
            }
        }
        // Both Android and the host clear the user on logout. The account ID still
        // protects the next sign-in, even after this session has ended.
        let rank = |r: &Record| (servers.iter().any(|s| s.id == r.local && !s.user.is_empty()), !r.from_sync);
        let (drop, keep) = match into_here {
            // Both are here: one goes. The one signed in here stays as the merged one, else the profile the
            // user added on this device, with its downloads and history.
            Some(t) if rank(&gone) > rank(&self.records[t]) => {
                let kept = &mut self.records[t];
                let dropped = std::mem::replace(&mut kept.local, gone.local);
                kept.from_sync &= gone.from_sync;
                kept.verified = gone.verified;
                kept.unchecked = gone.unchecked;
                if let Some(s) = servers.iter_mut().find(|s| s.id == kept.local) {
                    // Added here at an address that works here: this device goes on using it.
                    s.own_address |= !address(&s.url).is_empty() && address(&s.url) != address(kept.shared.address("url"));
                    if let Some(mut made) = on_device(&kept.shared, s, notices) {
                        if made.own_address {
                            second(&mut made.alt_url, &made.url, [kept.shared.address("url"), kept.shared.address("altUrl")]);
                        }
                        *s = made;
                    }
                }
                (dropped, &kept.local)
            }
            Some(t) => (gone.local, &self.records[t].local),
            // The merged one has not arrived: this profile waits as it, behind every change to it.
            None => {
                for group in servers.iter_mut() {
                    merge_source(group, into, &gone.local);
                }
                if let Some(s) = servers.iter_mut().find(|s| s.id == gone.local) {
                    s.own_address |= !gone.from_sync && !address(&s.url).is_empty();
                }
                gone.shared = Shared { id: into.clone(), stamp: Stamp::default(), base: Vec::new(), moved: None, ..gone.shared };
                self.records.push(gone);
                return true;
            }
        };
        servers.retain(|s| s.id != drop);
        for group in servers {
            merge_source(group, &drop, keep);
        }
        self.replaced.push((drop, keep.clone()));
        true
    }

    /// The profiles here that merges dropped, each with the one in its place now; told once.
    pub(crate) fn took_place(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.replaced)
    }

    /// Merges the profiles of one account that two devices each added: the lower sync identity stays, as
    /// every device decides alike.
    pub(crate) fn merge_accounts(&mut self, servers: &mut Vec<SavedServer>, by: &str, now_ms: i64) -> Changes {
        let mut out = Changes::default();
        while let Some((keep, drop)) = self.one_account() {
            let marker = Marker { base: drop.as_base(), id: drop.id, stamp: self.next(by), at_ms: now_ms, into: Some(keep) };
            self.fold(&marker, servers, &mut Vec::new());
            out.removed.push(marker);
        }
        if !out.removed.is_empty() {
            self.apply_order(servers);
        }
        out
    }

    /// Two profiles here of one account: the sync identity that stays, and the one to go.
    fn one_account(&self) -> Option<(String, Shared)> {
        let on: Vec<&Record> = self.records.iter().filter(|r| !r.off && r.shared.stamp != Stamp::default()).collect();
        let apart = |a: &Record, b: &Record| self.apart.iter().any(|p| p.contains(&a.shared.id) && p.contains(&b.shared.id));
        on.iter().enumerate().find_map(|(i, a)| {
            let b = on[i + 1..].iter().find(|b| (a.from_sync || b.from_sync) && a.same_account(&b.shared) && !apart(a, b))?;
            let (keep, drop) = if a.shared.id < b.shared.id { (a, b) } else { (b, a) };
            Some((keep.shared.id.clone(), drop.shared.clone()))
        })
    }

    /// Takes profile `p`; true when this device's profiles changed.
    fn take_one(&mut self, mut p: Shared, servers: &mut Vec<SavedServer>, here: &Here, notices: &mut Vec<Notice>, adopt: bool) -> bool {
        // One only named is not here yet.
        p.picture = p.picture().cloned();
        self.seen(&p.stamp);
        if let Some(m) = self.removed.iter().position(|m| m.id == p.id) {
            let marker = &self.removed[m];
            if !p.knows(&marker.stamp) {
                // Removed: a change made without knowing it is set aside, once.
                let known = marker.base.contains(&p.stamp) || self.aside.iter().any(|s| s.id == p.id && s.stamp == p.stamp);
                if !known {
                    notices.push(Notice::Removed { id: p.id.clone(), name: p.name(), removed: marker.stamp.by.clone(), changed: p.stamp.by.clone() });
                    self.set_aside(p);
                }
                return false;
            }
            self.removed.remove(m);
        }
        if let Some(i) = self.records.iter().position(|r| r.shared.id == p.id) {
            return !self.records[i].off && self.lay(i, p, servers, here, notices);
        }
        let Some(theirs) = p.server(None, "") else { return false };
        let is_theirs = |r: &Record| {
            r.same_account(&p) || servers.iter().find(|s| s.id == r.local).is_some_and(|s|
                same_server(s, &theirs) || s.own_address && same_server(&r.at_shared_address(s), &theirs))
        };
        if let Some(i) = self.records.iter().position(is_theirs) {
            // One profile under two sync identities: both devices keep the lower, or theirs when adopting.
            if self.records[i].off {
                return false;
            }
            // The origin belongs to the identity, even when the newer edit is from the
            // other profile. A later replay must still match the two distinct origins.
            if adopt || p.id < self.records[i].shared.id {
                self.records[i].shared.id = p.id.clone();
                self.records[i].shared.origin.clone_from(&p.origin);
            } else {
                p.origin.clone_from(&self.records[i].shared.origin);
            }
            if self.records[i].shared.stamp < p.stamp {
                return self.apply(i, p, servers, here, notices);
            }
            // The one here is newer: made over theirs, it lays over it there instead of clashing.
            let base = bases(self.records[i].shared.base.iter().cloned().chain(p.as_base()));
            self.records[i].shared.base = base;
            return false;
        }
        if servers.iter().any(|s| s.sync_off && same_server(s, &theirs)) {
            return false;
        }
        self.add(p, servers, here)
    }

    /// Adds profile `p`, new here.
    fn add(&mut self, p: Shared, servers: &mut Vec<SavedServer>, here: &Here) -> bool {
        let id = new_server_id();
        let Some(mut made) = p.server(None, &id) else { return false };
        self.members_in(&mut made);
        let shared = Shared { profile: self.members_out(body(&made, here, Some(&p.profile))), ..p };
        // A group that came first named this profile by its sync id.
        for m in servers.iter_mut().flat_map(|s| s.members.iter_mut().chain(&mut s.playback_only)).filter(|m| **m == shared.id) {
            m.clone_from(&id);
        }
        servers.push(made);
        self.records.push(Record { shared, local: id, verified: None, unchecked: false, pending: None, from_sync: true, off: false });
        true
    }

    /// Lays `p` over record `i`: as it is when made over the version here, else as a conflict.
    fn lay(&mut self, i: usize, p: Shared, servers: &mut Vec<SavedServer>, here: &Here, notices: &mut Vec<Notice>) -> bool {
        let mine = &self.records[i].shared;
        if mine.stamp == p.stamp {
            return self.complete(i, &p, servers);
        }
        if mine.knows(&p.stamp) {
            return false;
        }
        if mine.stamp == Stamp::default() || p.knows(&mine.stamp) {
            return self.apply(i, p, servers, here, notices);
        }
        // The same change made on both devices.
        if mine.says_as(&p) {
            let (stamp, base) = (mine.stamp.clone().max(p.stamp.clone()), bases(mine.as_base().into_iter().chain(p.as_base())));
            let moved = mine.moved.clone().max(p.moved.clone());
            let shared = &mut self.records[i].shared;
            (shared.base, shared.stamp, shared.moved) = (base.into_iter().filter(|b| *b != stamp).collect(), stamp, moved);
            return self.complete(i, &p, servers);
        }
        let id = p.id.clone();
        if mine.stamp > p.stamp {
            notices.push(Notice::Changed { id, name: mine.name(), kept: mine.stamp.by.clone(), other: p.stamp.by.clone() });
            let base = bases(mine.base.iter().cloned().chain(p.as_base()));
            self.records[i].shared.base = base;
            self.set_aside(p);
            return false;
        }
        notices.push(Notice::Changed { id, name: p.name(), kept: p.stamp.by.clone(), other: mine.stamp.by.clone() });
        let mine = mine.clone();
        let p = Shared { base: bases(p.base.iter().cloned().chain(mine.as_base())), ..p };
        self.set_aside(mine);
        self.apply(i, p, servers, here, notices)
    }

    /// Takes into record `i` what `p`, which says the same, has beside it; whether this device's profile
    /// shows it.
    fn complete(&mut self, i: usize, p: &Shared, servers: &mut [SavedServer]) -> bool {
        let r = &mut self.records[i];
        let took = r.shared.complete(p);
        if let Some(s) = servers.iter_mut().find(|s| s.id == r.local).filter(|_| took) {
            s.provider_name = r.shared.server(Some(s), "").and_then(|made| made.provider_name);
        }
        took
    }

    /// Lays `p` over record `i`'s profile. A device with addresses of its own keeps them, until one is
    /// given to all devices.
    /// A move to another server drops this device's client certificate for the profile: it was made
    /// for the server before.
    fn apply(&mut self, i: usize, p: Shared, servers: &mut Vec<SavedServer>, here: &Here, notices: &mut Vec<Notice>) -> bool {
        if self.records[i].other_account(p.account.as_deref(), servers) {
            if p.server(None, "").is_none() { return false }
            self.records[i].isolate_account(servers, new_server_id());
        }
        let local = self.records[i].local.clone();
        let at = servers.iter().position(|s| s.id == local);
        let before = &self.records[i].shared;
        let moved = p.moved.is_some() && p.moved != before.moved && p.knows(&before.stamp);
        let made = match at {
            Some(at) => {
                let mine = SavedServer { own_address: servers[at].own_address && !moved, ..servers[at].clone() };
                on_device(&p, &mine, notices)
            }
            None => p.server(None, &local),
        };
        let Some(mut made) = made else { return false };
        // The profile a merge made of this one has arrived.
        if made.own_address && before.stamp == Stamp::default() {
            second(&mut made.alt_url, &made.url, [p.address("url"), p.address("altUrl")]);
        }
        self.members_in(&mut made);
        let profile = self.members_out(body(&made, here, Some(&p.profile)));
        let r = &mut self.records[i];
        let plugin = p.plugin.clone().or_else(|| r.shared.plugin.clone());
        // Sent only by its name when it is the one held here.
        let picture = p.picture.clone().or_else(|| r.shared.picture.take());
        r.shared = Shared { profile, plugin, id: r.shared.id.clone(), picture, ..p };
        r.shared.picture = r.shared.picture().cloned();
        match at {
            Some(at) => servers[at] = made,
            None => servers.push(made),
        }
        true
    }

    /// `profile` with a group's members named by their sync ids, as the group's devices know them.
    fn members_out(&self, mut profile: Map<String, Value>) -> Map<String, Value> {
        for key in ["members", "playbackOnly"] {
            let Some(Value::Array(members)) = profile.get_mut(key) else { continue };
            for m in members.iter_mut() {
                // A member whose sync is off here keeps its identity: it still syncs on the others.
                if let Some(r) = m.as_str().and_then(|local| self.records.iter().find(|r| r.local == local)) {
                    *m = r.shared.id.clone().into();
                }
            }
        }
        profile
    }

    /// A group's members named by this device's ids; one that has not arrived keeps its sync id.
    fn members_in(&self, server: &mut SavedServer) {
        // A concurrent edit can still name a source from before a merge.
        for marker in &self.removed {
            if let Some(into) = &marker.into {
                merge_source(server, &marker.id, into);
            }
        }
        for m in server.members.iter_mut().chain(&mut server.playback_only) {
            if let Some(r) = self.records.iter().find(|r| r.shared.id == *m) {
                m.clone_from(&r.local);
            }
        }
    }

    fn record(&self, local: &str) -> Option<&Record> {
        self.records.iter().find(|r| r.local == local && !r.off)
    }

    pub(crate) fn check_account(&self, local: &str, account: Option<&str>) -> SignInCheck {
        let Some(r) = self.record(local) else { return SignInCheck::Accepted };
        sign_in_check(r.shared.account.as_deref(), r.shared.account_name.as_deref(), account)
    }

    pub(crate) fn imported(&self, local: &str) -> bool {
        self.records.iter().any(|r| r.local == local && r.from_sync)
    }

    pub(crate) fn libraries_elsewhere(&self) -> Vec<String> {
        self.records.iter().filter(|r| r.from_sync && r.shared.kind() == ServerKind::Local).map(|r| r.local.clone()).collect()
    }

    /// The synced local-files profiles whose music is on this device.
    pub(crate) fn own_libraries(&self) -> Vec<String> {
        self.records.iter().filter(|r| !r.off && !r.from_sync && r.shared.kind() == ServerKind::Local).map(|r| r.local.clone()).collect()
    }

    /// Whether profile `local` syncs: removing it or turning its sync off reaches the other devices.
    pub(crate) fn synced(&self, local: &str) -> bool {
        self.record(local).is_some()
    }

    /// This device's id for synced profile `id`, while it syncs here.
    pub(crate) fn local_of(&self, id: &str) -> Option<&str> {
        self.records.iter().find(|r| r.shared.id == id && !r.off).map(|r| r.local.as_str())
    }

    /// Profile `local`'s sync identity while it syncs.
    pub(crate) fn sync_id(&self, local: &str) -> Option<&str> {
        self.record(local).map(|r| r.shared.id.as_str())
    }

    /// Sync this profile off for `local`; with `elsewhere`, it is removed from the other devices too.
    pub(crate) fn sync_off(&mut self, local: &str, elsewhere: bool, by: &str, now_ms: i64) -> Changes {
        let Some(i) = self.records.iter().position(|r| r.local == local && !r.off) else { return Changes::default() };
        self.records[i].off = true;
        if !elsewhere {
            return Changes::default();
        }
        let shared = &self.records[i].shared;
        let (id, base) = (shared.id.clone(), shared.as_base());
        let marker = Marker { id, base, stamp: self.next(by), at_ms: now_ms, into: None };
        self.mark(marker.clone());
        Changes { removed: vec![marker], ..Changes::default() }
    }

    /// The profiles here that may be one; none the user kept apart.
    pub(crate) fn offers(&self, servers: &[SavedServer]) -> Vec<MergeOffer> {
        let on: Vec<(&Record, &SavedServer)> = self.records.iter().filter(|r| !r.off).filter_map(|r| Some((r, servers.iter().find(|s| s.id == r.local)?))).collect();
        let apart = |a: &Record, b: &Record| self.apart.iter().any(|p| p.contains(&a.shared.id) && p.contains(&b.shared.id));
        let mut offers = Vec::new();
        for (i, (ra, a)) in on.iter().enumerate() {
            for (rb, b) in &on[i + 1..] {
                if (ra.from_sync || rb.from_sync) && maybe_same(a, b) && !apart(ra, rb) {
                    offers.push(MergeOffer { a: a.id.clone(), b: b.id.clone() });
                }
            }
        }
        offers
    }

    /// Whether saving `edited` over `saved`, a synced profile, moves it to an address the other devices do
    /// not have: the user says whether they are to use it too ([`SavedServer::own_address`]).
    pub(crate) fn asks_address(&self, saved: &SavedServer, edited: &SavedServer) -> bool {
        self.record(&saved.id).is_some_and(|r| r.asks_address(saved, edited))
    }

    /// Merges profile `drop` into `keep` on every device: `keep`'s settings win, and each device keeps
    /// the profile its user added there, at the address it used.
    pub(crate) fn merge(&mut self, keep: &str, drop: &str, servers: &mut Vec<SavedServer>, by: &str, now_ms: i64) -> Changes {
        if keep == drop { return Changes::default() }
        let (Some(k), Some(d)) = (self.record(keep).cloned(), self.record(drop).cloned()) else { return Changes::default() };
        let stamp = self.next(by);
        let marker = Marker { base: d.shared.as_base(), id: d.shared.id, stamp: self.next(by), at_ms: now_ms, into: Some(k.shared.id.clone()) };
        self.fold(&marker, servers, &mut Vec::new());
        self.apply_order(servers);
        let mut out = Changes { removed: vec![marker], ..Changes::default() };
        if let Some(r) = self.records.iter_mut().find(|r| r.shared.id == k.shared.id) {
            r.shared.base = r.shared.as_base();
            r.shared.stamp = stamp;
            out.profiles.push(r.shared.clone());
        }
        out
    }

    /// Keeps profiles `a` and `b` apart: they are offered for merging no more.
    pub(crate) fn keep_apart(&mut self, a: &str, b: &str) {
        if let (Some(a), Some(b)) = (self.record(a), self.record(b)) {
            let pair = [a.shared.id.clone(), b.shared.id.clone()];
            self.apart.push(pair);
        }
    }

    /// Checks a sign-in on this device to `account`, called `name` by its provider, against the one
    /// `local` syncs with; the first known account becomes the profile's, and its name follows it.
    pub(crate) fn signed_in(&mut self, local: &str, account: Option<String>, name: Option<String>, by: &str) -> (SignInCheck, Changes) {
        let Some(i) = self.records.iter().position(|r| r.local == local && !r.off) else { return (SignInCheck::Accepted, Changes::default()) };
        let shared = &self.records[i].shared;
        let check = self.check_account(local, account.as_deref());
        if check != SignInCheck::Accepted {
            if check == SignInCheck::Unchecked {
                self.records[i].verified = None;
                self.records[i].unchecked = true;
            }
            return (check, Changes::default());
        }
        let unchanged = shared.account == account && shared.account_name == name;
        self.records[i].verified = account.clone();
        self.records[i].unchecked = false;
        // Said with the account, so no device hears of one without the other.
        let beside = self.records[i].shared.beside || !self.records[i].from_sync
            && self.records.iter().enumerate().any(|(k, r)| k != i && !r.off && !r.from_sync && r.shared.account == account && r.shared.kind() == self.records[i].shared.kind());
        if unchanged && self.records[i].shared.beside == beside {
            return (check, Changes::default());
        }
        let stamp = self.next(by);
        let r = &mut self.records[i];
        r.shared.base = r.shared.as_base();
        (r.shared.account, r.shared.account_name, r.shared.beside, r.shared.stamp) = (account, name, beside, stamp);
        (check, Changes { profiles: vec![r.shared.clone()], ..Changes::default() })
    }

    /// The profiles whose sign-in here was never named: one from before the pairing, or from before its
    /// plugin named accounts.
    pub(crate) fn unnamed(&self) -> Vec<&str> {
        self.records.iter().filter(|r| !r.off && identifies_account(&r.shared.kind()))
            .flat_map(|r| r.pending.as_deref().into_iter().chain(r.verified.is_none().then_some(r.local.as_str()))).collect()
    }

    /// An earlier sync may have put this session aside until the provider could confirm it.
    pub(crate) fn restore_pending(&mut self, local: &str, account: &str, servers: &mut Vec<SavedServer>) -> bool {
        let Some(r) = self.records.iter_mut().find(|r| !r.off && r.pending.as_deref() == Some(local)) else { return false };
        r.pending = None;
        if r.shared.account.as_deref() != Some(account) || r.has_credentials(servers) || r.unchecked {
            return false;
        }
        let Some(original) = servers.iter_mut().find(|s| s.id == local && s.sync_off && s.kind == r.shared.kind()) else {
            return false;
        };
        let Some(mut restored) = on_device(&r.shared, original, &mut Vec::new()) else { return false };
        restored.sync_off = false;
        *original = restored;
        let temporary = std::mem::replace(&mut r.local, local.into());
        r.from_sync = false;
        r.verified = Some(account.into());
        servers.retain(|s| s.id != temporary);
        for group in servers {
            merge_source(group, &temporary, &r.local);
        }
        self.replaced.push((temporary, r.local.clone()));
        true
    }

    /// The session profile `local` has had here all along is `account`'s, called `name`. Another account than
    /// the profile syncs with keeps its session and downloads in a profile of this device's own.
    pub(crate) fn named(&mut self, local: &str, account: String, name: Option<String>, servers: &mut Vec<SavedServer>, by: &str) -> Changes {
        if self.restore_pending(local, &account, servers) {
            return Changes::default();
        }
        let (check, changes) = self.signed_in(local, Some(account.clone()), name, by);
        if check == SignInCheck::Accepted {
            return changes;
        }
        let Some(i) = self.records.iter().position(|r| r.local == local && !r.off) else { return changes };
        self.records[i].verified = Some(account);
        self.records[i].isolate_existing(servers);
        changes
    }

}

#[cfg(test)]
mod tests;
