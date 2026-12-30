//! Either device can show its code. An unpaired scanner returns its own offer in the same meeting
//! when the display has a group. The member then admits the new device, regardless of who scanned.
//! A code contains only a server address, meeting room, one-time public lock and device details.
//! Over the relay or the display's LAN door the two exchange one-time keys:
//!
//! 1. The device with the profiles makes a lock of its own and commits to its key and name (`Commit`).
//! 2. The new device answers with a random nonce (`Nonce`).
//! 3. The device with the profiles reveals its key and name, sealed to the new device's lock (`Reveal`).
//!
//! Both screens then show three words made from both keys, both names, the meeting and the nonce
//! (words.rs). The commitment comes before the nonce, so nobody in the middle can pick a key that reads
//! as the same words. Both users confirm: the new device's yes goes sealed from its lock (`Accept`), and
//! only after both does the group key go, sealed from the revealed key to the new device's lock
//! (`Welcome`). The code dies after five minutes, by the server's clock or the local pairing deadline.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use nori_remote::wire::DeviceKind;
use nori_settings::settings::SavedServer;
use nori_settings::settings_store::Settings;
use serde::{Deserialize, Serialize};

use crate::book::{Changes, Destination};
use crate::group::{Chosen, new_device_id, Group, KeepCopy, Kept, Names, Seen};
use crate::keys::{b64, digest, random, unb64, AuthKey, GroupKey, Lock, LockKey, RoomName};
use crate::profile::{guest, Here, Plays};
use crate::room::{Heard, Member, Refusal, Relay, RoomKind, To};
use crate::session::{Copied, Outcome, Profiles, Session};
use crate::short::Showing;

const LINK: &str = "nori://pair#";
/// How long a code lives.
pub const CODE_MS: i64 = 5 * 60 * 1000;
/// The original code and welcome format.
const VERSION: u32 = 1;
/// Older scanners would take a paired device out of its group.
const GROUP_CODE: u32 = 2;

/// Why pairing refused an input or stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PairingRefused {
    /// Not a pairing code.
    NotACode,
    /// Made by a newer nori: this one needs an update.
    Newer,
    /// Made by nori 1.3.7 or older, which paired on the local network only: that device needs an update.
    Older,
    /// This member has not announced a device key for the handoff.
    MissingKey { name: String },
    /// Both sides approved, but this device has not seen the result yet.
    MergeUnconfirmed,
    /// Its five minutes are over.
    Expired,
    /// The new device is already in this device's group.
    AlreadyPaired,
    /// The other device left the meeting, or stopped the pairing, before the key went.
    Gone,
    /// What arrived was not sealed for this pairing: changed on the way, or meant for another. The new
    /// device goes on waiting.
    Tampered,
    /// A key after the one that paired the device, a replay.
    Spent,
    /// The sync server refused.
    Server { reason: Refusal },
    /// Sync is off in the settings: nothing connects to a sync server.
    SyncOff,
    /// No device shows this typed code on `server`, the sync server it was looked for on, as the
    /// settings name it: a typo, a code past its time, or the other device on another server.
    NoDevice { server: String },
    /// The typed code was not the one shown. The other device now shows a new one.
    WrongCode,
}

/// How the code reached the device with the profiles. A device picked from the nearby list is met
/// through its LAN door; the others in the meeting room on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Came {
    Camera,
    /// A pasted link.
    Link,
    /// A waiting device listed in the pairing screen.
    Nearby,
}

/// What the device with the profiles asks the user to confirm before it pairs.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Confirmation {
    /// The new device's name.
    pub name: String,
    /// All synced profiles. Even a device without a plugin can read its shared sign-in.
    pub profiles: u32,
    /// When the new device leaves a group: that group's other devices.
    pub leaves: Option<u32>,
    /// The three words to compare with the new device's screen.
    pub words: Vec<String>,
    /// The group's first pairing: ask whether to keep an encrypted copy on the server.
    pub asks_keep_copy: bool,
}

/// How a code says what the device showing it is.
const KINDS: [(DeviceKind, &str); 5] = [(DeviceKind::Phone, "p"), (DeviceKind::Desktop, "d"), (DeviceKind::Terminal, "t"), (DeviceKind::Tv, "v"), (DeviceKind::Browser, "b")];

/// A pairing code, as the new device shows it.
#[derive(Debug, Clone, PartialEq)]
struct Code {
    /// This meeting is on the group's own relay.
    can_merge: bool,
    server: String,
    meeting: RoomName,
    lock: LockKey,
    name: String,
    kind: DeviceKind,
    plays: Plays,
    /// The server's time, Unix ms, when it dies.
    expires_ms: i64,
    /// When the new device is in a group: that group's other devices, and a tag only a holder of the
    /// group's key makes for this lock.
    group: Option<(u32, String)>,
}

impl Code {
    /// The link, which is also the QR code's text.
    fn link(&self) -> String {
        let plays = match self.plays {
            Plays::Servers => "s",
            Plays::ServersAndPlugins => "a",
        };
        let kind = KINDS.iter().find(|(k, _)| *k == self.kind).map_or("", |(_, text)| text);
        let version = if self.group.as_ref().is_some_and(|(others, _)| *others > 0) { GROUP_CODE } else { VERSION };
        let mut link = format!("{LINK}v={version}&s={}&r={}&l={}&n={}&k={kind}&p={plays}&e={}", b64(self.server.as_bytes()), self.meeting.as_str(), self.lock.text(), b64(self.name.as_bytes()), self.expires_ms);
        if let Some((others, tag)) = &self.group {
            link.push_str(&format!("&g={others}&t={tag}"));
            if self.can_merge { link.push_str("&m=1"); }
        }
        link
    }

    fn parse(text: &str) -> Result<Code, PairingRefused> {
        use PairingRefused::NotACode;
        let fragment = text.trim().strip_prefix(LINK).ok_or(NotACode)?;
        let field = |k: &str| fragment.split('&').filter_map(|kv| kv.split_once('=')).find(|(key, _)| *key == k).map(|(_, v)| v);
        // Up to 1.3.7 a code had no version, and `k` held its 256-bit invite in hex.
        if field("v").is_none() && field("k").is_some_and(|k| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err(PairingRefused::Older);
        }
        let version: u32 = field("v").and_then(|v| v.parse().ok()).ok_or(NotACode)?;
        if version > GROUP_CODE || version == GROUP_CODE && field("g").is_none() {
            return Err(PairingRefused::Newer);
        }
        let text_of = |k| field(k).and_then(unb64).and_then(|b| String::from_utf8(b).ok());
        let server = text_of("s").filter(|s| crate::wire::server_url(s).is_some()).ok_or(NotACode)?;
        let plays = match field("p") {
            Some("s") => Plays::Servers,
            Some("a") => Plays::ServersAndPlugins,
            _ => return Err(NotACode),
        };
        let group = match (field("g").map(str::parse), field("t")) {
            (None, None) => None,
            (Some(Ok(others)), Some(tag)) => Some((others, tag.to_string())),
            _ => return Err(NotACode),
        };
        if version < GROUP_CODE && group.as_ref().is_some_and(|(others, _)| *others > 0) {
            return Err(PairingRefused::Older);
        }
        Ok(Code {
            can_merge: field("m") == Some("1"),
            server,
            meeting: field("r").and_then(RoomName::parse).ok_or(NotACode)?,
            lock: field("l").and_then(LockKey::from_text).ok_or(NotACode)?,
            name: text_of("n").filter(|n| !n.trim().is_empty()).ok_or(NotACode)?,
            kind: KINDS.iter().find(|(_, text)| field("k") == Some(text)).map(|(k, _)| *k).unwrap_or_default(),
            plays,
            expires_ms: field("e").and_then(|e| e.parse().ok()).ok_or(NotACode)?,
            group,
        })
    }
}

/// Whether `text` is a pairing link, whatever [`Code::parse`] makes of it.
pub(crate) fn is_link(text: &str) -> bool {
    text.trim().starts_with(LINK)
}

/// The name and kind of the device whose code `text` is; None when it is no code.
pub(crate) fn code_of(text: &str) -> Option<(String, DeviceKind)> {
    Code::parse(text).ok().map(|c| (c.name, c.kind))
}

/// What a welcome may take of the server's 64 KiB frame, with room for the frame's head.
const WELCOME_BYTES: usize = 60 * 1024;

/// The group's key and what goes with it.
#[derive(Serialize, Deserialize)]
struct Welcome {
    #[serde(default)]
    pins: BTreeMap<String, String>,
    v: u32,
    /// The new device's id in the group: the device that let it in knows it already, so its hello is no
    /// news there.
    device: String,
    key: String,
    #[serde(deserialize_with = "crate::group::relay_address")]
    server: String,
    keep: KeepCopy,
    /// The group's devices the sending device knows, itself among them: none is news to the new device.
    #[serde(default)]
    seen: Vec<Seen>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    names: Names,
    /// The sending device's profiles, so the new one shares their sync identities from the start: devices
    /// paired without the server control each other at once.
    #[serde(default)]
    profiles: Changes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    destination: Option<Destination>,
    /// The auth key of the group's server, when it is private.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auth: Option<String>,
}

/// The device with the profiles: its one-time key and its name, as revealed.
#[derive(Serialize, Deserialize)]
struct Revealed {
    #[serde(default)]
    merge: bool,
    key: String,
    name: String,
}

/// What the two devices of a pairing say to each other.
#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
enum Meet {
    /// An unpaired scanner offers its own lock in the same meeting.
    Request { link: String },
    Commit { hash: String },
    Nonce { nonce: String },
    /// A [`Revealed`], sealed to the new device's lock.
    Reveal { sealed: String },
    /// The new device's yes, sealed from its lock to the revealed key.
    Accept { sealed: String },
    /// A [`Welcome`], sealed from the revealed key to the new device's lock.
    Welcome { sealed: String },
}

impl Meet {
    fn bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a pairing message serializes")
    }

    fn read(payload: &[u8]) -> Option<Meet> {
        serde_json::from_slice(payload).ok()
    }
}

/// What both sides of one pairing know once the key is revealed.
struct Handshake {
    meeting: RoomName,
    lock: LockKey,
    new_name: String,
    key: LockKey,
    name: String,
    nonce: [u8; 32],
}

impl Handshake {
    /// The context a step's seal opens only in.
    fn info(&self, step: &str) -> Vec<u8> {
        digest(&[b"nori pairing", step.as_bytes(), self.meeting.as_str().as_bytes(), self.lock.bytes(), self.key.bytes(), &self.nonce]).to_vec()
    }

    fn words(&self) -> Vec<String> {
        crate::words::words(&digest(&[b"nori pairing words", self.meeting.as_str().as_bytes(), self.lock.bytes(), self.new_name.as_bytes(), self.key.bytes(), self.name.as_bytes(), &self.nonce]))
    }
}

/// What the device with the profiles commits to: its key and name, in this meeting.
fn commitment(meeting: &RoomName, key: &LockKey, name: &str) -> [u8; 32] {
    digest(&[b"nori pairing commit", meeting.as_str().as_bytes(), key.bytes(), name.as_bytes()])
}

/// The reveal's context: before it, the new device knows no key but its own.
fn reveal_info(meeting: &RoomName, lock: &LockKey, nonce: &[u8; 32]) -> Vec<u8> {
    digest(&[b"nori pairing reveal", meeting.as_str().as_bytes(), lock.bytes(), nonce]).to_vec()
}

/// What a step of pairing on the new device came to.
pub enum JoinStep {
    /// The scanner is new. This device keeps its group and admits the scanner.
    Admit(Box<Admitting>),
    /// Show this code: `link` is also the QR code's text, `short` the code to type beside it, once the
    /// device waits for it on the server. It comes again whenever the short code changes.
    Code { link: String, short: Option<String> },
    /// Ask "Join `name`'s devices?" with the three words; [`Joining::accept`] follows a yes.
    Confirm { name: String, words: Vec<String> },
    /// The key arrived: the device is in the group ([`Welcomed::join`]).
    Paired(Welcomed),
    /// [`PairingRefused::Tampered`] and [`PairingRefused::Spent`] leave the device waiting; the rest end
    /// this pairing.
    Refused(PairingRefused),
}

/// Where the new device's meeting with a device that took its code stands.
enum Met {
    Waiting,
    /// `from` committed to its key with `hash`, and was sent `nonce`.
    Committed { from: Member, hash: [u8; 32], nonce: [u8; 32] },
    /// `from` revealed its key: the user is asked, and `accepted` once they said yes.
    Revealed { from: Member, shake: Handshake, accepted: bool },
    Paired,
    /// The other device left during the meeting.
    Ended,
}

/// The new device's side: it makes its lock, picks a meeting room, shows its code and waits there.
pub struct Joining {
    can_merge: bool,
    pub(crate) merge: bool,
    seed: GroupKey,
    lock: Lock,
    meeting: RoomName,
    server: String,
    name: String,
    kind: DeviceKind,
    plays: Plays,
    group: Option<(u32, String)>,
    /// This device's monotonic clock when it started.
    started: Duration,
    /// The Unix time, ms, less this device's monotonic clock: a code shown without the server dies by it.
    unix_offset_ms: i64,
    joined: bool,
    time_ms: Option<i64>,
    /// The link on screen, once shown.
    link: Option<String>,
    /// The short code to type, while one is offered.
    short: Option<Showing>,
    /// The short code on screen.
    short_shown: Option<String>,
    met: Met,
}

impl Joining {
    /// Starts pairing this device, `name` and what `here` says of it, into a group on `server` (the sync server setting's), waiting in
    /// a meeting room on `relay` when there is one, otherwise only for devices nearby. It leaves
    /// `previous`, the group it is in, once paired. `now` is this device's monotonic clock and `unix_ms`
    /// the Unix time at that moment.
    pub fn start(relay: Option<&dyn Relay>, mut server: String, name: String, here: &Here, previous: Option<&Session>, now: Duration, unix_ms: i64) -> Joining {
        nori_model::migrate_relay(&mut server);
        let lock = Lock::new();
        let group = previous.map(|s| (s.devices().len() as u32, s.key().tag(lock.key())));
        let unix_offset_ms = unix_ms - now.as_millis() as i64;
        let mut joining = Joining {
            can_merge: previous.is_some_and(|s| crate::auth::same_server(s.server(), &server)),
            merge: false,
            seed: GroupKey::new(),
            lock,
            meeting: RoomName::random(),
            server,
            name,
            kind: here.kind,
            plays: here.plays,
            group,
            started: now,
            unix_offset_ms,
            joined: false,
            time_ms: None,
            link: None,
            short: None,
            short_shown: None,
            met: Met::Waiting,
        };
        if let Some(relay) = relay {
            relay.join(&joining.meeting, RoomKind::Meeting);
            relay.ask_time(&joining.meeting);
            joining.short = Some(Showing::start(relay));
        }
        joining
    }

    /// What the server said, or a device nearby through the LAN door ([`crate::room::DIRECT`]); `now` is
    /// this device's monotonic clock.
    pub fn heard(&mut self, relay: &dyn Relay, heard: Heard, now: Duration) -> Option<JoinStep> {
        if self.short.as_ref().is_some_and(|s| s.room() == heard.room()) {
            let showing = self.short.take().expect("checked");
            self.short = showing.heard(relay, heard, self.link.as_deref());
            return self.short_changed();
        }
        let paired = matches!(self.met, Met::Paired);
        match heard {
            Heard::Joined { room, .. } if room == self.meeting => {
                self.joined = true;
                self.code(self.time_ms)
            }
            Heard::Time { room, ms, .. } if room == self.meeting && self.time_ms.is_none() => {
                self.time_ms = Some(ms);
                self.code(self.joined.then_some(ms))
            }
            Heard::Closed { room } if room == self.meeting && !paired => Some(JoinStep::Refused(PairingRefused::Expired)),
            // Without the server, devices nearby still reach it: the code shows by this device's clock. A
            // private server lets the other device wait for this one in vain, so the user is told instead.
            Heard::Refused { room, reason, .. } if room == self.meeting && matches!(self.met, Met::Waiting) && reason != Refusal::AuthKey => self.offline(now),
            Heard::Refused { room, reason, .. } if room == self.meeting && !paired => {
                relay.leave(&self.meeting);
                Some(JoinStep::Refused(PairingRefused::Server { reason }))
            }
            Heard::Left { room, member } if room == self.meeting && self.admitter() == Some(member) => {
                self.met = Met::Ended;
                relay.leave(&self.meeting);
                Some(JoinStep::Refused(PairingRefused::Gone))
            }
            Heard::Message { room, from, payload, .. } if room == self.meeting => self.message(relay, from, &payload, now),
            _ => None,
        }
    }

    /// The code by this device's clock, when it shows none yet: the server is off or out of reach.
    pub fn offline(&mut self, now: Duration) -> Option<JoinStep> {
        self.code(Some(self.unix_offset_ms + now.as_millis() as i64))
    }

    /// The code, once, from `time_ms`, the Unix time it is made at.
    fn code(&mut self, time_ms: Option<i64>) -> Option<JoinStep> {
        let time_ms = time_ms.filter(|_| self.link.is_none())?;
        let link = self.offer(&self.server, time_ms.saturating_add(CODE_MS));
        self.link = Some(link.clone());
        self.short_shown = self.short.as_ref().and_then(Showing::text);
        Some(JoinStep::Code { link, short: self.short_shown.clone() })
    }

    fn offer(&self, server: &str, expires_ms: i64) -> String {
        Code { can_merge: self.can_merge, server: server.into(), meeting: self.meeting.clone(), lock: self.lock.key().clone(), name: self.name.clone(), kind: self.kind, plays: self.plays, expires_ms, group: self.group.clone() }.link()
    }

    /// The code again when its short code changed on screen.
    fn short_changed(&mut self) -> Option<JoinStep> {
        let short = self.short.as_ref().and_then(Showing::text);
        let link = self.link.clone().filter(|_| short != self.short_shown && matches!(self.met, Met::Waiting | Met::Committed { .. }))?;
        self.short_shown = short.clone();
        Some(JoinStep::Code { link, short })
    }

    pub(crate) fn meeting(&self) -> &RoomName {
        &self.meeting
    }

    /// This device's name and the server it waits on, while no device took its code.
    pub(crate) fn waiting(&self) -> Option<(&str, &str)> {
        matches!(self.met, Met::Waiting).then_some((&self.name, &self.server))
    }

    pub(crate) fn asking(&self) -> bool {
        matches!(self.met, Met::Revealed { .. })
    }

    /// The device that committed to its key in this meeting.
    fn admitter(&self) -> Option<Member> {
        match self.met {
            Met::Committed { from, .. } | Met::Revealed { from, .. } => Some(from),
            _ => None,
        }
    }

    fn message(&mut self, relay: &dyn Relay, from: Member, payload: &[u8], now: Duration) -> Option<JoinStep> {
        let Some(meet) = Meet::read(payload) else { return Some(JoinStep::Refused(PairingRefused::Tampered)) };
        // A second device that took the code, through the server or nearby, is not heard.
        if self.admitter().is_some_and(|a| a != from) {
            return None;
        }
        match (meet, &self.met) {
            (Meet::Request { link }, Met::Waiting) if self.group.is_some() => {
                let Ok(admitting) = Admitting::read(&link, self.name.clone(), None) else { return None };
                let code = &admitting.code;
                if code.meeting != self.meeting || code.server != self.server || code.group.is_some() {
                    return None;
                }
                if let Some(short) = self.short.take() {
                    relay.leave(short.room());
                }
                self.met = Met::Ended;
                // Both are already present in this meeting. Keep its original deadline.
                Some(JoinStep::Admit(Box::new(admitting)))
            }
            (Meet::Commit { hash }, Met::Waiting) => {
                let Some(hash) = crate::keys::bytes32(&hash) else { return Some(JoinStep::Refused(PairingRefused::Tampered)) };
                let nonce = random();
                relay.send(&self.meeting, To::Member(from), Meet::Nonce { nonce: b64(&nonce) }.bytes());
                self.met = Met::Committed { from, hash, nonce };
                None
            }
            (Meet::Reveal { sealed }, Met::Committed { hash, nonce, .. }) => {
                let (hash, nonce) = (*hash, *nonce);
                let revealed = unb64(&sealed).and_then(|s| self.lock.open(&s, &reveal_info(&self.meeting, self.lock.key(), &nonce), None)).and_then(|p| serde_json::from_slice::<Revealed>(&p).ok());
                let revealed = revealed.and_then(|r| Some((LockKey::from_text(&r.key)?, r))).filter(|(k, r)| commitment(&self.meeting, k, &r.name) == hash);
                let Some((key, revealed)) = revealed else {
                    self.met = Met::Waiting;
                    return Some(JoinStep::Refused(PairingRefused::Tampered));
                };
                if revealed.merge && !self.can_merge {
                    return Some(JoinStep::Refused(PairingRefused::Gone));
                }
                self.merge = revealed.merge;
                let shake = Handshake { meeting: self.meeting.clone(), lock: self.lock.key().clone(), new_name: self.name.clone(), key, name: revealed.name, nonce };
                let step = JoinStep::Confirm { name: shake.name.clone(), words: shake.words() };
                // A device took the code: no other is let in, so none needs a short code.
                if let Some(short) = self.short.take() {
                    relay.leave(short.room());
                }
                self.met = Met::Revealed { from, shake, accepted: false };
                Some(step)
            }
            (Meet::Welcome { sealed }, Met::Revealed { shake, accepted: true, .. }) => {
                if now.saturating_sub(self.started) > Duration::from_millis(CODE_MS as u64) {
                    self.met = Met::Ended;
                    relay.leave(&self.meeting);
                    return Some(JoinStep::Refused(PairingRefused::Expired));
                }
                let welcome = unb64(&sealed).and_then(|s| self.lock.open(&s, &shake.info("welcome"), Some(&shake.key))).and_then(|p| serde_json::from_slice::<Welcome>(&p).ok());
                let Some(welcome) = welcome else { return Some(JoinStep::Refused(PairingRefused::Tampered)) };
                if welcome.v > VERSION {
                    return Some(JoinStep::Refused(PairingRefused::Newer));
                }
                let Some(key) = GroupKey::from_text(&welcome.key) else { return Some(JoinStep::Refused(PairingRefused::Tampered)) };
                self.met = Met::Paired;
                relay.leave(&self.meeting);
                let group = Group {
                    departed: Default::default(),
                    seed: self.seed.clone(),
                    pins: welcome.pins,
                    key,
                    server: welcome.server,
                    device: welcome.device,
                    name: self.name.clone(),
                    seen: welcome.seen,
                    names: welcome.names,
                    keep: welcome.keep,
                    unpaired_by: None,
                };
                let auth = welcome.auth.as_deref().and_then(AuthKey::parse);
                Some(JoinStep::Paired(Welcomed { group: Box::new(group), profiles: welcome.profiles, destination: welcome.destination, auth }))
            }
            (Meet::Welcome { .. }, Met::Paired) => Some(JoinStep::Refused(PairingRefused::Spent)),
            (Meet::Welcome { .. }, _) => Some(JoinStep::Refused(PairingRefused::Tampered)),
            _ => None,
        }
    }

    /// The user said yes to joining: the other device hears it, and sends the key once its user said
    /// yes too. False when there is nothing to say yes to.
    pub fn accept(&mut self, relay: &dyn Relay) -> bool {
        let Met::Revealed { from, shake, accepted: accepted @ false } = &mut self.met else {
            return false;
        };
        let lock = self.seed.device_lock();
        let yes: &[u8] = if self.merge { b"merge groups" } else { lock.key().bytes() };
        let Some(sealed) = shake.key.seal(yes, &shake.info("accept"), Some(&self.lock)) else {
            return false;
        };
        relay.send(&self.meeting, To::Member(*from), Meet::Accept { sealed: b64(&sealed) }.bytes());
        *accepted = true;
        true
    }
}

/// A new device's way into its group.
pub struct Welcomed {
    group: Box<Group>,
    profiles: Changes,
    destination: Option<Destination>,
    auth: Option<AuthKey>,
}

impl Welcomed {
    /// This device's way into the group with `key` on `server`, found by the server's auth key (home.rs), as
    /// `name`: what the group's kept copy says stands in for the device that would have let it in.
    pub(crate) fn found(key: GroupKey, copied: Option<Copied>, server: String, name: String) -> Welcomed {
        let Copied { profiles, keep, pins, seen, names, departed } = copied.unwrap_or_default();
        let group = Group { departed, seed: GroupKey::new(), pins, key, server, device: new_device_id(), name, seen, names, keep, unpaired_by: None };
        Welcomed { group: Box::new(group), profiles, destination: None, auth: None }
    }

    pub(crate) fn into_destination(self) -> Option<(Box<Group>, Destination)> {
        Some((self.group, self.destination?))
    }

    /// The auth key of the group's server, that server, and this device's name.
    pub(crate) fn auth(&self) -> Option<(&AuthKey, &str, &str)> {
        Some((self.auth.as_ref()?, &self.group.server, &self.group.name))
    }

    /// The device's session in its new group, kept in `store`; it leaves `previous`, telling that
    /// group's devices through `relay`, and keeps its profiles' sync. It takes the profiles of the device
    /// that let it in into `servers`, the profiles here, which it returns when they changed. The client
    /// connects the session.
    pub fn join(self, previous: Option<(Session, &dyn Relay)>, store: Arc<Settings>, servers: &[SavedServer], here: &Here, now_ms: i64) -> (Session, Option<Vec<SavedServer>>) {
        let (session, out) = self.join_profiles(previous, store, Profiles::Listed(servers), here, now_ms).expect("the caller supplied its profiles");
        (session, out.servers)
    }

    pub(crate) fn join_profiles(self, previous: Option<(Session, &dyn Relay)>, store: Arc<Settings>, servers: Profiles<'_>, here: &Here, now_ms: i64) -> Option<(Session, Outcome)> {
        // A device already renamed keeps its name in the group it goes to: its code showed that one.
        let (book, renamed) = match previous {
            Some((session, relay)) => {
                let Kept { group, book, .. } = session.leave(relay, now_ms);
                let chosen = group.chosen(&group.device).map(str::to_string);
                (book, chosen.map(|chosen| (group.name, chosen)))
            }
            None => (Kept::previous_book(&store), None),
        };
        let mut out = Outcome::default();
        book.keep_pictures(&self.profiles.profiles);
        let mut book = servers.edit(&mut out, |current| {
            let mut list = current.to_vec();
            let mut book = book.rejoining(&mut list);
            book.welcomed(self.profiles, &mut list, here, &self.group.device, now_ms);
            let edited = (list != current).then(|| crate::session::Edited { servers: list, replaced: book.took_place() });
            (book, edited)
        })?;
        let mut group = *self.group;
        // Back in a group it left: this device is its member again, and says itself that its old id is gone.
        for before in crate::parting::before(&store, &group.key) {
            group.seen.retain(|d| d.device != before);
            group.depart(&before);
        }
        group.names.values().for_each(|c| book.seen(&c.stamp));
        if let Some((own, name)) = renamed {
            group.name = own;
            group.names.insert(group.device.clone(), Chosen { name, stamp: book.next(&group.device) });
        }
        let session = Session::with(Kept { note_due: true, ..Kept::new(group, book) }, store, true);
        session.save_pairing();
        Some((session, out))
    }
}

/// What a step of pairing on the device with the profiles came to.
#[derive(Debug, Clone, PartialEq)]
pub enum AdmitStep {
    /// Ask the user this; [`Admitting::admit`] or [`Admitting::admit_first`] follows a yes, once the new
    /// device's user said yes too.
    Confirm(Confirmation),
    /// The new device's user said yes.
    Accepted,
    /// The key went to the new device, which the group now lists.
    Sent,
    /// Wait for this newly assigned device ID to reach the destination room.
    Merging(String),
    Refused(PairingRefused),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum AdmitState {
    /// In the meeting room, asking the server's time, to tell a dead code.
    Checking,
    /// Committed to this device's key, waiting for the new device's nonce.
    Committed,
    /// Waiting for the users.
    Asking,
    Done,
}

/// The side of the device with the profiles: it takes a code, meets the new device in its meeting room
/// or through its LAN door, waits there while both users confirm, and sends the key.
pub struct Admitting {
    pub(crate) merge: bool,
    /// The scanner's offer, sent only after checking presence and expiration.
    request: Option<Box<Joining>>,
    public: Option<String>,
    code: Code,
    /// This device's name, as the new device's question names it.
    name: String,
    lock: Lock,
    state: AdmitState,
    /// The new device is in the meeting room.
    present: bool,
    shake: Option<Handshake>,
    /// The new device's user said yes.
    accepted: bool,
    /// The auth key the new device gets with the group's, when the group's server is private.
    pub(crate) auth: Option<AuthKey>,
}

impl Admitting {
    /// Takes `text`, a scanned code, a pasted link or a nearby device's announcement, on this device,
    /// `name`; `own` is this device's group, whose name it is then.
    pub fn read(text: &str, name: String, own: Option<&Session>) -> Result<Admitting, PairingRefused> {
        let code = Code::parse(text)?;
        if let (Some(own), Some((_, tag))) = (own, &code.group) {
            if own.key().tag(&code.lock) == *tag {
                return Err(PairingRefused::AlreadyPaired);
            }
        }
        let name = own.map_or(name, Session::my_name);
        Ok(Admitting { merge: false, request: None, public: None, code, name, lock: Lock::new(), state: AdmitState::Checking, present: false, shake: None, accepted: false, auth: None })
    }

    pub(crate) fn scan(text: &str, name: String, own: Option<&Session>, here: &Here, at: Duration) -> Result<Self, PairingRefused> {
        let mut scanner = Self::read(text, name, own)?;
        let established = scanner.code.group.as_ref().is_some_and(|(others, _)| *others > 0);
        scanner.merge = scanner.code.can_merge && established && own.is_some_and(|s| !s.alone() && crate::auth::same_server(s.server(), scanner.server()));
        if (established || scanner.code.can_merge) && scanner.code.group.is_some() && own.is_none_or(|s| s.alone() && established) {
            let code = &scanner.code;
            let mut joining = Joining::start(None, code.server.clone(), scanner.name.clone(), here, None, at, 0);
            joining.meeting = code.meeting.clone();
            // Older peers compare this private reply to their code byte for byte. Echo the
            // original address here only. The meeting itself uses Admitting::server().
            joining.link = Some(joining.offer(&code.server, code.expires_ms));
            scanner.request = Some(Box::new(joining));
        }
        Ok(scanner)
    }

    pub(crate) fn requested(&mut self) -> Option<Box<Joining>> {
        if self.checking() { None } else { self.request.take() }
    }

    /// The server the meeting is on: the client connects a [`Relay`] there.
    pub fn server(&self) -> &str {
        nori_model::current_relay(&self.code.server)
    }

    /// The new device's name.
    pub fn name(&self) -> &str {
        &self.code.name
    }

    pub(crate) fn meeting(&self) -> &RoomName {
        &self.code.meeting
    }

    /// Still checking the code on the server: the meeting has not begun.
    pub(crate) fn checking(&self) -> bool {
        self.state == AdmitState::Checking
    }

    /// The new device's user said yes.
    pub fn accepted(&self) -> bool {
        self.accepted
    }

    /// The user is asked, or was: until then nothing but this device waits for the other one.
    pub(crate) fn asking(&self) -> bool {
        self.state == AdmitState::Asking
    }

    /// Joins the meeting room; [`Admitting::heard`] asks the server's time there and comes to what to
    /// confirm.
    pub fn check(&self, relay: &dyn Relay) {
        relay.join(&self.code.meeting, RoomKind::Meeting);
    }

    /// Meets the new device through its LAN door, whose answers come back as from
    /// [`crate::room::DIRECT`]. With no server's clock to read, the new device alone holds the code to its
    /// five minutes, by its own clock.
    pub fn meet_directly(&mut self, relay: &dyn Relay) {
        self.present = true;
        self.commit(relay, None);
    }

    /// Commits to this device's key, if the code is alive at `server_ms`, the server's time, and the new
    /// device waits.
    fn commit(&mut self, relay: &dyn Relay, server_ms: Option<i64>) -> Option<AdmitStep> {
        if server_ms.is_some_and(|ms| ms >= self.code.expires_ms) {
            return Some(self.end(relay, PairingRefused::Expired));
        }
        // The new device waits in its meeting room until its key comes: gone, the code was used or its
        // pairing stopped.
        if !self.present {
            return Some(self.end(relay, PairingRefused::Gone));
        }
        let message = match &self.request {
            Some(joining) => Meet::Request { link: joining.link.clone().expect("scanner made its offer") },
            None => Meet::Commit { hash: b64(&commitment(&self.code.meeting, self.lock.key(), &self.name)) },
        };
        relay.send(&self.code.meeting, To::Everyone, message.bytes());
        self.state = AdmitState::Committed;
        None
    }

    fn confirmation(&self, own: Option<&Session>, servers: &[SavedServer], words: Vec<String>) -> Confirmation {
        Confirmation {
            name: self.code.name.clone(),
            profiles: servers.iter().filter(|s| !s.sync_off && !guest(s)).count() as u32,
            // A device alone in its group leaves nobody: there is nothing to say.
            leaves: self.code.group.as_ref().map(|(others, _)| *others).filter(|others| *others > 0),
            words,
            asks_keep_copy: own.is_none(),
        }
    }

    /// Ends this pairing with `refused`, leaving the meeting room.
    fn end(&mut self, relay: &dyn Relay, refused: PairingRefused) -> AdmitStep {
        self.state = AdmitState::Done;
        relay.leave(&self.code.meeting);
        AdmitStep::Refused(refused)
    }

    /// What the server or the new device's door said; `own` and `servers` are this device's group and
    /// profiles.
    pub fn heard(&mut self, relay: &dyn Relay, heard: Heard, own: Option<&Session>, servers: &[SavedServer]) -> Option<AdmitStep> {
        let meeting = &self.code.meeting;
        if self.state == AdmitState::Done {
            return None;
        }
        match heard {
            // Asked again on every connection: one that dropped took the last question's answer with it.
            Heard::Joined { room, members, .. } if room == *meeting => {
                self.present = !members.is_empty();
                if self.state == AdmitState::Checking {
                    relay.ask_time(&self.code.meeting);
                }
                None
            }
            Heard::Arrived { room, .. } if room == *meeting => {
                self.present = true;
                None
            }
            Heard::Left { room, .. } if room == *meeting => {
                self.present = false;
                (self.state != AdmitState::Checking).then(|| self.end(relay, PairingRefused::Gone))
            }
            Heard::Time { room, ms, .. } if room == *meeting && self.state == AdmitState::Checking => self.commit(relay, Some(ms)),
            Heard::Message { room, payload, .. } if room == *meeting => self.message(relay, &payload, own, servers),
            Heard::Closed { room } if room == *meeting => {
                self.state = AdmitState::Done;
                Some(AdmitStep::Refused(PairingRefused::Expired))
            }
            Heard::Refused { room, reason, .. } if room == *meeting => Some(self.end(relay, PairingRefused::Server { reason })),
            _ => None,
        }
    }

    fn message(&mut self, relay: &dyn Relay, payload: &[u8], own: Option<&Session>, servers: &[SavedServer]) -> Option<AdmitStep> {
        match (Meet::read(payload)?, self.state) {
            (Meet::Nonce { nonce }, AdmitState::Committed) => {
                let nonce = crate::keys::bytes32(&nonce)?;
                let revealed = serde_json::to_vec(&Revealed { merge: self.merge, key: self.lock.key().text(), name: self.name.clone() }).expect("a reveal serializes");
                // A lock no key seals to (a low-order point) was never a new device's.
                let Some(sealed) = self.code.lock.seal(&revealed, &reveal_info(&self.code.meeting, &self.code.lock, &nonce), None) else {
                    return Some(self.end(relay, PairingRefused::NotACode));
                };
                relay.send(&self.code.meeting, To::Everyone, Meet::Reveal { sealed: b64(&sealed) }.bytes());
                let shake = Handshake { meeting: self.code.meeting.clone(), lock: self.code.lock.clone(), new_name: self.code.name.clone(), key: self.lock.key().clone(), name: self.name.clone(), nonce };
                let confirmation = self.confirmation(own, servers, shake.words());
                self.shake = Some(shake);
                self.state = AdmitState::Asking;
                Some(AdmitStep::Confirm(confirmation))
            }
            (Meet::Accept { sealed }, AdmitState::Asking) if !self.accepted => {
                let shake = self.shake.as_ref()?;
                let accept = unb64(&sealed).and_then(|s| self.lock.open(&s, &shake.info("accept"), Some(&shake.lock)))?;
                self.public = match (self.merge, accept.as_slice()) {
                    (true, b"merge groups") | (false, b"yes") => None,
                    (false, bytes) if bytes.len() == 32 => Some(b64(bytes)),
                    _ => return None,
                };
                self.accepted = true;
                Some(AdmitStep::Accepted)
            }
            _ => None,
        }
    }

    fn require_present(&mut self, relay: &dyn Relay) -> Result<(), PairingRefused> {
        if !self.present {
            self.end(relay, PairingRefused::Gone);
            return Err(PairingRefused::Gone);
        }
        Ok(())
    }

    /// Seal the welcome for the new device and return its assigned ID.
    fn send(&mut self, relay: &dyn Relay, kept: &Kept, kind: DeviceKind, now_ms: i64) -> Result<String, PairingRefused> {
        let group = &kept.group;
        self.require_present(relay)?;
        let shake = self.shake.as_ref().expect("asked after the reveal");
        let me = Seen { device: group.device.clone(), name: group.name.clone(), kind, last_ms: now_ms, online: false, own_name: String::new(), chosen_name: None };
        let seen = group.seen.iter().cloned().chain([me]).collect();
        let device = new_device_id();
        // A merge exchanges actual profiles only after the relay commits.
        let (profiles, destination, auth) = if self.merge {
            (Changes::default(), Some(kept.book.destination()), None)
        } else {
            (kept.book.state().with_pictures(0), None, self.auth.as_ref().map(AuthKey::text))
        };
        let mut welcome = Welcome { pins: group.roster(), v: VERSION, device: device.clone(), key: group.key.text(), server: group.server.clone(), keep: group.keep.clone(), seen, names: group.names.clone(), profiles, destination, auth };
        let seal = |welcome: &Welcome| {
            let plain = serde_json::to_vec(welcome).expect("a welcome serializes");
            let sealed = shake.lock.seal(&plain, &shake.info("welcome"), Some(&self.lock)).expect("the lock sealed the reveal");
            Meet::Welcome { sealed: b64(&sealed) }.bytes()
        };
        let mut said = seal(&welcome);
        // Profiles too large for one frame come through sync instead, as every picture does.
        if said.len() > WELCOME_BYTES {
            if self.merge { return Err(PairingRefused::Server { reason: Refusal::Limit }) }
            welcome.profiles = Changes::default();
            said = seal(&welcome);
        }
        relay.send(&self.code.meeting, To::Everyone, said);
        relay.leave(&self.code.meeting);
        self.state = AdmitState::Done;
        Ok(device)
    }

    /// Whether both users said yes: the key may go.
    fn ready(&self) -> bool {
        self.state == AdmitState::Asking && self.accepted
    }

    /// Both users confirmed: `own`'s key goes to the new device, which `own` then lists.
    /// [`AdmitStep::Sent`], or [`PairingRefused::Gone`] when it left the meeting; None before both said
    /// yes.
    pub fn admit(&mut self, relay: &dyn Relay, own: &mut Session, servers: &[SavedServer], here: &Here, now_ms: i64) -> Option<AdmitStep> {
        if !self.ready() {
            return None;
        }
        let kept = own.for_pairing(servers, here, now_ms);
        Some(match self.send(relay, kept, here.kind, now_ms) {
            Ok(device) => {
                // Merging devices announce their new IDs once the relay commits the
                // handoff. No temporary member belongs in the roster.
                if self.merge {
                    return Some(AdmitStep::Merging(device));
                }
                own.admitted(&device, &self.code.name, self.code.kind, self.public.as_deref(), now_ms);
                AdmitStep::Sent
            }
            Err(refused) => AdmitStep::Refused(refused),
        })
    }

    /// The server a group made with this pairing meets on: the one the user picked on this device, which asks
    /// about it, else the one the code names. A new device names nori's until its user says otherwise.
    pub(crate) fn group_server(&self, store: &Settings) -> String {
        store.with_prefs(|p| p.sync_server.clone()).flatten().filter(|s| crate::wire::server_url(s).is_some()).unwrap_or_else(|| self.server().to_string())
    }

    /// Both users confirmed the group's first pairing: this device makes the group ([`Admitting::group_server`]),
    /// keeping a copy there when `keep_copy`, and sends its key. The session is the client's to keep and
    /// connect; no group is made when the new device left the meeting ([`PairingRefused::Gone`]) or did
    /// not say yes. Like [`Welcomed::join`], it returns any changes to the profiles here.
    pub fn admit_first(&mut self, relay: &dyn Relay, keep_copy: bool, store: Arc<Settings>, servers: &[SavedServer], here: &Here, now_ms: i64) -> Result<(Session, Option<Vec<SavedServer>>), PairingRefused> {
        let (session, out) = self.start_group(relay, keep_copy, store, Profiles::Listed(servers), here, now_ms)?;
        Ok((session, out.servers))
    }

    pub(crate) fn start_group(&mut self, relay: &dyn Relay, keep_copy: bool, store: Arc<Settings>, servers: Profiles<'_>, here: &Here, now_ms: i64) -> Result<(Session, Outcome), PairingRefused> {
        if !self.ready() {
            return Err(PairingRefused::Gone);
        }
        // Do not restore group membership on a pairing that cannot complete.
        self.require_present(relay)?;
        let (mut kept, out) = alone(GroupKey::new(), self.group_server(&store), self.name.clone(), keep_copy, &store, servers, here, now_ms).ok_or(PairingRefused::SyncOff)?;
        let new = self.send(relay, &kept, here.kind, now_ms)?;
        let group = &mut kept.group;
        if let Some(public) = &self.public {
            group.pin(&new, public);
        }
        group.saw(&new, &self.code.name, self.code.kind, now_ms);
        let session = Session::with(kept, store, false);
        session.save_pairing();
        Ok((session, out))
    }
}

/// A new group on `server` with `key`, of this device, `name`, alone: with `servers`' profiles, which
/// `out` returns as they changed. None when the settings are closed.
#[allow(clippy::too_many_arguments, reason = "all of a group that starts")]
pub(crate) fn alone(key: GroupKey, server: String, name: String, keep_copy: bool, store: &Settings, servers: Profiles<'_>, here: &Here, now_ms: i64) -> Option<(Kept, Outcome)> {
    let device = new_device_id();
    let previous = Kept::previous_book(store);
    let mut out = Outcome::default();
    let (book, keep) = servers.edit(&mut out, |current| {
        let mut list = current.to_vec();
        let mut book = previous.rejoining(&mut list);
        let keep = KeepCopy { on: keep_copy, stamp: book.next(&device), replaces: None };
        book.notice(&list, here, &device, now_ms);
        ((book, keep), (list != current).then(|| list.into()))
    })?;
    let group = Group { departed: Default::default(), seed: GroupKey::new(), pins: BTreeMap::new(), key, server, device, name, seen: Vec::new(), names: Names::new(), keep, unpaired_by: None };
    Some((Kept::new(group, book), out))
}

#[cfg(test)]
mod tests;
