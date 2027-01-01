//! A device's life with its sync server, for every client: the paired device's session in its group's
//! room, pairing a new device on either side, and when the device is connected (presence.rs). The client
//! hands in its WebSockets ([`Sockets`]), what its sockets hear, whether nori is open and playing, and
//! the audio's wake-ups; it gets back what sync did ([`SyncClient`]). Profiles sync brings are kept in
//! the settings at once, as a form keeps them, and the client is told what to open again.
//!
//! Nothing runs on a device that is not paired, or has sync off: no executor, no socket, no timer. One that
//! was given a private server's auth key runs until it has found its group with it (home.rs). While
//! it runs, one task sleeps until the next thing due: a reconnect, a keep-alive on a computer or a phone
//! in the foreground, a paused phone letting go. Music playing with the screen off arms none of them.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use futures_util::future::{select, Either};
use nori_settings::settings::{SavedServer, StoredPrefs};
use nori_settings::settings_store::Settings;
use nori_tasks::{Notify, Tasks};

use crate::auth;
use crate::book::MergeOffer;
use crate::group::{paired, ResetNotice, Seen};
use crate::home::{Found, Home, Look};
use crate::link::{Ended, Link, Received, RoomState, SocketId, Sockets};
use crate::pairing::{alone, AdmitStep, Admitting, Came, Confirmation, JoinStep, Joining, PairingRefused, Welcomed};
use crate::room::{Direct, DIRECT};
use crate::parting::{self, Parting, Then};
use crate::presence::{Pings, Presence, Reach};
use crate::profile::{Here, NeededPlugin, SignInCheck};
use crate::jam::{JamHeard, JamRoom};
use crate::keys::{AuthKey, GroupKey, RoomName};
use crate::nearby::{self, Doors, Nearby, NearbyAnnouncement, NearbyDevice, NearbyJam, NearbyService, NearbyTxt};
use crate::room::{Heard, Refusal, Relay, RoomKind};
use crate::session::{Edited, Elsewhere, LanTargets, Login, Open, Outcome, Profiles, RemoteHeard, Session, SyncEvent};
use crate::short::{Seeking, ShortCode, Sought};

/// What a client does with what sync brings. Notifications come on any thread, after sync
/// releases its state, so they may call back.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait SyncClient: Send + Sync {
    /// The profiles this device plays, whose sign-ins it lets go, and its installed plugins.
    /// This query also runs while sync holds its state and must not call back into sync.
    fn here(&self) -> Here;
    /// Sync changed the saved profiles, which the settings now keep: the plugins they need may have
    /// changed too ([`Syncing::needed_plugins`]).
    fn profiles(&self, synced: ProfilesSynced);
    fn event(&self, event: SyncEvent);
    /// [`Syncing::state`], [`Syncing::pairing`] or [`Syncing::devices`] changed (a device came, went, or
    /// came online or left).
    fn changed(&self);
}

/// Remote control of the profile open on this device (the core's remote), in its group's room. Calls
/// come on any thread, in order, never while sync holds its state, so they may call back.
pub trait RemoteRoom: Send + Sync {
    /// Where the device stands in its group's room for the profile.
    fn in_room(&self, now: InRoom);
    /// [`Syncing::lan_secret`] changed for the profile.
    fn keyed(&self);
    /// The group clock became available or a faster exchange improved it.
    fn clock_changed(&self);
    /// Profiles changed. Exchange them with the indicated LAN peers ([`Syncing::direct_hello`]).
    fn changed(&self, targets: LanTargets);
    /// Device `device` proved it is live. Publish the playback state it missed during setup.
    fn ready(&self, device: String);
    /// Device `device` (its group id) with the same synced profile open said `message`.
    fn heard(&self, device: String, message: serde_json::Value);
    /// The same of device `device` with another synced profile open, `profile` (its id here): what it asks
    /// of a library this device holds.
    fn asked(&self, _profile: String, _device: String, _message: serde_json::Value) {}
    /// Device `device`'s connection to the room ended. It may be back in a moment: a reconnect takes
    /// a second or two.
    fn left(&self, device: String);
    /// Device `device` left the group itself: it is not coming back.
    fn gone(&self, device: String) {
        self.left(device);
    }
    /// A device of the group opened another profile for remote control, or none: those with this
    /// profile and another open ([`Syncing::remote_elsewhere`]) may have changed.
    fn elsewhere(&self);
}

/// Where a device stands in its group's room, as remote control is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InRoom {
    /// In the room afresh. With no peers ready, each will get its own greeting
    /// through [`RemoteRoom::ready`] after completing its introduction.
    Entered { peers_ready: bool },
    /// Still in it, but the profile's sync identity changed (two profiles found to be one): the
    /// devices heard stay, and they hear this one again once they changed too.
    Renamed,
    /// Out of it: what was heard there is gone.
    Left,
    /// Its connection dropped and comes back by itself: the devices heard may be there again in a
    /// moment, and [`InRoom::Entered`] follows when they can be.
    Dropped,
}

/// A 20 ms round trip puts the controller's playhead within about 10 ms even if the whole
/// delay is one way. Listening along in a jam uses a separate clock.
const FAST_CLOCK_US: i64 = 20_000;

/// A sample of the server's clock this old is taken again the next time the group's room is used.
const OLD_CLOCK_US: i64 = 600_000_000;

/// How the server's clock stands to the executor's, as one answer of it told.
#[derive(Clone, Copy)]
struct ServerClock {
    /// The server's clock less the executor's, µs.
    offset: i64,
    rtt_us: i64,
    /// When the answer came, on the executor's clock.
    at: i64,
    /// When the server was last asked again.
    asked: i64,
}

impl ServerClock {
    /// How far off the offset may be at `now`, µs: the answer's way back may have taken any part of the
    /// way there and back, and two clocks drift apart by up to 0.05 ms a second.
    fn unsure_us(&self, now: i64) -> i64 {
        self.rtt_us / 2 + (now - self.at) / 20_000
    }

    fn old(&self, now: i64) -> bool {
        now - self.at > OLD_CLOCK_US
    }

    /// Whether the server is asked again now, which counts as asked: once for each [`OLD_CLOCK_US`],
    /// though the answer be slower than what is known.
    fn asks(&mut self, now: i64) -> bool {
        let due = now - self.at.max(self.asked) > OLD_CLOCK_US;
        if due {
            self.asked = now;
        }
        due
    }
}

/// The remote attached, the profile it is for, and what it was last told.
struct Attached {
    playing: bool,
    /// The profile's id on this device.
    local: String,
    room: Arc<dyn RemoteRoom>,
    /// Who the remote says it is, for the group's devices with another profile open.
    card: serde_json::Value,
    /// The profile's sync identity and the group room it is in, while the room is open.
    in_room: Option<(String, RoomName)>,
    /// The sync identity it was in the room with before it left: its last word still goes as it.
    left_as: Option<String>,
    lan_secret: Option<String>,
}

/// What remote control is told.
enum ToRemote {
    Ready(String),
    InRoom(InRoom),
    Keyed,
    Clock,
    Changed(LanTargets),
    Heard { device: String, message: serde_json::Value },
    Asked { profile: String, device: String, message: serde_json::Value },
    Left { device: String },
    Gone { device: String },
    Elsewhere,
}

/// What a change sync brought means for the client.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ProfilesSynced {
    /// Profiles removed here: their rows in the database go, as on removing one by hand.
    pub removed: Vec<String>,
    pub active: ActiveProfile,
}

/// What became of the profile in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ActiveProfile {
    Same,
    /// Changed: its connection reads it again.
    Edited,
    /// Another one is in use now, or none (the one in use was removed, or the first one came).
    Switched,
}

/// `servers`, as sync left them, kept in `prefs`: the profile in use stays if it is there, otherwise the
/// first one left is. `replaced` names the profiles a merge dropped, each with the one in its place. A
/// visitor's profile goes once there is a saved one.
pub(crate) fn synced(prefs: &StoredPrefs, mut servers: Vec<SavedServer>, replaced: &[(String, String)]) -> (StoredPrefs, ProfilesSynced) {
    let visitor = |s: &SavedServer| nori_remote::is_visitor_key(&s.api_key);
    if !servers.iter().all(visitor) {
        servers.retain(|s| !visitor(s));
    }
    // Only a deletion authorizes clients to erase rows and files.
    let removed = prefs.servers.iter().filter(|s| !servers.iter().any(|n| n.id == s.id)
        && !replaced.iter().any(|(old, _)| old == &s.id)).map(|s| s.id.clone()).collect();
    // The profile in use, or what several merges in a row made of it.
    let in_use = replaced.iter().fold(&prefs.active_server_id, |id, (dropped, kept)| if dropped == id { kept } else { id });
    let kept = servers.iter().any(|s| s.id == *in_use);
    let active_server_id = if kept { in_use.clone() } else { servers.first().map(|s| s.id.clone()).unwrap_or_default() };
    let after = StoredPrefs { servers, active_server_id, ..prefs.clone() };
    // An open group also holds its members' connections, including their sign-ins.
    let unchanged = |id: &String| prefs.servers.iter().find(|s| s.id == *id) == after.servers.iter().find(|s| s.id == *id);
    let active = match (prefs.active_server(), after.active_server()) {
        (Some(b), Some(a)) if b == a && (!a.is_group() || a.members.iter().all(unchanged)) => ActiveProfile::Same,
        (Some(b), Some(a)) if b.id == a.id => ActiveProfile::Edited,
        (None, None) => ActiveProfile::Same,
        _ => ActiveProfile::Switched,
    };
    (after, ProfilesSynced { removed, active })
}

/// Whether what was typed for the user's own sync server reads: its address, and its auth key. What doesn't
/// changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ServerTyped {
    pub address: bool,
    pub key: bool,
}

/// The sync server a screen shows this device on.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ServerInUse {
    /// The address of a server of the user's own; None for nori's.
    pub own: Option<String>,
    /// The group's other devices meet there: it stays until this one is unpaired.
    pub fixed: bool,
}

/// Where this device's sync stands, for a client to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SyncState {
    /// Sync is off or the device is not paired: nothing runs.
    Idle,
    Connecting,
    Connected,
    /// The connection dropped or could not be made; tries again at `retry_ms` (Unix ms).
    Offline { retry_ms: i64 },
    /// The server refused; tries again at `retry_ms` (Unix ms).
    Refused { refused: Refusal, retry_ms: i64 },
    /// Refused until nori starts again: a protocol version the server does not speak, or a bug.
    Stopped { refused: Refusal },
    /// Let go: paused in the background for a while. It connects again when nori is opened or plays.
    Resting,
}

/// Where pairing stands, for its screen.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PairingView {
    /// No pairing.
    Idle,
    /// Reaching the server.
    Starting,
    /// The new device shows this code; `link` is also the QR code's text, and `short` the code to type
    /// instead, while the device waits for it on the server.
    Code { link: String, short: Option<String> },
    /// Ask the user on the new device: "Join `name`'s devices?", with the three words to compare;
    /// [`Syncing::pair_join`] follows a yes.
    Join { name: String, words: Vec<String> },
    /// All installations in both groups will share synced profiles and sign-ins. Each
    /// device must approve this exact prompt with [`Syncing::pair_merge`].
    Merge { name: String, words: Vec<String>, side: PairSide },
    /// Ask the user this on the device with the profiles; [`Syncing::pair_confirm`] follows a yes.
    Confirm { confirmation: Confirmation },
    /// This side said yes; waiting for the user of the other device, `name`.
    Waiting { name: String, side: PairSide },
    /// Both devices approved. Closing now only dismisses the progress screen.
    Merging { side: PairSide },
    /// The new device is in the group.
    Paired,
    /// The key went to the new device.
    Sent,
    Refused { reason: PairingRefused },
}

/// Which side of a pairing a pairing screen takes: the new device shows its code, the device with the
/// profiles takes another's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PairSide {
    Show,
    Take,
}

/// The side a pairing screen opens on while sync shows `view`, on a device `paired` or not with `profiles`
/// saved profiles: a pairing under way is taken up on its side; a device in a group with profiles to give
/// takes a code; any other shows its own.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn pair_side(view: PairingView, paired: bool, profiles: u32) -> PairSide {
    match view {
        PairingView::Code { .. } | PairingView::Join { .. } => PairSide::Show,
        PairingView::Confirm { .. } => PairSide::Take,
        PairingView::Waiting { side, .. } | PairingView::Merge { side, .. } | PairingView::Merging { side } => side,
        _ if paired && profiles > 0 => PairSide::Take,
        _ => PairSide::Show,
    }
}

enum GroupStart {
    JustPaired,
    Resume,
    BeforePlayer,
}

/// The paired device's session and its connection.
struct Paired {
    /// Startup precedes the first call on which the client can hear of a merge.
    resumed: Option<ProfilesSynced>,
    /// Last attempt with the open client's connections. Retry on reconnect, with no timer.
    asked_accounts: Option<i64>,
    /// Rejoin to learn whether a removal committed if the relay never answered it.
    removal_due: Option<i64>,
    session: Session,
    link: Link,
    /// Let go while paused in the background.
    resting: bool,
}

/// How long a removal waits for the relay's committed handoff before checking again.
const REMOVAL_WAIT_US: i64 = 15 * 1_000_000;

/// A pairing under way and its connection to the meeting's server, if any.
enum Pair {
    /// The relay must commit the handoff before the group changes locally.
    Merging { expires: i64, destination: RoomName },
    /// The scanner waits for the other device to appear under the ID from its welcome.
    Receiving { expires: i64, device: String },
    /// The new device: in the meeting room on the server unless sync is off, and for devices nearby
    /// through its pairing door, whose next answer `outbox` waits for.
    Joining { expires: i64, meet_by: i64, joining: Box<Joining>, via: Via },
    /// The device with the profiles; `approved` once its user said yes, with whether to keep a copy.
    /// `nearby` names the service and doors of a new device picked from the nearby list: met on the
    /// server while sync is on, and through its pairing door when sync is off or the server is out of
    /// reach. On the server the two must have met by `meet_by`.
    Admitting { expires: i64, meet_by: i64, admitting: Box<Admitting>, via: Via, approved: Option<bool>, nearby: Option<(String, Vec<String>)> },
    /// The device with the profiles, looking for the device that shows a typed code on the server; once
    /// found, it takes the link that device hands over, as `name`.
    Seeking { expires: i64, seeking: Seeking, link: Link, name: String },
}

/// How long a typed code waits for its device to answer.
const SEEK_US: i64 = 15_000_000;

/// How long a scanned or pasted code may take to come to a question for the user: the server, or a device
/// that still seems to wait but whose connection died, may never answer.
const MEET_US: i64 = 20_000_000;

/// The transport stays with the device even when the scanner joins the group.
enum Via {
    /// Showing the original code. Replies to the next LAN request wait in the outbox.
    Door { link: Option<Link>, outbox: Vec<Vec<u8>> },
    Server(Link),
    /// Through the pairing door, at `doors`, of the device the nearby list found as `service`. `asking`
    /// while a request is out; `poll_at` (the executor's clock) asks again while waiting for the new
    /// device's user.
    Nearby { service: String, doors: Vec<String>, asking: bool, poll_at: Option<i64> },
}

/// How often the device with the profiles asks a nearby new device's door whether its user said yes.
const NEARBY_POLL_US: i64 = 1_000_000;

impl Pair {
    fn expires(&self) -> i64 {
        match self {
            Self::Joining { expires, meet_by, joining, via: Via::Server(_), .. } if !joining.asking() => *expires.min(meet_by),
            Self::Admitting { expires, meet_by, admitting, via: Via::Server(_), .. } if !admitting.asking() => *expires.min(meet_by),
            Self::Joining { expires, .. } | Self::Admitting { expires, .. } | Self::Seeking { expires, .. } | Self::Merging { expires, .. } | Self::Receiving { expires, .. } => *expires,
        }
    }

    /// Why the pairing ends when it expires.
    fn expired(&self) -> PairingRefused {
        match self {
            // Nobody answered in the room, or the room was never reached.
            Self::Seeking { seeking, link, .. } => match link.room(seeking.room()) {
                Some(RoomState::Open) => seeking.unanswered(),
                _ => PairingRefused::Server { reason: Refusal::Unavailable },
            },
            Self::Joining { joining, via: Via::Server(link), .. } if !joining.asking() => match link.room(joining.meeting()) {
                Some(RoomState::Open) => PairingRefused::Gone,
                _ => PairingRefused::Server { reason: Refusal::Unavailable },
            },
            Self::Admitting { admitting, via: Via::Server(link), .. } if !admitting.asking() => match link.room(admitting.meeting()) {
                Some(RoomState::Open) => PairingRefused::Gone,
                _ => PairingRefused::Server { reason: Refusal::Unavailable },
            },
            Self::Merging { .. } | Self::Receiving { .. } => PairingRefused::MergeUnconfirmed,
            _ => PairingRefused::Expired,
        }
    }

    fn via_mut(&mut self) -> Option<&mut Via> {
        match self {
            Self::Joining { via, .. } | Self::Admitting { via, .. } => Some(via),
            Self::Seeking { .. } | Self::Merging { .. } | Self::Receiving { .. } => None,
        }
    }

    fn link(&self) -> Option<&Link> {
        let via = match self {
            Self::Joining { via, .. } | Self::Admitting { via, .. } => via,
            Self::Seeking { link, .. } => return Some(link),
            Self::Merging { .. } | Self::Receiving { .. } => return None,
        };
        match via {
            Via::Door { link, .. } => link.as_ref(),
            Via::Server(link) => Some(link),
            Via::Nearby { .. } => None,
        }
    }

    /// The scanner has checked the code and sent its own offer.
    fn requested(&mut self) {
        if let Self::Admitting { admitting, via, expires, meet_by, .. } = self {
            if let Some(joining) = admitting.requested() {
                let via = std::mem::replace(via, Via::Door { link: None, outbox: Vec::new() });
                *self = Self::Joining { expires: *expires, meet_by: *meet_by, joining, via };
            }
        }
    }
}

/// The jam this device hosts or is a guest in, and its connection to the jam's server.
struct InJam {
    link: Link,
    room: RoomName,
    jam: Arc<dyn JamRoom>,
    /// The host's device keeps its connection while paused in the background, for as long as a phone
    /// holds it, with keep-alives of its own.
    hosting: bool,
    /// Let go while paused in the background.
    resting: bool,
    /// The jam was told it is in the room.
    entered: bool,
    /// Earliest audio wake to pass to the host. This deadline never arms a timer.
    share_wake_us: i64,
}

/// A group this device left that is still to be told (parting.rs), and the connection for that.
struct Leaving {
    parting: Parting,
    /// None between tries.
    link: Option<Link>,
    /// While connected, when this try ends; else when the next starts.
    at: i64,
    failures: u32,
}

/// How long one try at telling a group left may take.
const LEAVING_US: i64 = 60 * 1_000_000;
/// The wait after one that failed, doubling up to the longest: its server may be gone for good.
const LEAVING_AGAIN_US: i64 = 10 * 60 * 1_000_000;
const LEAVING_AGAIN_MAX_US: i64 = 6 * 60 * 60 * 1_000_000;

impl Leaving {
    fn give_up(&mut self, now: i64) {
        if let Some(link) = self.link.take() {
            link.leave_all();
        }
        self.at = now + (LEAVING_AGAIN_US << self.failures.min(8)).min(LEAVING_AGAIN_MAX_US);
        self.failures += 1;
    }
}

/// Sync while it runs.
struct Running {
    tasks: Arc<dyn Tasks>,
    /// Unix µs less the executor's clock.
    unix_offset: i64,
    paired: Option<Paired>,
    pair: Option<Pair>,
    /// A pending confirmation cannot authorize sharing a different group's profiles.
    pair_group: Option<RoomName>,
    jam: Option<InJam>,
    /// Finding or naming the group in a private server's home room.
    home: Option<Home>,
    leaving: Vec<Leaving>,
    /// Tells the timer task to end.
    stop: Arc<AtomicBool>,
}

impl Running {
    fn links(&self) -> impl Iterator<Item = &Link> {
        self.paired.iter().map(|p| &p.link).chain(self.pair.iter().filter_map(Pair::link)).chain(self.jam.iter().map(|j| &j.link)).chain(self.home.iter().map(|h| &h.link)).chain(self.leaving.iter().filter_map(|l| l.link.as_ref()))
    }

    /// Stops looking in the home room.
    fn leave_home(&mut self) {
        self.home.take().iter().for_each(|h| h.link.leave_all());
    }
}

type Identify = Box<dyn Fn(Arc<Syncing>) -> nori_tasks::Task + Send + Sync>;

struct Inner {
    identify: Option<Identify>,
    presence: Presence,
    running: Option<Running>,
    pairing: PairingView,
    remote: Option<Attached>,
    /// The server's clock, from the surest answer since the group room last opened.
    clock: Option<ServerClock>,
    nearby: NearbyState,
}

/// The nearby way a code travels (nearby.rs), as this device takes part in it.
#[derive(Default)]
struct NearbyState {
    /// The code announced.
    announced: Option<String>,
    /// An mDNS answer can arrive after switching from displaying a code to typing one.
    /// Keep the withdrawn service name, never the old pairing link.
    withdrawn: Option<String>,
    /// This device's pairing door is open: while it joins a group.
    door: bool,
    /// A pairing screen is open here.
    looking: bool,
    /// The waiting devices found, with their pairing doors.
    found: Vec<(NearbyDevice, Vec<String>)>,
    /// The invite of the jam this device hosts, which the group's other devices list.
    hosted: Option<String>,
    /// The jam this device hosts, shown to people nearby: its host's name and invite.
    jam: Option<(String, String)>,
    jam_announced: Option<NearbyAnnouncement>,
    /// Join a Jam is open here.
    jams_looking: bool,
    jams: Vec<NearbyJam>,
}

/// The platform's mDNS and the pairing doors.
#[derive(Clone)]
struct Lan {
    mdns: Arc<dyn Nearby>,
    doors: Arc<dyn Doors>,
}

/// What a client shows of sync: when it differs, the client hears that sync changed.
#[derive(PartialEq)]
struct Shown {
    state: SyncState,
    keeps_copy: bool,
    pairing: PairingView,
    /// The group's devices, what they are called, and which are online.
    devices: Vec<(String, String, bool)>,
    /// What this one is called.
    name: Option<String>,
    /// The devices waiting nearby.
    nearby: Vec<NearbyDevice>,
    jams: Vec<NearbyJam>,
}

impl Shown {
    /// The devices' names, this one's too.
    fn names(&self) -> impl Iterator<Item = &str> {
        self.devices.iter().map(|(_, name, _)| name.as_str()).chain(self.name.as_deref())
    }
}

/// What to tell the client once the state is let go.
enum Tell {
    Profiles(ProfilesSynced),
    Event(SyncEvent),
    Changed,
    Remote(Arc<dyn RemoteRoom>, ToRemote),
    Jam(Arc<dyn JamRoom>, JamHeard),
    /// Opens this device's pairing door, or closes it.
    PairDoor(Lan, bool),
    /// Announces this device's code with its pairing door, or withdraws it.
    ShowCode(Lan, Option<String>),
    Announce(Lan, NearbyService, Option<NearbyAnnouncement>),
    Browse(Lan, NearbyService, bool),
    /// Pairing's messages to the waiting device found nearby as `service`, at its doors.
    NearbySend(Lan, String, Vec<String>, Vec<Vec<u8>>),
}

/// What remote control and a jam are yet to hear, in the order it happened: "I am in the room" after what
/// another device said there would have them forget it. Whichever thread comes first tells it all.
#[derive(Default)]
struct RoomTells {
    waiting: VecDeque<Tell>,
    telling: bool,
}

/// A device's sync. See the module.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct Syncing {
    settings: Arc<Settings>,
    sockets: Arc<dyn Sockets>,
    client: Arc<dyn SyncClient>,
    /// Makes the executor sync runs on, when it starts.
    executor: Box<dyn Fn() -> Arc<dyn Tasks> + Send + Sync>,
    inner: Mutex<Inner>,
    /// Filled under the lock of `inner`, told without it.
    room_tells: Mutex<RoomTells>,
    /// The platform's mDNS and the pairing doors; none where there is no local network (a browser).
    nearby_hook: Mutex<Option<Lan>>,
    /// This device's pairing door, open while it joins a group: its port, and the guard that keeps it.
    pair_door: Mutex<Option<(u16, Box<dyn Send>)>>,
    /// Socket ids, unique across the links.
    sockets_made: Arc<AtomicU64>,
    /// Wakes the timer task: what it waits for may have changed.
    wake: Arc<Notify>,
    /// The saved profiles changed: the group hears of it at the next turn.
    profiles_changed: AtomicBool,
    /// When a keep-alive is due while they ride on the audio's wake-ups (executor clock); i64::MAX when
    /// they do not.
    woken_ping_at: AtomicI64,
    /// A host can extend its jam share on an audio wake. Guests have no share.
    hosting_jam: AtomicBool,
    me: Weak<Syncing>,
}

impl Syncing {
    /// [`Syncing::nearby_with`] over `doors`.
    #[cfg(any(test, not(target_arch = "wasm32")))]
    fn nearby_over(&self, mdns: Arc<dyn Nearby>, doors: Arc<dyn Doors>) {
        *self.nearby_hook.lock().unwrap_or_else(|e| e.into_inner()) = Some(Lan { mdns, doors });
        self.with(|_, _, _| {});
    }

    /// A device nearby that took this device's code, through this device's pairing door, said `payloads`;
    /// what to answer it.
    fn pair_direct(&self, payloads: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
        let mut tells = Vec::new();
        let answer = self.with(|s, inner, now| {
            let Inner { presence, running, pairing, .. } = inner;
            let Some(running) = running.as_mut() else { return Vec::new() };
            let at = Duration::from_micros(now.max(0) as u64);
            let mut answer = Vec::new();
            for payload in payloads {
                match running.pair.as_mut() {
                    Some(Pair::Joining { joining, via: Via::Door { link, outbox }, .. }) => {
                        answer.append(outbox);
                        let direct = Direct::new(link.as_ref().map(|l| l as &dyn Relay));
                        let heard = Heard::Message { room: joining.meeting().clone(), from: DIRECT, alone: true, payload };
                        let step = joining.heard(&direct, heard, at);
                        answer.extend(direct.answer());
                        if matches!(step, Some(JoinStep::Admit(_))) {
                            // The group answers through this door, including broadcasts.
                            if let Some(link) = link.take() { link.leave_all(); }
                        }
                        if let Some(step) = step {
                            s.join_step(running, presence, pairing, step, now, &mut tells);
                        }
                    }
                    Some(Pair::Admitting { admitting, via: Via::Door { .. }, .. }) => {
                        let direct = Direct::new(None);
                        let heard = Heard::Message { room: admitting.meeting().clone(), from: DIRECT, alone: true, payload };
                        let step = admitting.heard(&direct, heard, running.paired.as_ref().map(|p| &p.session), &s.servers());
                        answer.extend(direct.answer());
                        if let Some(step) = step {
                            s.admit_step(running, presence, pairing, step, now, &mut tells);
                        }
                    }
                    _ => break,
                }
            }
            // The final welcome has to travel in an actual response before the UI closes the door.
            if matches!(running.pair, Some(Pair::Admitting { approved: Some(_), via: Via::Door { .. }, .. })) && !matches!(pairing, PairingView::Sent) {
                s.admit(running, presence, pairing, now, &mut tells);
            }
            if let Some(Via::Door { outbox, .. }) = running.pair.as_mut().and_then(Pair::via_mut) {
                answer.append(outbox);
                if matches!(pairing, PairingView::Sent) {
                    running.pair = None;
                }
            }
            answer
        });
        self.tell(tells);
        answer
    }

    fn nearby_reached(&self, service: String, payloads: Option<Vec<Vec<u8>>>) {
        let mut tells = Vec::new();
        self.with(|s, inner, now| {
            let Inner { presence, running, pairing, .. } = inner;
            let Some(running) = running.as_mut() else { return };
            let servers = s.servers();
            let Some(Via::Nearby { service: theirs, doors, asking, .. }) = running.pair.as_mut().and_then(Pair::via_mut) else { return };
            if *theirs != service {
                return;
            }
            *asking = false;
            let doors = doors.clone();
            let Some(payloads) = payloads else {
                return s.admit_step(running, presence, pairing, AdmitStep::Refused(PairingRefused::Gone), now, &mut tells);
            };
            for payload in payloads {
                let direct = Direct::new(None);
                let message = |room: &RoomName| Heard::Message { room: room.clone(), from: DIRECT, alone: true, payload };
                match running.pair.as_mut() {
                    Some(Pair::Admitting { admitting, .. }) => {
                        let own = running.paired.as_ref().map(|p| &p.session);
                        if let Some(step) = admitting.heard(&direct, message(admitting.meeting()), own, &servers) {
                            s.admit_step(running, presence, pairing, step, now, &mut tells);
                        }
                    }
                    Some(Pair::Joining { joining, .. }) => {
                        if let Some(step) = joining.heard(&direct, message(joining.meeting()), Duration::from_micros(now.max(0) as u64)) {
                            s.join_step(running, presence, pairing, step, now, &mut tells);
                        }
                    }
                    _ => return,
                }
                let said = direct.answer();
                if let (false, Some(hook)) = (said.is_empty(), s.nearby_hook()) {
                    tells.push(Tell::NearbySend(hook, service.clone(), doors.clone(), said));
                    if let Some(Via::Nearby { asking, .. }) = running.pair.as_mut().and_then(Pair::via_mut) {
                        *asking = true;
                    }
                }
            }
            let accepted = matches!(running.pair, Some(Pair::Admitting { ref admitting, .. }) if admitting.accepted());
            if let Some(Via::Nearby { asking: false, poll_at, .. }) = running.pair.as_mut().and_then(Pair::via_mut) {
                *poll_at = (!accepted).then_some(now + NEARBY_POLL_US);
            }
        });
        self.tell(tells);
    }

    /// Sync for a device of `reach` over `settings`: it starts now if the device is paired and sync is
    /// on, otherwise when that changes ([`Syncing::settings_changed`]) or pairing starts. `executor`
    /// makes the executor it then runs on.
    pub fn new(settings: Arc<Settings>, sockets: Arc<dyn Sockets>, client: Arc<dyn SyncClient>, reach: Reach, executor: Box<dyn Fn() -> Arc<dyn Tasks> + Send + Sync>) -> Arc<Syncing> {
        Self::create(settings, sockets, client, reach, executor, GroupStart::Resume)
    }

    fn create(settings: Arc<Settings>, sockets: Arc<dyn Sockets>, client: Arc<dyn SyncClient>, reach: Reach, executor: Box<dyn Fn() -> Arc<dyn Tasks> + Send + Sync>, first: GroupStart) -> Arc<Syncing> {
        let syncing = Arc::new_cyclic(|me| Syncing {
            settings,
            sockets,
            client,
            executor,
            nearby_hook: Mutex::default(),
            pair_door: Mutex::default(),
            room_tells: Mutex::default(),
            inner: Mutex::new(Inner { identify: None, presence: Presence::new(reach), running: None, pairing: PairingView::Idle, remote: None, clock: None, nearby: NearbyState::default() }),
            sockets_made: Arc::default(),
            wake: Arc::default(),
            profiles_changed: AtomicBool::new(false),
            woken_ping_at: AtomicI64::new(i64::MAX),
            hosting_jam: AtomicBool::new(false),
            me: me.clone(),
        });
        parting::drop_old(&syncing.settings, nori_time::unix_ms());
        // The client is told nothing yet: it has no sync to read until this returns.
        if syncing.sync_on() && (paired(&syncing.settings) || !matches!(first, GroupStart::BeforePlayer) && (syncing.has_left() || syncing.seeks_home(&syncing.inner(), nori_time::device_us()))) {
            syncing.start(&mut syncing.inner(), first);
        }
        syncing
    }

    /// The browser's small startup worker. A player worker normally takes its place right away.
    pub fn before_player(settings: Arc<Settings>, sockets: Arc<dyn Sockets>, client: Arc<dyn SyncClient>, executor: Box<dyn Fn() -> Arc<dyn Tasks> + Send + Sync>) -> Arc<Syncing> {
        Self::create(settings, sockets, client, Reach::Computer, executor, GroupStart::BeforePlayer)
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sync_on(&self) -> bool {
        self.settings.with_prefs(|p| p.sync).unwrap_or(false)
    }

    /// The executor's clock while sync runs, the device's otherwise (the same clock natively).
    fn now(inner: &Inner) -> i64 {
        inner.running.as_ref().map_or_else(nori_time::device_us, |r| r.tasks.now_us())
    }

    fn identify_account(&self, local: &str, login: Login, name: Option<String>) -> SignInCheck {
        let mut tells = Vec::new();
        let check = self.with(|s, inner, now| {
            let unix_ms = Syncing::unix_ms(inner, now);
            let Some(p) = inner.running.as_mut().and_then(|r| r.paired.as_mut()) else { return SignInCheck::Accepted };
            let (check, out) = p.session.identify_account(&p.link, local, login, name, &s.client.here(), unix_ms);
            s.outcome(out, &mut tells);
            check
        });
        self.tell(tells);
        check
    }

    /// The open client can identify pre-pairing plugin sessions, independent of remote control.
    pub fn on_accounts(&self, identify: impl Fn(Arc<Syncing>) -> nori_tasks::Task + Send + Sync + 'static) {
        self.with(|_, inner, _| {
            inner.identify = Some(Box::new(identify));
            if let Some(p) = inner.running.as_mut().and_then(|r| r.paired.as_mut()) {
                p.asked_accounts = None;
            }
        });
    }

    /// Runs `f` over the state, then catches up with what the links heard and tells the client what
    /// came of it.
    fn with<R>(&self, f: impl FnOnce(&Syncing, &mut Inner, i64) -> R) -> R {
        let mut inner = self.inner();
        let now = Syncing::now(&inner);
        let shown = self.shown(&inner, now);
        let in_view = inner.presence.pings() == Pings::Timer;
        for link in inner.running.iter().flat_map(Running::links) {
            link.at(now);
            link.in_view(in_view);
        }
        let due = self.next_due(&inner);
        // Check before every action, including a late tap or socket callback after sleep.
        if let Some(running) = inner.running.as_mut() {
            if let Some(pair) = running.pair.take_if(|pair| now >= pair.expires()) {
                // Why it ended is read off the connection, so before that is closed.
                inner.pairing = PairingView::Refused { reason: pair.expired() };
                if let Some(link) = pair.link() {
                    link.leave_all();
                }
            }
        }
        let r = f(self, &mut inner, now);
        let mut tells = Vec::new();
        // `f` may have started sync on an executor of its own.
        let now = Syncing::now(&inner);
        self.pump(&mut inner, now, &mut tells);
        let sync_on = self.sync_on();
        if inner.running.as_ref().is_some_and(|r| r.pair.is_none() && r.jam.is_none() && r.home.is_none() && (r.leaving.is_empty() || !sync_on) && (r.paired.is_none() || !sync_on)) {
            self.stop(&mut inner);
        }
        Syncing::tell_remote(&mut inner, &mut tells, now);
        self.tell_nearby(&mut inner, &mut tells);
        let after = self.shown(&inner, now);
        let connected = after.state == SyncState::Connected && shown.state != SyncState::Connected;
        if after != shown {
            // Remote control lists the devices by these names too.
            if let Some(a) = inner.remote.as_ref().filter(|_| !after.names().eq(shown.names())) {
                tells.push(Tell::Remote(a.room.clone(), ToRemote::Elsewhere));
            }
            tells.push(Tell::Changed);
        }
        let inner_ref = &mut *inner;
        if let (Some(identify), Some(running)) = (&inner_ref.identify, &mut inner_ref.running) {
            if let Some(p) = &mut running.paired {
                if p.asked_accounts.is_none_or(|last| connected && now - last >= 600_000_000) {
                    p.asked_accounts = Some(now);
                    if let Some(sync) = self.me.upgrade() {
                        running.tasks.spawn(identify(sync));
                    }
                }
            }
        }
        self.woken_ping_at.store(self.woken_ping(&inner), Ordering::Relaxed);
        self.hosting_jam.store(inner.running.as_ref().and_then(|r| r.jam.as_ref()).is_some_and(|j| j.hosting), Ordering::Relaxed);
        let woke = self.next_due(&inner) != due;
        let (rooms, tells): (Vec<Tell>, Vec<Tell>) = tells.into_iter().partition(|t| matches!(t, Tell::Remote(..) | Tell::Jam(..)));
        self.room_tells().waiting.extend(rooms);
        drop(inner);
        if woke {
            self.wake.notify();
        }
        self.tell(tells);
        self.tell_rooms();
        r
    }

    /// Starts sync on an executor of its own, whose clock it reads from then on.
    fn start(&self, inner: &mut Inner, first: GroupStart) {
        let tasks = (self.executor)();
        let now = tasks.now_us();
        let running = Running { unix_offset: nori_time::unix_ms() * 1000 - tasks.now_us(), tasks: tasks.clone(), paired: None, pair: None, pair_group: None, jam: None, home: None, leaving: Vec::new(), stop: Arc::default() };
        let (me, wake, stop) = (self.me.clone(), self.wake.clone(), running.stop.clone());
        tasks.spawn(Box::pin(timers(me, tasks.clone(), wake, stop)));
        let me = self.me.clone();
        self.settings.watch_profiles(Some(Arc::new(move || {
            if let Some(s) = me.upgrade() {
                s.profiles_changed.store(true, Ordering::Relaxed);
                s.wake.notify();
            }
        })));
        inner.running = Some(running);
        // The startup worker ends as soon as the player is ready, which then does this.
        if !matches!(first, GroupStart::BeforePlayer) {
            self.see_off(inner.running.as_mut().expect("just made"), now);
        }
        self.open_session(inner, now, first);
        self.look_home(inner, now);
    }

    /// Closes every connection; the executor ends with its task. A pairing under way ends as refused.
    fn stop(&self, inner: &mut Inner) {
        self.settings.watch_profiles(None);
        let Some(r) = inner.running.take() else { return };
        r.links().for_each(Link::leave_all);
        r.stop.store(true, Ordering::Relaxed);
        // The timer task may wait for nothing but a wake: it ends, and its executor with it.
        self.wake.notify();
        if r.pair.is_some() {
            inner.pairing = PairingView::Refused { reason: PairingRefused::SyncOff };
        }
    }

    /// The computer is quitting. Send the last edits before closing the sockets. Leave sync enabled
    /// and the group intact for the next launch.
    pub fn shutdown(&self) {
        self.with(|s, inner, now| {
            if let Some(running) = inner.running.as_mut().filter(|_| s.sync_on()) {
                s.flush_profiles(running, now);
            }
            s.stop(inner);
        });
    }

    /// Take the pending change under the same lock as shutdown, so a timer about to run cannot
    /// claim the change and find the sockets already closed.
    fn flush_profiles(&self, running: &mut Running, now: i64) -> Option<Vec<SyncEvent>> {
        if !self.profiles_changed.swap(false, Ordering::Relaxed) {
            return None;
        }
        let paired = running.paired.as_mut()?;
        let unix_ms = (now + running.unix_offset) / 1000;
        Some(paired.session.changed(&paired.link, &self.servers(), &self.client.here(), unix_ms))
    }

    /// The session the settings keep, connected if the device holds its connection now.
    fn open_session(&self, inner: &mut Inner, now: i64, first: GroupStart) {
        let Some(running) = inner.running.as_mut() else { return };
        // No watcher ran while sync was off. Reconcile before advertising our version to peers,
        // even when there is no kept copy to bring the two sides together.
        let mut out = Outcome::default();
        let session = Session::open_with(self.settings.clone(), |kept| {
            let here = self.client.here();
            Profiles::Stored(&self.settings).edit(&mut out, |current| {
                let mut servers = current.to_vec();
                kept.book.resume(&mut servers, &here, &kept.group.device, (now + running.unix_offset) / 1000);
                ((), (servers != current).then(|| Edited { servers, replaced: kept.book.took_place() }))
            });
        });
        let Some(session) = session else { return };
        let mut paired = self.paired(session, running, &inner.presence, now, first);
        paired.resumed = out.applied.pop();
        running.paired = Some(paired);
    }

    fn paired(&self, session: Session, running: &Running, presence: &Presence, now: i64, start: GroupStart) -> Paired {
        let link = self.link(session.server(), running.unix_offset, now);
        // A pairing nearby runs with sync off: the group it makes connects once sync is on.
        let resting = !presence.wants(now) || !self.sync_on();
        if !resting {
            match start {
                GroupStart::JustPaired => session.connect(&link),
                _ => link.restore_group(&session.room(), &session.group().device, &session.group().seen, matches!(start, GroupStart::BeforePlayer)),
            }
        }
        Paired { session, link, resting, resumed: None, asked_accounts: None, removal_due: None }
    }

    /// The next moment the timer task acts at, on the executor's clock.
    fn next_due(&self, inner: &Inner) -> Option<i64> {
        let r = inner.running.as_ref()?;
        let p = &inner.presence;
        let pings = p.pings() == Pings::Timer;
        let link_due = |l: &Link| [l.due_at(), l.urgent_at(), pings.then(|| l.ping_at()).flatten()].into_iter().flatten().min();
        let session = r.paired.as_ref().filter(|p| !p.resting).and_then(|paired| {
            let copy = paired.session.copy_again_ms().map(|ms| ms * 1000 - r.unix_offset);
            [link_due(&paired.link), paired.session.playing_at(), copy, paired.removal_due, p.let_go_at()].into_iter().flatten().min()
        });
        let pair = r.pair.as_ref().map(|pair| {
            let next = match pair {
                Pair::Admitting { via: Via::Nearby { poll_at, .. }, .. } | Pair::Joining { via: Via::Nearby { poll_at, .. }, .. } => *poll_at,
                pair => pair.link().and_then(link_due),
            };
            next.map_or(pair.expires(), |at| at.min(pair.expires()))
        });
        let jam = r.jam.as_ref().filter(|j| !j.resting).and_then(|j| {
            let ping = jam_pings(p, j).then(|| j.link.ping_at()).flatten();
            [j.link.due_at(), j.link.urgent_at(), ping, p.let_go_at()].into_iter().flatten().min()
        });
        let home = r.home.as_ref().and_then(|h| [link_due(&h.link), h.again_at(), p.let_go_at()].into_iter().flatten().min());
        let leaving = r.leaving.iter().filter_map(|l| match &l.link {
            Some(link) => [link_due(link), Some(l.at), p.let_go_at()].into_iter().flatten().min(),
            None => (p.pings() == Pings::Timer).then_some(l.at),
        }).min();
        [session, pair, jam, home, leaving].into_iter().flatten().min()
    }

    fn woken_ping(&self, inner: &Inner) -> i64 {
        if inner.presence.pings() != Pings::Woken {
            return i64::MAX;
        }
        let Some(r) = inner.running.as_ref() else { return i64::MAX };
        let paired = r.paired.as_ref().filter(|p| !p.resting).map(|p| &p.link);
        let jam = r.jam.as_ref().filter(|j| !j.resting).map(|j| &j.link);
        paired.into_iter().chain(jam).filter_map(Link::ping_at).min().unwrap_or(i64::MAX)
    }

    /// What is due now: connecting again, keep-alives on a timer, letting go, telling the group of
    /// profiles changed here.
    fn tick(&self) {
        let mut tells = Vec::new();
        self.with(|s, inner, now| {
            let Some(running) = inner.running.as_mut() else { return };
            let p = &inner.presence;
            for link in running.links() {
                link.tick();
                link.check_urgent();
            }
            for link in running.paired.iter().map(|p| &p.link).chain(running.pair.iter().filter_map(Pair::link)).chain(running.home.iter().map(|h| &h.link)).chain(running.leaving.iter().filter_map(|l| l.link.as_ref())) {
                if p.pings() == Pings::Timer {
                    link.keep_alive();
                }
            }
            let unix_offset = running.unix_offset;
            // One tried for too long ends here too: this device may run for months.
            running.leaving.retain(|l| {
                let old = l.link.is_none() && now >= l.at && l.parting.old((now + unix_offset) / 1000);
                if old {
                    parting::update(&s.settings, &l.parting.key, &l.parting.device, None);
                }
                !old
            });
            for l in &mut running.leaving {
                if l.link.is_some() && (now >= l.at || !p.wants(now)) {
                    l.give_up(now);
                } else if l.link.is_none() && now >= l.at && p.pings() == Pings::Timer {
                    l.link = Some(s.leaving_link(&mut l.parting, unix_offset, now));
                    l.at = now + LEAVING_US;
                }
            }
            if let Some(home) = running.home.as_mut() {
                home.tick(now);
                if !p.wants(now) {
                    running.leave_home();
                }
            }
            if let Some(j) = running.jam.as_mut().filter(|j| !j.resting) {
                if jam_pings(p, j) {
                    j.link.keep_alive();
                }
                if !p.wants(now) {
                    j.link.leave_all();
                    j.resting = true;
                }
            }
            if let (Some(Via::Nearby { service, doors, asking, poll_at }), Some(hook)) = (running.pair.as_mut().and_then(Pair::via_mut), s.nearby_hook()) {
                if poll_at.is_some_and(|at| at <= now) && !*asking {
                    (*asking, *poll_at) = (true, None);
                    tells.push(Tell::NearbySend(hook, service.clone(), doors.clone(), Vec::new()));
                }
            }
            if let Some(paired) = running.paired.as_mut() {
                if !paired.resting && !p.wants(now) {
                    paired.link.leave_all();
                    paired.resting = true;
                }
                if !paired.resting {
                    if paired.removal_due.take_if(|at| *at <= now).is_some() && paired.link.room(&paired.session.room()) == Some(RoomState::Open) {
                        // A pong confirms only the route. A fresh welcome replays a committed
                        // handoff, or lets the user retry a silently rate-limited write.
                        paired.link.leave_all();
                        paired.session.connect(&paired.link);
                    }
                    paired.session.copy_again(&paired.link, (now + running.unix_offset) / 1000);
                }
            }
            if let Some(events) = s.flush_profiles(running, now) {
                tells.extend(events.into_iter().map(Tell::Event));
                let targets = running.paired.as_mut().and_then(|p| p.session.take_lan_targets());
                if let (Some(a), Some(targets)) = (&inner.remote, targets) {
                    s.room_tells().waiting.push_back(Tell::Remote(a.room.clone(), ToRemote::Changed(targets)));
                }
            }
            // A continuously connected computer may never see another welcome. Reuse an
            // existing timer wake and leave a background phone asleep.
            let visit = running.paired.as_ref().and_then(|paired| paired.session.home());
            if p.pings() == Pings::Timer && running.home.is_none() && visit.is_some_and(|home| home.due((now + running.unix_offset) / 1000)) {
                s.look_home(inner, now);
            }
        });
        self.tell(tells);
    }

    fn servers(&self) -> Vec<SavedServer> {
        self.settings.with_prefs(|p| p.servers.clone()).unwrap_or_default()
    }

    fn outcome(&self, out: Outcome, tells: &mut Vec<Tell>) {
        debug_assert!(out.servers.is_none(), "a live merge must edit the settings directly");
        tells.extend(out.applied.into_iter().map(Tell::Profiles));
        if let Some(local) = out.switch {
            self.open(local, tells);
        }
        tells.extend(out.events.into_iter().map(Tell::Event));
    }

    /// Opens profile `local` here, as a device of the group asked: the client opens the profile in use
    /// again, as when sync changed it.
    fn open(&self, local: String, tells: &mut Vec<Tell>) {
        let mut switched = false;
        self.settings.change(|p| {
            switched = p.active_server_id != local && p.servers.iter().any(|s| s.id == local);
            if switched { StoredPrefs { active_server_id: local.clone(), ..p.clone() } } else { p.clone() }
        });
        if switched {
            tells.push(Tell::Profiles(ProfilesSynced { removed: Vec::new(), active: ActiveProfile::Switched }));
        }
    }

    /// Hands remote control what the group room said for the profile it is in the room for, and what was
    /// asked for another profile that syncs here.
    fn remote_heard(remote: Option<&Attached>, session: &Session, heard: Vec<RemoteHeard>, tells: &mut Vec<Tell>) {
        let Some((a, (ours, _))) = remote.and_then(|a| Some((a, a.in_room.as_ref()?))) else { return };
        for h in heard {
            let told = match h {
                RemoteHeard::Ready { device } => ToRemote::Ready(device),
                RemoteHeard::Said { profile, device, message } if profile == *ours => ToRemote::Heard { device, message },
                RemoteHeard::Said { profile, device, message } => match session.local_of(&profile) {
                    Some(local) => ToRemote::Asked { profile: local.to_string(), device, message },
                    None => continue,
                },
                RemoteHeard::Left { device, for_good: false } => ToRemote::Left { device },
                RemoteHeard::Left { device, for_good: true } => ToRemote::Gone { device },
                RemoteHeard::Opened => ToRemote::Elsewhere,
            };
            tells.push(Tell::Remote(a.room.clone(), told));
        }
    }

    /// Tells remote control where it stands when that changed: in the group room for its profile's
    /// sync identity or no longer, and the LAN key. A shared room also learns the server's clock.
    fn tell_remote(inner: &mut Inner, tells: &mut Vec<Tell>, now: i64) {
        if let Some(p) = inner.running.as_mut().and_then(|r| r.paired.as_mut()) {
            let open = inner.remote.as_ref().and_then(|a| Some(Open { playing: a.playing, profile: p.session.sync_id(&a.local)?.to_string(), remote: a.card.clone() }));
            let in_room = !p.resting && p.link.room(&p.session.room()) == Some(RoomState::Open);
            p.session.opened(&p.link, open, in_room, inner.remote.as_ref().is_some_and(|a| a.in_room.is_none()), now);
            p.session.hosts(&p.link, inner.nearby.hosted.clone(), in_room);
        }
        let paired = inner.running.as_ref().and_then(|r| r.paired.as_ref());
        let open = paired.filter(|p| !p.resting && p.link.room(&p.session.room()) == Some(RoomState::Open));
        if open.is_none() {
            inner.clock = None;
        }
        let Some(a) = inner.remote.as_mut() else { return };
        let in_room = open.and_then(|p| Some((p.session.sync_id(&a.local)?.to_string(), p.session.room())));
        // Alone in its group, a device has nobody to open a door to or look for.
        let lan_secret = paired.filter(|p| !p.session.alone()).and_then(|p| Some(p.session.key().lan_secret(p.session.sync_id(&a.local)?)));
        // The same room on a connection that is coming back: a rekeyed group, a phone letting go and a
        // refusal are not.
        let returning = |was: &(String, RoomName)| {
            paired.is_some_and(|p| {
                let retried = matches!(p.link.room(&was.1), Some(RoomState::Opening | RoomState::Waiting { refused: None, .. }));
                !p.resting && retried && p.session.room() == was.1 && p.session.sync_id(&a.local) == Some(was.0.as_str())
            })
        };
        let entered = || InRoom::Entered { peers_ready: open.is_some_and(|p| p.session.has_members()) };
        let now = match (&a.in_room, &in_room) {
            (None, Some(_)) => Some(entered()),
            (Some((_, was)), Some((_, room))) if was != room => Some(entered()),
            (Some((was, _)), Some((id, _))) if was != id => Some(InRoom::Renamed),
            (Some(was), None) if returning(was) => Some(InRoom::Dropped),
            (Some(_), None) => Some(InRoom::Left),
            _ => None,
        };
        if let Some(now) = now {
            if let (Some(p), InRoom::Entered { .. }, None) = (open, now, inner.clock) {
                p.link.sample_group_clock(&p.session.room(), 1);
            }
            tells.push(Tell::Remote(a.room.clone(), ToRemote::InRoom(now)));
            a.left_as = if matches!(now, InRoom::Left | InRoom::Dropped) { a.in_room.take().map(|(id, _)| id) } else { None };
            a.in_room = in_room;
        }
        if lan_secret != a.lan_secret {
            a.lan_secret = lan_secret;
            tells.push(Tell::Remote(a.room.clone(), ToRemote::Keyed));
        }
    }

    /// Announces this device's code while its pairing screen shows one, and the jam it hosts while it is
    /// shown to people nearby; withdraws each otherwise.
    fn tell_nearby(&self, inner: &mut Inner, tells: &mut Vec<Tell>) {
        let Some(hook) = self.nearby_hook() else { return };
        let wanted = match &inner.pairing {
            PairingView::Code { link, .. } => Some(link.clone()),
            _ => None,
        };
        let joining = matches!(inner.running.as_ref().and_then(|r| r.pair.as_ref()), Some(Pair::Joining { via: Via::Door { .. }, .. } | Pair::Admitting { via: Via::Door { .. }, .. }));
        let n = &mut inner.nearby;
        if joining && !n.door {
            n.door = true;
            tells.push(Tell::PairDoor(hook.clone(), true));
        }
        if wanted != n.announced {
            if let Some(old) = &n.announced { n.withdrawn = Some(nearby::pair_name(old)); }
            n.announced = wanted.clone();
            tells.push(Tell::ShowCode(hook.clone(), wanted));
        }
        if !joining && n.door {
            n.door = false;
            tells.push(Tell::PairDoor(hook.clone(), false));
        }
        let jam = n.jam.as_ref().map(|(host, link)| nearby::jam_announcement(host, link));
        if jam != n.jam_announced {
            n.jam_announced = jam.clone();
            tells.push(Tell::Announce(hook, NearbyService::Jam, jam));
        }
    }

    /// Hands the session and the pairing what their links heard, until nothing more comes.
    fn pump(&self, inner: &mut Inner, now: i64, tells: &mut Vec<Tell>) {
        let Inner { presence, running, pairing, remote, clock, .. } = inner;
        let Some(running) = running.as_mut() else { return };
        let unix_ms = (now + running.unix_offset) / 1000;
        let mut here = None;
        // What a look in the home room depends on changed.
        let mut look = false;
        'pump: loop {
            let mut any = false;
            if let Some(paired) = running.paired.as_mut() {
                if let Some(synced) = paired.resumed.take() {
                    tells.push(Tell::Profiles(synced));
                }
                for received in paired.link.received() {
                    any = true;
                    let h = match received {
                        Received::Event(h) => h,
                        Received::Time { room, offset_us, at_us, rtt_us } => {
                            if room == paired.session.room() && clock.is_none_or(|had| rtt_us / 2 < had.unsure_us(at_us)) {
                                let slow_start = clock.is_none_or(|had| had.old(at_us)) && rtt_us > FAST_CLOCK_US;
                                *clock = Some(ServerClock { offset: offset_us, rtt_us, at: at_us, asked: now });
                                if let Some(a) = remote.as_ref().filter(|a| a.in_room.is_some()) {
                                    // A burst sent together can put all three requests behind the same
                                    // slow packet. After a slow first trip, sample again and keep the best.
                                    if slow_start {
                                        paired.link.sample_group_clock(&room, 2);
                                    }
                                    tells.push(Tell::Remote(a.room.clone(), ToRemote::Clock));
                                }
                            }
                            continue;
                        }
                    };
                    if let Heard::Arrived { room, .. } = &h {
                        if clock.is_none() && remote.as_ref().is_some_and(|a| a.in_room.is_some()) {
                            paired.link.sample_group_clock(room, 1);
                        }
                    }
                    // Beside a word that came anyway: the radio is up, and what it says of a playhead
                    // is read by this clock.
                    if let Heard::Message { room, .. } = &h {
                        if remote.as_ref().is_some_and(|a| a.in_room.is_some()) && clock.as_mut().is_some_and(|c| c.asks(now)) {
                            paired.link.sample_group_clock(room, 1);
                        }
                    }
                    look |= matches!(h, Heard::Joined { .. } | Heard::Retired { .. });
                    let here = here.get_or_insert_with(|| self.client.here());
                    let merging = matches!(running.pair, Some(Pair::Merging { .. })) && h.room() == &paired.session.room();
                    let finished = merging && matches!(h, Heard::Retired { .. } | Heard::Refused { .. } | Heard::Joined { .. });
                    let mut out = paired.session.receive(&paired.link, h, Profiles::Stored(&self.settings), here, unix_ms);
                    if finished {
                        let committed = matches!(&running.pair, Some(Pair::Merging { destination, .. }) if destination == &paired.session.room());
                        running.pair = None;
                        *pairing = if committed { PairingView::Paired } else { PairingView::Refused { reason: PairingRefused::MergeUnconfirmed } };
                    } else if matches!(&running.pair, Some(Pair::Receiving { device, .. }) if paired.session.group().seen.iter().any(|d| &d.device == device)) {
                        running.pair = None;
                        *pairing = PairingView::Paired;
                    }
                    Syncing::remote_heard(remote.as_ref(), &paired.session, std::mem::take(&mut out.remote), tells);
                    if !paired.session.removing() {
                        paired.removal_due = None;
                    }
                    let removed = paired.session.unpaired();
                    if removed && paired.session.left_out() && auth::key(&self.settings, paired.session.server()).is_some() {
                        // Nobody's wish: the key brings it back in by itself.
                        paired.session.unpaired_seen();
                        out.events.retain(|e| !matches!(e, SyncEvent::Unpaired { .. }));
                    } else if removed {
                        auth::forget(&self.settings);
                    }
                    self.outcome(out, tells);
                    if removed {
                        running.paired = None;
                        continue 'pump;
                    }
                }
                // A phone paused in the background lets go of a connection that dropped.
                let dropped = matches!(paired.link.room(&paired.session.room()), Some(RoomState::Waiting { .. }));
                if !paired.resting && dropped && !presence.reconnects() {
                    paired.link.leave_all();
                    paired.resting = true;
                }
            }
            if running.pair.is_some() && running.pair_group.is_some() && running.pair_group != running.paired.as_ref().map(|p| p.session.room()) {
                if let Some(link) = running.pair.take().as_ref().and_then(Pair::link) {
                    link.leave_all();
                }
                *pairing = PairingView::Refused { reason: PairingRefused::Gone };
            }
            let heard = running.pair.as_ref().and_then(Pair::link).map(Link::heard).unwrap_or_default();
            for h in heard {
                any = true;
                self.pairing_heard(running, presence, pairing, h, now, tells);
            }
            if let Some(j) = running.jam.as_mut() {
                for h in j.link.received() {
                    any = true;
                    if let Some(told) = jam_heard(h) {
                        j.entered |= matches!(told, JamHeard::Entered { .. });
                        tells.push(Tell::Jam(j.jam.clone(), told));
                    }
                }
                if j.entered && (j.resting || j.link.room(&j.room) != Some(RoomState::Open)) {
                    j.entered = false;
                    let refused = match j.link.room(&j.room) {
                        Some(RoomState::Waiting { refused, .. }) => refused,
                        Some(RoomState::Stopped(refused)) => Some(refused),
                        _ => None,
                    };
                    tells.push(Tell::Jam(j.jam.clone(), JamHeard::Out { refused }));
                }
                if !j.resting && !presence.reconnects() && matches!(j.link.room(&j.room), Some(RoomState::Waiting { .. })) {
                    j.link.leave_all();
                    j.resting = true;
                }
            }
            if let Some(home) = running.home.as_mut() {
                let found = home.link.heard().into_iter().find_map(|h| {
                    any = true;
                    home.heard(h, now, unix_ms)
                });
                if let Some(found) = found {
                    self.found(running, presence, pairing, found, now, tells);
                    look = true;
                } else if !presence.reconnects() && matches!(home.link.room(&home.at()), Some(RoomState::Waiting { .. })) {
                    running.leave_home();
                }
            }
            for l in &mut running.leaving {
                let Some(link) = &l.link else { continue };
                let mut then = Then::Wait;
                for h in link.heard() {
                    any = true;
                    let before = l.parting.key.clone();
                    let previous_id = l.parting.device.clone();
                    then = l.parting.heard(link, h);
                    match then {
                        Then::Wait => {}
                        Then::Moved => parting::update(&self.settings, &before, &previous_id, Some(&l.parting)),
                        Then::Later => break,
                        Then::Done => {
                            parting::update(&self.settings, &before, &l.parting.device, None);
                            break;
                        }
                    }
                }
                let unreached = presence.pings() != Pings::Timer && matches!(link.room(&l.parting.key.room()), Some(RoomState::Waiting { .. }));
                if then == Then::Done {
                    link.leave_all();
                    l.link = None;
                    // Told: nothing starts it again.
                    l.at = i64::MAX;
                } else if then == Then::Later || unreached {
                    l.give_up(now);
                }
            }
            running.leaving.retain(|l| l.at != i64::MAX);
            if !any {
                break;
            }
        }
        self.nearby_instead(running, tells);
        // A server out of reach still lets devices nearby pair: the code shows by this device's clock.
        if let Some(Pair::Joining { joining, via: Via::Door { link: Some(link), .. }, .. }) = running.pair.as_mut() {
            if matches!(link.room(joining.meeting()), Some(RoomState::Waiting { .. } | RoomState::Stopped(_))) {
                if let Some(step) = joining.offline(Duration::from_micros(now.max(0) as u64)) {
                    self.join_step(running, presence, pairing, step, now, tells);
                }
            }
        }
        if look {
            self.look_home(inner, now);
        }
    }

    /// What this device is to look for in a home room now; None when nothing.
    fn look(&self, session: Option<&Session>, unix_ms: i64) -> Option<Look> {
        let server = self.pairing_server();
        let key = auth::key(&self.settings, &server);
        let Some(session) = session else { return key.map(|key| Look { server, key, stays: None }) };
        let stays = |key: &AuthKey| session.home().filter(|at| at.is(&key.home())).cloned();
        match key {
            Some(key) => match stays(&key) {
                Some(at) => at.due(unix_ms).then_some(Look { server, key, stays: Some(at) }),
                None => Some(Look { server, key, stays: None }),
            },
            // The settings name another server than the group's: its home room only hears of a new key.
            None => {
                let at = session.home().filter(|at| at.due(unix_ms))?;
                let key = auth::key(&self.settings, session.server()).filter(|key| at.is(&key.home()))?;
                Some(Look { server: session.server().to_string(), key, stays: Some(at.clone()) })
            }
        }
    }

    /// Whether a group this device left is still to be told.
    fn has_left(&self) -> bool {
        !parting::load(&self.settings).is_empty()
    }

    /// Takes up what is stored of the groups this device left: tells those not told yet, and stops for one
    /// it is in again.
    fn see_off(&self, running: &mut Running, now: i64) {
        parting::drop_old(&self.settings, (now + running.unix_offset) / 1000);
        if !self.sync_on() {
            return;
        }
        let stored = parting::load(&self.settings);
        running.leaving.retain(|l| {
            let stays = stored.iter().any(|p| p.is(&l.parting.key, &l.parting.device));
            if let Some(link) = l.link.as_ref().filter(|_| !stays) {
                link.leave_all();
            }
            stays
        });
        for parting in stored {
            if !running.leaving.iter().any(|l| l.parting.is(&parting.key, &parting.device)) {
                running.leaving.push(Leaving { parting, link: None, at: now, failures: 0 });
            }
        }
    }

    /// A connection to the server of the group `parting` left, telling it.
    fn leaving_link(&self, parting: &mut Parting, unix_offset: i64, now: i64) -> Link {
        let access = auth::key(&self.settings, &parting.server).map(|key| key.access()).or_else(|| parting.access.clone());
        let link = Link::new(parting.server.clone(), access, self.sockets.clone(), self.sockets_made.clone(), now, now + unix_offset);
        parting.start(&link);
        link
    }

    /// Whether a device in no group is to look for its own now.
    fn seeks_home(&self, inner: &Inner, now: i64) -> bool {
        inner.presence.wants(now) && self.look(None, 0).is_some()
    }

    /// Looks in the home room of a server whose auth key this device holds if it is to, and no longer if
    /// it is not. Called wherever what [`Syncing::look`] goes by may have changed.
    fn look_home(&self, inner: &mut Inner, now: i64) {
        let Inner { presence, running, .. } = inner;
        let Some(running) = running.as_mut() else { return };
        let paired = running.paired.as_ref();
        let look = (presence.wants(now) && self.sync_on()).then(|| self.look(paired.map(|p| &p.session), (now + running.unix_offset) / 1000)).flatten();
        // On the group's own server the group's room comes first: it says whether the group has a new key.
        let look = look.filter(|look| paired.is_none_or(|p| !auth::same_server(p.session.server(), &look.server) || p.link.room(&p.session.room()) == Some(RoomState::Open)));
        let own = paired.map(|p| p.session.key());
        if running.home.as_ref().is_some_and(|h| Some(&h.look) == look.as_ref() && own.is_none_or(|own| h.names(own))) {
            return;
        }
        let own = own.cloned().unwrap_or_else(GroupKey::new);
        running.leave_home();
        running.home = look.map(|look| Home::start(self.link(&look.server, running.unix_offset, now), look, own));
    }

    /// What a look in the home room came to.
    fn found(&self, running: &mut Running, presence: &Presence, view: &mut PairingView, found: Found, now: i64, tells: &mut Vec<Tell>) {
        if matches!(found, Found::Newer) {
            return tells.push(Tell::Event(SyncEvent::UpdateThis));
        }
        let Some(Home { link, look, .. }) = running.home.take() else { return };
        link.leave_all();
        let unix_ms = (now + running.unix_offset) / 1000;
        let (room, here) = (look.key.home(), self.client.here());
        match found {
            Found::Newer => {}
            Found::Elsewhere => {
                if let Some(p) = running.paired.as_mut() {
                    p.session.settled(&room, unix_ms);
                }
            }
            Found::Own(key) => match running.paired.take() {
                Some(mut p) => {
                    p.session.settled(&room, unix_ms);
                    if look.stays.is_none() && !auth::same_server(p.session.server(), &look.server) {
                        p.link.leave_all();
                        p.session.moved(look.server);
                        p = self.paired(p.session, running, presence, now, GroupStart::JustPaired);
                    }
                    running.paired = Some(p);
                }
                None => {
                    let made = alone(key, look.server, auth::name(&self.settings), self.wants_copy(), &self.settings, Profiles::Stored(&self.settings), &here, unix_ms);
                    let Some((kept, out)) = made else { return };
                    let mut session = Session::with(kept, self.settings.clone(), false);
                    session.settled(&room, unix_ms);
                    self.outcome(out, tells);
                    running.paired = Some(self.paired(session, running, presence, now, GroupStart::JustPaired));
                }
            },
            Found::Theirs(key, copied) => {
                let welcomed = Welcomed::found(key, copied.map(|c| *c), look.server, auth::name(&self.settings));
                let joined = match running.paired.take() {
                    Some(Paired { session, link, .. }) => welcomed.join_profiles(Some((session, &link)), self.settings.clone(), Profiles::Stored(&self.settings), &here, unix_ms),
                    None => welcomed.join_profiles(None, self.settings.clone(), Profiles::Stored(&self.settings), &here, unix_ms),
                };
                self.see_off(running, now);
                let Some((mut session, out)) = joined else { return };
                session.settled(&room, unix_ms);
                self.outcome(out, tells);
                running.paired = Some(self.paired(session, running, presence, now, GroupStart::JustPaired));
                // This device waited to be let in with a code: it is in.
                if matches!(running.pair, Some(Pair::Joining { .. })) {
                    running.pair.take().iter().filter_map(Pair::link).for_each(Link::leave_all);
                    *view = PairingView::Paired;
                }
            }
        }
    }

    /// A pairing put this device in its group, which it stays in: whatever the home room of the server it
    /// uses says, it is not to look for another there.
    fn settle_home(&self, session: &mut Session, unix_ms: i64) {
        let key = auth::key(&self.settings, &self.pairing_server()).or_else(|| auth::key(&self.settings, session.server()));
        if let Some(key) = key {
            session.settled(&key.home(), unix_ms);
        }
    }

    /// A link to `server`, let in with its auth key if this device holds one.
    fn link(&self, server: &str, unix_offset: i64, now: i64) -> Link {
        let access = auth::key(&self.settings, server).map(|key| key.access());
        Link::new(server.to_string(), access, self.sockets.clone(), self.sockets_made.clone(), now, now + unix_offset)
    }

    /// What a client shows of sync.
    fn shown(&self, inner: &Inner, now: i64) -> Shown {
        let paired = inner.running.as_ref().and_then(|r| r.paired.as_ref());
        let keeps_copy = paired.is_some_and(|p| p.session.keeps_copy());
        let devices = paired.map(|p| p.session.devices().into_iter().map(|d| (d.device, d.name, d.online)).collect()).unwrap_or_default();
        let name = paired.map(|p| p.session.my_name());
        Shown { state: self.state_of(inner, now), keeps_copy, pairing: inner.pairing.clone(), devices, name, nearby: self.nearby_of(inner), jams: self.jams_of(inner) }
    }

    fn nearby_of(&self, inner: &Inner) -> Vec<NearbyDevice> {
        inner.nearby.found.iter().map(|(d, _)| d.clone()).collect()
    }

    /// Opens this device's pairing door (`open`), answering with [`Syncing::pair_direct`], or closes it.
    fn pair_door(&self, lan: &Lan, open: bool) {
        let mut door = self.pair_door.lock().unwrap_or_else(|e| e.into_inner());
        *door = None;
        if open {
            let me = self.me.clone();
            *door = lan.doors.open(Box::new(move |said| me.upgrade().map(|me| me.pair_direct(said)).unwrap_or_default()));
        }
    }

    /// Announces `code` with this device's pairing door, or withdraws it. Without a door the code is
    /// still listed: a device that takes it meets this one on the server.
    fn show_code(&self, lan: &Lan, code: Option<String>) {
        let port = self.pair_door.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |(port, _)| *port);
        lan.mdns.announce(NearbyService::Pairing, code.map(|code| nearby::announcement(&code, port)));
    }

    /// One thing the pairing's link heard.
    fn pairing_heard(&self, running: &mut Running, presence: &Presence, view: &mut PairingView, heard: Heard, now: i64, tells: &mut Vec<Tell>) {
        let servers = self.servers();
        let Running { paired, pair, unix_offset, .. } = &mut *running;
        match pair.as_mut() {
            // The scanner already checked the display was there before requesting
            // admission. It may leave before sending its first commitment.
            Some(Pair::Joining { joining, via: Via::Server(_), .. })
                if joining.waiting().is_some() && matches!(&heard, Heard::Left { room, .. } if room == joining.meeting()) =>
            {
                self.join_step(running, presence, view, JoinStep::Refused(PairingRefused::Gone), now, tells);
            }
            Some(Pair::Joining { joining, via: Via::Door { link: Some(link), .. } | Via::Server(link), .. }) => {
                if let Some(step) = joining.heard(link, heard, Duration::from_micros(now.max(0) as u64)) {
                    self.join_step(running, presence, view, step, now, tells);
                }
            }
            Some(Pair::Admitting { admitting, via: Via::Server(link), nearby, .. }) => {
                // A refusal before the meeting began sends a device found nearby to its door instead.
                if nearby.is_some() && admitting.checking() && matches!(heard, Heard::Refused { .. }) {
                    return;
                }
                if let Some(step) = admitting.heard(link, heard, paired.as_ref().map(|p| &p.session), &servers) {
                    self.admit_step(running, presence, view, step, now, tells);
                } else if let Some(pair) = pair {
                    pair.requested();
                }
            }
            Some(Pair::Seeking { seeking, link, name, .. }) => {
                let Some(sought) = seeking.heard(link, heard) else { return };
                link.leave_all();
                let name = std::mem::take(name);
                let taken = match sought {
                    Sought::Link(code) => Admitting::scan(&code, name, paired.as_ref().map(|p| &p.session), &self.client.here(), Duration::from_micros(now.max(0) as u64)),
                    Sought::Refused(reason) => Err(reason),
                };
                *pair = match taken {
                    Ok(admitting) => Some(self.admit_on_server(admitting, *unix_offset, now)),
                    Err(reason) => {
                        *view = PairingView::Refused { reason };
                        None
                    }
                };
            }
            _ => {}
        }
    }

    /// What a step of pairing on the new device came to.
    fn join_step(&self, running: &mut Running, presence: &Presence, view: &mut PairingView, step: JoinStep, now: i64, tells: &mut Vec<Tell>) {
        match step {
            JoinStep::Admit(mut admitting) => {
                let Some(Pair::Joining { expires, via: Via::Door { link, outbox }, .. }) = running.pair.take() else { return };
                let direct = Direct::new(link.as_ref().map(|l| l as &dyn Relay));
                admitting.meet_directly(&direct);
                let mut outbox = outbox;
                outbox.extend(direct.answer());
                let via = match link {
                    Some(link) => Via::Server(link),
                    None => Via::Door { link: None, outbox },
                };
                running.pair = Some(Pair::Admitting { expires, meet_by: expires, admitting, via, approved: None, nearby: None });
                *view = PairingView::Starting;
            }
            JoinStep::Code { link, short } => *view = PairingView::Code { link, short },
            JoinStep::Confirm { name, words } => {
                *view = if matches!(&running.pair, Some(Pair::Joining { joining, .. }) if joining.merge) {
                    if let Some(name) = running.paired.as_ref().and_then(|p| p.session.missing_key()) {
                        if let Some(link) = running.pair.take().as_ref().and_then(Pair::link) { link.leave_all(); }
                        PairingView::Refused { reason: PairingRefused::MissingKey { name } }
                    } else {
                        PairingView::Merge { name, words, side: PairSide::Show }
                    }
                } else {
                    PairingView::Join { name, words }
                };
            }
            JoinStep::Paired(welcomed) => {
                let meeting = running.pair.take();
                if let Some(link) = meeting.as_ref().and_then(Pair::link) {
                    link.leave_all();
                }
                if matches!(meeting, Some(Pair::Joining { joining, .. }) if joining.merge) {
                    let destination = welcomed.into_destination().and_then(|(target, profiles)| {
                        let p = running.paired.as_ref()?;
                        if p.link.room(&p.session.room()) != Some(RoomState::Open) { return None }
                        p.session.merge_group(&p.link, &target, profiles).then(|| target.key.room())
                    });
                    if let Some(destination) = destination {
                        running.pair = Some(Pair::Merging { expires: now + REMOVAL_WAIT_US, destination });
                        *view = PairingView::Merging { side: PairSide::Show };
                    } else {
                        *view = PairingView::Refused { reason: PairingRefused::Gone };
                    }
                    return;
                }
                let here = self.client.here();
                let unix_ms = (now + running.unix_offset) / 1000;
                if let Some((key, server, name)) = welcomed.auth() {
                    auth::hold(&self.settings, server, Some(key), name);
                }
                let servers = Profiles::Stored(&self.settings);
                let joined = match running.paired.take() {
                    Some(Paired { session, link, .. }) => welcomed.join_profiles(Some((session, &link)), self.settings.clone(), servers, &here, unix_ms),
                    None => welcomed.join_profiles(None, self.settings.clone(), servers, &here, unix_ms),
                };
                self.see_off(running, now);
                let Some((mut session, out)) = joined else {
                    *view = PairingView::Refused { reason: PairingRefused::SyncOff };
                    return;
                };
                self.settle_home(&mut session, unix_ms);
                self.outcome(out, tells);
                running.paired = Some(self.paired(session, running, presence, now, GroupStart::JustPaired));
                *view = PairingView::Paired;
            }
            JoinStep::Refused(reason) => {
                let waits = matches!(reason, PairingRefused::Tampered | PairingRefused::Spent);
                *view = PairingView::Refused { reason };
                if !waits {
                    running.pair.take().iter().filter_map(Pair::link).for_each(Link::leave_all);
                }
            }
        }
    }

    /// What a step of pairing on the device with the profiles came to.
    fn admit_step(&self, running: &mut Running, presence: &Presence, view: &mut PairingView, step: AdmitStep, now: i64, tells: &mut Vec<Tell>) {
        match step {
            AdmitStep::Confirm(confirmation) => {
                *view = if matches!(&running.pair, Some(Pair::Admitting { admitting, .. }) if admitting.merge) {
                    PairingView::Merge { name: confirmation.name, words: confirmation.words, side: PairSide::Take }
                } else {
                    PairingView::Confirm { confirmation }
                };
            }
            AdmitStep::Accepted => self.admit(running, presence, view, now, tells),
            AdmitStep::Sent => *view = PairingView::Sent,
            AdmitStep::Merging(device) => {
                running.pair = Some(Pair::Receiving { expires: now + REMOVAL_WAIT_US, device });
                *view = PairingView::Merging { side: PairSide::Take };
            }
            AdmitStep::Refused(reason) => {
                *view = PairingView::Refused { reason };
                if let Some(link) = running.pair.take().as_ref().and_then(Pair::link) {
                    link.leave_all();
                }
            }
        }
    }

    /// Sends the key once both users said yes; the client hears that the new device was paired, once:
    /// its arrival in the group's room is no news here.
    fn admit(&self, running: &mut Running, presence: &Presence, view: &mut PairingView, now: i64, tells: &mut Vec<Tell>) {
        let unix_ms = (now + running.unix_offset) / 1000;
        let hook = self.nearby_hook();
        let Some(Pair::Admitting { admitting, via, approved: Some(keep_copy), .. }) = running.pair.as_mut() else { return };
        if !admitting.accepted() {
            *view = PairingView::Waiting { name: admitting.name().to_string(), side: PairSide::Take };
            return;
        }
        let merging = admitting.merge;
        if merging && running.paired.as_ref().is_none_or(|p| p.session.removing()) {
            running.pair = None;
            *view = PairingView::Refused { reason: PairingRefused::Gone };
            return;
        }
        let new = admitting.name().to_string();
        let server = running.paired.as_ref().map_or_else(|| admitting.group_server(&self.settings), |p| p.session.server().to_string());
        admitting.auth = auth::key(&self.settings, &server);
        let direct = Direct::new(None);
        let relay: &dyn Relay = match via {
            Via::Server(link) => link,
            Via::Nearby { .. } | Via::Door { .. } => &direct,
        };
        let step = match running.paired.as_mut() {
            Some(own) => admitting.admit(relay, &mut own.session, &self.servers(), &self.client.here(), unix_ms),
            None => match admitting.start_group(relay, *keep_copy, self.settings.clone(), Profiles::Stored(&self.settings), &self.client.here(), unix_ms) {
                Ok((mut session, out)) => {
                    self.settle_home(&mut session, unix_ms);
                    self.outcome(out, tells);
                    running.paired = Some(self.paired(session, running, presence, now, GroupStart::JustPaired));
                    Some(AdmitStep::Sent)
                }
                Err(reason) => Some(AdmitStep::Refused(reason)),
            },
        };
        if let Some(Pair::Admitting { via: Via::Door { outbox, .. }, .. }) = running.pair.as_mut() {
            outbox.extend(direct.answer());
        } else if let (Some(Pair::Admitting { via: Via::Nearby { service, doors, .. }, .. }), Some(hook)) = (running.pair.as_ref(), hook) {
            let said = direct.answer();
            if !said.is_empty() {
                tells.push(Tell::NearbySend(hook, service.clone(), doors.clone(), said));
            }
        }
        match step {
            Some(AdmitStep::Refused(reason)) => *view = PairingView::Refused { reason },
            Some(step @ AdmitStep::Merging(_)) => return self.admit_step(running, presence, view, step, now, tells),
            Some(_) => {
                tells.push(Tell::Event(SyncEvent::NewDevice { name: new }));
                *view = PairingView::Sent;
            }
            None => return,
        }
        if !matches!(running.pair, Some(Pair::Admitting { via: Via::Door { .. }, .. })) {
            running.pair = None;
        }
    }

    /// Meets the new device found nearby as `service` through its pairing door at `doors`.
    fn meet_directly(&self, admitting: &mut Admitting, (service, doors): (String, Vec<String>), tells: &mut Vec<Tell>) -> Via {
        let direct = Direct::new(None);
        admitting.meet_directly(&direct);
        tells.extend(self.nearby_hook().map(|hook| Tell::NearbySend(hook, service.clone(), doors.clone(), direct.answer())));
        Via::Nearby { service, doors, asking: true, poll_at: None }
    }

    /// A new device picked from the nearby list is met through its LAN door once the server refused or
    /// could not be reached before the meeting began.
    fn nearby_instead(&self, running: &mut Running, tells: &mut Vec<Tell>) {
        let Some(Pair::Admitting { admitting, via: via @ Via::Server(_), nearby: Some(found), .. }) = running.pair.as_mut() else { return };
        let Via::Server(link) = &*via else { return };
        let unreached = matches!(link.room(admitting.meeting()), Some(RoomState::Waiting { .. } | RoomState::Stopped(_)));
        if !admitting.checking() || !unreached {
            return;
        }
        link.leave_all();
        *via = self.meet_directly(admitting, found.clone(), tells);
        if let Some(pair) = running.pair.as_mut() { pair.requested(); }
    }

    /// The platform's mDNS and the pairing doors, if it has them.
    fn nearby_hook(&self) -> Option<Lan> {
        self.nearby_hook.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn state_of(&self, inner: &Inner, now: i64) -> SyncState {
        let Some(running) = inner.running.as_ref() else { return SyncState::Idle };
        if running.paired.as_ref().is_some_and(|p| p.resting) {
            return SyncState::Resting;
        }
        // A key just given that does not get in says so, whatever the group's own connection does.
        let home = running.home.as_ref().filter(|h| h.look.stays.is_none()).map(|h| (h.link.room(&h.at()), h.again_at()));
        let room = match (home, running.paired.as_ref()) {
            (None, None) => return SyncState::Idle,
            (Some((_, Some(until))), None) => Some(RoomState::Waiting { until, refused: None }),
            (Some((state, _)), None) => state,
            (Some((state @ Some(RoomState::Waiting { .. } | RoomState::Stopped(_)), _)), Some(_)) => state,
            (_, Some(p)) => p.link.room(&p.session.room()),
        };
        match room {
            Some(RoomState::Open) => SyncState::Connected,
            Some(RoomState::Waiting { until, refused }) => {
                let retry_ms = (until.max(now) + running.unix_offset) / 1000;
                match refused {
                    Some(refused) => SyncState::Refused { refused, retry_ms },
                    None => SyncState::Offline { retry_ms },
                }
            }
            Some(RoomState::Stopped(refused)) => SyncState::Stopped { refused },
            Some(RoomState::Scheduled { .. } | RoomState::Opening) | None => SyncState::Connecting,
        }
    }

    /// The Unix time in ms while sync runs.
    fn unix_ms(inner: &Inner, now: i64) -> i64 {
        inner.running.as_ref().map_or_else(nori_time::unix_ms, |r| (now + r.unix_offset) / 1000)
    }
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl Syncing {
    /// Sync for a native client, on a thread of its own made only when sync starts.
    pub fn native(settings: Arc<Settings>, sockets: Arc<dyn Sockets>, client: Arc<dyn SyncClient>, reach: Reach) -> Arc<Syncing> {
        Syncing::new(settings, sockets, client, reach, Box::new(|| Arc::new(nori_tasks::Native::lasting("nori-sync")) as Arc<dyn Tasks>))
    }
}

#[cfg(feature = "ffi")]
#[uniffi::export]
impl Syncing {
    /// A phone's sync (Android).
    #[uniffi::constructor]
    pub fn on_phone(settings: Arc<Settings>, sockets: Arc<dyn Sockets>, client: Arc<dyn SyncClient>) -> Arc<Syncing> {
        Syncing::native(settings, sockets, client, Reach::Phone)
    }
}

/// The calls a client makes.
#[cfg_attr(feature = "ffi", uniffi::export)]
impl Syncing {
    /// The sync and sync server settings, or whether the device is paired, may have changed: sync starts
    /// or stops to match. Off closes every connection and forgets nothing.
    pub fn settings_changed(&self) {
        self.with(|s, inner, now| {
            parting::drop_old(&s.settings, Syncing::unix_ms(inner, now));
            // A group just made is written on the settings' own thread: the session held here says paired
            // before the database does.
            let wanted = s.sync_on() && (inner.running.as_ref().is_some_and(|r| r.paired.is_some() || r.pair.is_some()) || paired(&s.settings) || s.has_left() || s.seeks_home(inner, now));
            let jam = inner.running.as_ref().is_some_and(|r| r.jam.is_some());
            match (wanted, inner.running.is_some()) {
                (true, false) => s.start(inner, GroupStart::Resume),
                (true, true) => {
                    s.see_off(inner.running.as_mut().expect("running"), now);
                    if inner.running.as_ref().is_some_and(|r| r.paired.is_none()) {
                        s.open_session(inner, now, GroupStart::Resume);
                    }
                }
                (false, true) if !jam => s.stop(inner),
                (false, true) => {
                    // The jam stays; only sync stops.
                    let r = inner.running.as_mut().expect("running");
                    r.leave_home();
                    r.leaving.drain(..).filter_map(|l| l.link).for_each(|link| link.leave_all());
                    r.paired.take().iter().for_each(|p| p.link.leave_all());
                    if let Some(pair) = r.pair.take() {
                        if let Some(link) = pair.link() {
                            link.leave_all();
                        }
                        inner.pairing = PairingView::Refused { reason: PairingRefused::SyncOff };
                    }
                }
                _ => {}
            }
            s.follow_server(inner, now);
            s.look_home(inner, now);
        });
        // A code shown here waits on the server the settings name.
        let server = self.pairing_server();
        let shown = match self.inner().running.as_ref().and_then(|r| r.pair.as_ref()) {
            Some(Pair::Joining { joining, via: Via::Door { link: Some(_), .. }, .. }) => joining.waiting().filter(|(_, on)| *on != server).map(|(name, _)| name.to_string()),
            _ => None,
        };
        if let Some(name) = shown {
            self.pair_show(name);
        }
    }

    /// A frame from socket `id`.
    pub fn frame(&self, id: SocketId, frame: Vec<u8>) {
        self.with(|_, inner, _| inner.running.iter().flat_map(Running::links).for_each(|l| l.frame(id, &frame)));
    }

    /// The socket answered its keep-alive, either by a WebSocket pong or a text response.
    pub fn pong(&self, id: SocketId) {
        self.with(|_, inner, _| inner.running.iter().flat_map(Running::links).for_each(|l| l.pong(id)));
    }

    /// Socket `id` ended.
    pub fn ended(&self, id: SocketId, how: Ended) {
        self.with(|_, inner, _| inner.running.iter().flat_map(Running::links).for_each(|l| l.ended(id, how.clone())));
    }

    /// The platform has a route again. A resting phone stays asleep.
    pub fn network_back(&self) {
        self.with(|_, inner, now| {
            if inner.presence.reconnects() {
                for link in inner.running.iter().flat_map(Running::links) {
                    link.network_back();
                }
                for l in inner.running.iter_mut().flat_map(|r| &mut r.leaving).filter(|l| l.link.is_none()) {
                    l.at = l.at.min(now);
                }
            }
        });
    }

    /// nori is on screen, or no longer. Coming on screen, a connection held meanwhile is checked at
    /// once: a phone's dies unseen in a pocket, and the first press must not be the one to find out.
    pub fn foreground(&self, on: bool) {
        self.with(|s, inner, now| {
            let came = inner.presence.foreground(on, now);
            if came && inner.running.is_none() && s.sync_on() && s.seeks_home(inner, now) {
                s.start(inner, GroupStart::Resume);
            }
            s.come_back(inner, now);
            if came {
                inner.running.iter().flat_map(Running::links).for_each(Link::network_back);
            }
        });
    }

    /// nori plays, or no longer.
    pub fn playing(&self, on: bool) {
        self.with(|s, inner, now| {
            inner.presence.playing(on, now);
            s.come_back(inner, now);
        });
    }

    /// The audio woke the device: a keep-alive goes out if one is due while they ride on these wakes.
    /// Cheap when none is due, as it is called on every wake of the audio.
    pub fn woke(&self) {
        let at = self.woken_ping_at.load(Ordering::Relaxed);
        if at == i64::MAX && !self.hosting_jam.load(Ordering::Relaxed) {
            return;
        }
        // Audio wakes can be a few milliseconds apart. Don't run the sync state machine
        // or wait on a busy client just to check the time. The next wake can try again.
        let (ping, jam) = {
            let mut inner = match self.inner.try_lock() {
                Ok(i) => i,
                Err(std::sync::TryLockError::WouldBlock) => return,
                Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            };
            let now = Self::now(&inner);
            let host = inner.running.as_mut().and_then(|r| r.jam.as_mut()).filter(|j| j.hosting && !j.resting && now >= j.share_wake_us);
            (now >= at, host.map(|j| {
                j.share_wake_us = now + 1_000_000;
                j.jam.clone()
            }))
        };
        if ping {
            self.with(|_, inner, _| {
                inner.running.iter().flat_map(|r| r.paired.as_ref()).filter(|p| !p.resting).for_each(|p| p.link.keep_alive());
                inner.running.iter().flat_map(|r| r.jam.as_ref()).filter(|j| !j.resting).for_each(|j| j.link.keep_alive());
            });
        }
        if let Some(jam) = jam {
            jam.heard(JamHeard::Woke);
        }
    }

    pub fn state(&self) -> SyncState {
        let inner = self.inner();
        self.state_of(&inner, Syncing::now(&inner))
    }

    /// The group's other devices, with when each was last seen; none while not paired.
    pub fn devices(&self) -> Vec<Seen> {
        self.inner().running.as_ref().and_then(|r| r.paired.as_ref()).map(|p| p.session.devices()).unwrap_or_default()
    }

    /// This device as its group lists it: `name` is what the others call it. None while not paired.
    pub fn this_device(&self) -> Option<Seen> {
        let kind = self.client.here().kind;
        let inner = self.inner();
        let unix_ms = Syncing::unix_ms(&inner, Syncing::now(&inner));
        Some(inner.running.as_ref()?.paired.as_ref()?.session.this_device(kind, unix_ms))
    }

    /// Calls `device` (its group id, this one's too) `name` on every device of the group; blank, it goes by
    /// its own name again. Works offline: the others hear of it later. False when it is not in the group.
    pub fn rename_device(&self, device: String, name: String) -> bool {
        let mut tells = Vec::new();
        let renamed = self.with(|s, inner, _| {
            let Some(p) = inner.running.as_mut().and_then(|r| r.paired.as_mut()) else { return false };
            let Some((changed, events)) = p.session.rename_device(&p.link, &device, &name) else { return false };
            tells.extend(events.into_iter().map(Tell::Event));
            // A device on this network may be in reach while the server is not.
            if let Some(a) = inner.remote.as_ref().filter(|_| changed) {
                s.room_tells().waiting.push_back(Tell::Remote(a.room.clone(), ToRemote::Changed(LanTargets::Everyone)));
            }
            true
        });
        self.tell(tells);
        renamed
    }

    /// The relay in use can differ from the setting for future codes. Omit credentials and paths.
    pub fn group_origin(&self) -> Option<String> {
        let inner = self.inner();
        let paired = inner.running.as_ref()?.paired.as_ref()?;
        Some(crate::wire::server_url(paired.session.server())?.origin().ascii_serialization())
    }

    /// The sync server a screen shows this device on: the group's while it has other devices, else the one
    /// the settings name for the next pairing.
    pub fn server_in_use(&self) -> ServerInUse {
        let group = self.inner().running.as_ref().and_then(|r| r.paired.as_ref()).filter(|p| !p.session.alone()).map(|p| p.session.server().to_string());
        let fixed = group.is_some();
        ServerInUse { own: Some(group.unwrap_or_else(|| self.pairing_server())).filter(|s| !auth::same_server(s, crate::NORI_SERVER)), fixed }
    }

    /// Uses the sync server at `address`, as typed (`https://` may be left out), from now on; blank for
    /// nori's. False when it is no address a sync server can have: nothing changes.
    pub fn use_server(&self, address: String) -> bool {
        let address = address.trim();
        let kept = match address {
            "" => None,
            typed => match crate::wire::typed_server(typed) {
                Some(server) => Some(server),
                None => return false,
            },
        };
        if self.settings.with_prefs(|p| p.sync_server != kept).unwrap_or(false) {
            self.settings.change(|p| nori_settings::settings::StoredPrefs { sync_server: kept, ..p.clone() });
            self.settings_changed();
        }
        true
    }

    /// Uses the user's own sync server at `address` with its auth key `key`, both as typed on this device,
    /// `name`. An empty key lets go of the one held, except for a server just named: its own is found again.
    pub fn use_own_server(&self, address: String, key: String, name: String) -> ServerTyped {
        // A fixed server's address is already selected. Clearing its key must
        // not restore it or overwrite a separate choice for future codes.
        if let ServerInUse { own: Some(server), fixed: true } = self.server_in_use() {
            if crate::wire::typed_server(address.trim()).is_some_and(|typed| auth::same_server(&typed, &server)) {
                return ServerTyped { address: true, key: self.set_server_key(server, key, name) };
            }
        }
        let before = self.pairing_server();
        if address.trim().is_empty() || !self.use_server(address) {
            return ServerTyped { address: false, key: true };
        }
        let server = self.pairing_server();
        let new = !auth::same_server(&before, &server);
        ServerTyped { address: true, key: new && key.trim().is_empty() || self.set_server_key(server, key, name) }
    }

    /// Whether an encrypted copy of the profiles is kept on the server: by the group, or in no group by the
    /// one this device would start.
    pub fn keeps_copy(&self) -> bool {
        let group = self.inner().running.as_ref().and_then(|r| r.paired.as_ref()).map(|p| p.session.keeps_copy());
        group.unwrap_or_else(|| self.wants_copy())
    }

    /// Turns the kept copy on or off, for the group and for one this device starts later; off deletes it
    /// from the server.
    pub fn keep_copy(&self, on: bool) {
        if self.wants_copy() != on {
            self.settings.change(|p| nori_settings::settings::StoredPrefs { sync_keep_copy: on, ..p.clone() });
        }
        let mut tells = Vec::new();
        self.with(|_, inner, _| {
            if let Some(p) = inner.running.as_mut().and_then(|r| r.paired.as_mut()) {
                tells.extend(p.session.keep_copy(&p.link, on).into_iter().map(Tell::Event));
            }
        });
        self.tell(tells);
    }

    /// The name of the device that unpaired this one, for the notice that stands until the user closes
    /// it ([`Syncing::unpaired_seen`]) or pairs again. Read from the database while sync is off.
    pub fn unpaired_by(&self) -> Option<String> {
        let inner = self.inner();
        match inner.running.as_ref().and_then(|r| r.paired.as_ref()) {
            Some(p) => p.session.unpaired_by().map(str::to_owned),
            None => crate::group::Kept::load(&self.settings)?.group.unpaired_by,
        }
    }

    /// The user closed the notice that another device unpaired this one: it stays closed.
    pub fn unpaired_seen(&self) {
        let mut inner = self.inner();
        match inner.running.as_mut().and_then(|r| r.paired.as_mut()) {
            Some(p) => p.session.unpaired_seen(),
            None => {
                if let Some(mut kept) = crate::group::Kept::load(&self.settings).filter(|k| k.group.unpaired_by.is_some()) {
                    kept.group.unpaired_by = None;
                    kept.save(&self.settings);
                }
            }
        }
    }

    /// What Reset pairing does, for its confirmation; None while not paired.
    pub fn reset_notice(&self) -> Option<ResetNotice> {
        self.inner().running.as_ref().and_then(|r| r.paired.as_ref()).map(|p| p.session.reset_notice())
    }

    /// Starts removal. The list changes only when the relay commits the handoff.
    pub fn remove_device(&self, device: String) -> bool {
        self.with(|_, inner, now| {
            let Some(running) = inner.running.as_mut().filter(|r| r.pair.is_none()) else {
                return false;
            };
            let Some(p) = running.paired.as_mut().filter(|p| !p.resting && p.link.room(&p.session.room()) == Some(RoomState::Open)) else {
                return false;
            };
            if !p.session.remove_device(&p.link, &device) {
                return false;
            }
            p.removal_due = Some(now + REMOVAL_WAIT_US);
            true
        })
    }

    /// Reset pairing: this device leaves its group for one of its own, with a new key. One that holds an
    /// auth key leaves for no group and lets go of the key, which would only lead it back.
    pub fn reset(&self) {
        self.with(|s, inner, now| {
            let unix_ms = Syncing::unix_ms(inner, now);
            let Some(running) = inner.running.as_mut() else { return };
            if auth::held(&s.settings) {
                running.leave_home();
                // Before the key goes: the group left is still to be told on its server.
                if let Some(p) = running.paired.take() {
                    p.session.leave_for_good(&p.link, unix_ms);
                }
                auth::forget(&s.settings);
            } else if let Some(p) = running.paired.as_mut() {
                p.session.reset(&p.link, unix_ms);
            }
            s.see_off(running, now);
        });
    }

    /// Whether this device is in a group and sync runs.
    pub fn in_group(&self) -> bool {
        self.inner().running.as_ref().is_some_and(|r| r.paired.is_some())
    }

    /// The key for the server shown by the field, even when future pairing codes
    /// use a different server.
    pub fn auth_key(&self) -> String {
        self.server_in_use().own.and_then(|server| auth::key(&self.settings, &server)).map(|key| key.text()).unwrap_or_default()
    }

    /// Takes `typed`, the auth key of the private sync server shown, on this device, `name`:
    /// it then joins the group the key leads to by itself, or starts it. Empty lets go of the key; the
    /// device stays in its group. False when `typed` is no auth key, mistyped or cut short: nothing changes.
    pub fn set_auth_key(&self, typed: String, name: String) -> bool {
        let server = self.server_in_use().own.unwrap_or_else(|| self.pairing_server());
        self.set_server_key(server, typed, name)
    }
}

impl Syncing {
    fn set_server_key(&self, server: String, typed: String, name: String) -> bool {
        let key = AuthKey::parse(&typed);
        if key.is_none() && !typed.trim().is_empty() {
            return false;
        }
        if auth::key(&self.settings, &server) == key {
            return true;
        }
        auth::hold(&self.settings, &server, key.as_ref(), &name);
        self.with(|s, inner, now| {
            let Inner { presence, running, .. } = inner;
            // The group's connection there presents the key it has now.
            if let Some(running) = running.as_mut() {
                if let Some(p) = running.paired.take_if(|p| auth::same_server(p.session.server(), &server)) {
                    p.link.leave_all();
                    running.paired = Some(s.paired(p.session, running, presence, now, GroupStart::Resume));
                }
            } else if s.sync_on() && s.seeks_home(inner, now) {
                s.start(inner, GroupStart::Resume);
            }
            s.look_home(inner, now);
        });
        // A code this device shows, or could not show for want of the key, is made again with it.
        let again = {
            let inner = self.inner();
            let waits = matches!(inner.running.as_ref().and_then(|r| r.pair.as_ref()), Some(Pair::Joining { joining, via: Via::Door { link: Some(_), .. }, .. }) if joining.waiting().is_some());
            waits || inner.pairing == PairingView::Refused { reason: PairingRefused::Server { reason: Refusal::AuthKey } }
        };
        if again {
            self.pair_show(name);
        }
        true
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Syncing {
    /// Local file profiles whose music lives on another device. They stay that way even
    /// while disconnected, with sync off, or after the group removes this device.
    pub fn libraries_elsewhere(&self) -> Vec<String> {
        let inner = self.inner();
        if let Some(p) = inner.running.as_ref().and_then(|r| r.paired.as_ref()) {
            return p.session.libraries_elsewhere();
        }
        if !self.settings.with_prefs(|p| p.servers.iter().any(|s| s.kind == nori_settings::settings::ServerKind::Local)).unwrap_or(false) {
            return Vec::new();
        }
        crate::group::Kept::load(&self.settings).map(|k| k.book.libraries_elsewhere()).unwrap_or_default()
    }

    /// Picture `name` of a profile's circle as it came from another device, for a client that keeps no
    /// files in the data directory (a browser).
    pub fn synced_picture(&self, name: String) -> Option<Vec<u8>> {
        let inner = self.inner();
        match inner.running.as_ref().and_then(|r| r.paired.as_ref()) {
            Some(p) => p.session.picture(&name),
            None => crate::group::Kept::load(&self.settings)?.book.picture(&name),
        }
    }

    /// The pictures the browser should hand back at startup, all of them while unpaired.
    pub fn pictures_unsent(&self) -> Vec<String> {
        let mut names = match self.inner().running.as_ref().and_then(|r| r.paired.as_ref()) {
            Some(p) => p.session.pictures_unsent(),
            None => return self.servers().into_iter().filter_map(|s| s.own_picture).collect(),
        };
        // A profile switched off can have a newer picture than the book knows. Keep its file
        // locally as when picked. Book::notice takes it only once the profile syncs again.
        self.settings.prefs(|p| names.extend(p.servers.iter().filter(|s| s.sync_off).filter_map(|s| s.own_picture.clone())));
        names
    }

    /// Picture `name`, picked in this browser, goes along with the profile that shows it.
    pub fn hand_picture(&self, name: String, png: Vec<u8>) {
        self.settings.pictures().hand(name, png);
        self.profiles_changed.store(true, Ordering::Relaxed);
        self.wake.notify();
    }

    /// Whether saved profile `local` syncs: removing it removes it from every paired device.
    pub fn synced(&self, local: String) -> bool {
        self.inner().running.as_ref().and_then(|r| r.paired.as_ref()).is_some_and(|p| p.session.synced(&local))
    }

    /// Whether saving `edited`, a profile's form as it would be kept, gives a synced profile an address the
    /// other devices do not have. The client then asks which devices are to use it, and keeps the answer in
    /// [`SavedServer::own_address`]: true for this device only.
    pub fn asks_address(&self, edited: SavedServer) -> bool {
        let Some(saved) = self.settings.with_prefs(|p| p.servers.iter().find(|s| s.id == edited.id).cloned()).flatten() else { return false };
        if let Some(p) = self.inner().running.as_ref().and_then(|r| r.paired.as_ref()) {
            return p.session.asks_address(&saved, &edited);
        }
        // Sync turned off for now: the answer counts once it is on again.
        crate::group::Kept::load(&self.settings).is_some_and(|k| !k.unpaired && k.book.asks_address(&saved, &edited))
    }

    /// Sync this profile off for `local`; with `elsewhere`, it is removed from the other devices too.
    /// The client then keeps the profile's `sync_off`.
    pub fn sync_off(&self, local: String, elsewhere: bool) {
        let mut tells = Vec::new();
        self.with(|_, inner, now| {
            let unix_ms = Syncing::unix_ms(inner, now);
            if let Some(p) = inner.running.as_mut().and_then(|r| r.paired.as_mut()) {
                tells.extend(p.session.sync_off(&p.link, &local, elsewhere, unix_ms).into_iter().map(Tell::Event));
            }
        });
        self.tell(tells);
    }

    /// Profiles that may be one, for the user to merge.
    pub fn offers(&self) -> Vec<MergeOffer> {
        self.inner().running.as_ref().and_then(|r| r.paired.as_ref()).map(|p| p.session.offers(&self.servers())).unwrap_or_default()
    }

    /// Makes the two profiles of `offer` one on every device: the one in use stays, else the first.
    pub fn merge(&self, offer: MergeOffer) {
        let active = self.settings.with_prefs(|p| p.active_server_id.clone()).unwrap_or_default();
        let (keep, drop) = offer.kept(&active);
        let mut tells = Vec::new();
        self.with(|s, inner, now| {
            let unix_ms = Syncing::unix_ms(inner, now);
            if let Some(p) = inner.running.as_mut().and_then(|r| r.paired.as_mut()) {
                let out = p.session.merge_profiles(&p.link, keep, drop, Profiles::Stored(&s.settings), unix_ms);
                s.outcome(out, &mut tells);
            }
        });
        self.tell(tells);
    }

    /// Profiles `a` and `b` are not one: they are offered for merging no more.
    pub fn keep_apart(&self, a: String, b: String) {
        self.with(|_, inner, _| {
            if let Some(p) = inner.running.as_mut().and_then(|r| r.paired.as_mut()) {
                p.session.keep_apart(&a, &b);
            }
        });
    }

    /// A sign-in here to `account`, called `name` by its provider, for profile `local`: accepted only
    /// for the account the profile syncs with.
    pub fn signed_in(&self, local: String, account: Option<String>, name: Option<String>) -> SignInCheck {
        self.identify_account(&local, Login::New(account), name)
    }

    /// The synced profiles whose sign-in here no provider has named yet, for the core to ask
    /// ([`Syncing::account_named`]): one made before the pairing. None while no other device is paired.
    pub fn unnamed_accounts(&self) -> Vec<SavedServer> {
        let inner = self.inner();
        let Some(p) = inner.running.as_ref().and_then(|r| r.paired.as_ref()) else { return Vec::new() };
        let unnamed = p.session.unnamed();
        if unnamed.is_empty() {
            return Vec::new();
        }
        self.settings.with_prefs(|p| p.servers.iter().filter(|s| unnamed.contains(&s.id.as_str())).cloned().collect()).unwrap_or_default()
    }

    /// The sign-in saved profile `local` has had here is `account`'s, which its provider calls `name`. The
    /// same account's profile from another device becomes one with it, the one signed in here staying.
    pub fn account_named(&self, local: String, account: String, name: Option<String>) {
        self.identify_account(&local, Login::Existing(account), name);
    }

    /// Takes the side of synced profile `id` that a [`SyncEvent::Conflict`] or
    /// [`SyncEvent::RemovedWhileChanged`] set aside, in place of what is here.
    pub fn use_other(&self, id: String) {
        let here = self.client.here();
        let mut tells = Vec::new();
        self.with(|s, inner, _| {
            if let Some(p) = inner.running.as_mut().and_then(|r| r.paired.as_mut()) {
                let out = p.session.restore_profile(&p.link, &id, Profiles::Stored(&s.settings), &here);
                s.outcome(out, &mut tells);
            }
        });
        self.tell(tells);
    }

    /// The plugins the synced profiles play from that this device runs plugins for and lacks: Install
    /// brings them all, each from its repo.
    pub fn needed_plugins(&self) -> Vec<NeededPlugin> {
        let here = self.client.here();
        let inner = self.inner();
        inner.running.as_ref().and_then(|r| r.paired.as_ref()).map(|p| p.session.needed(&here)).unwrap_or_default()
    }

    pub fn pairing(&self) -> PairingView {
        self.inner().pairing.clone()
    }

    /// Shows a code on this device, `name`, to pair it into a group on the sync server the settings
    /// name, and to devices nearby; with sync off, to devices nearby only. When exactly one device
    /// has a group the other joins it, regardless of which one shows the code.
    pub fn pair_show(&self, name: String) {
        self.pair_begin(true, |s, running, now| {
            let server = s.pairing_server();
            let link = s.sync_on().then(|| s.link(&server, running.unix_offset, now));
            let here = s.client.here();
            let previous = running.paired.as_ref().map(|p| &p.session);
            let name = previous.map_or_else(|| crate::group::Kept::previous_name(&s.settings).map(|(_, chosen)| chosen), Session::my_chosen_name).unwrap_or(name);
            let at = Duration::from_micros(now.max(0) as u64);
            let joining = Joining::start(link.as_ref().map(|l| l as &dyn Relay), server, name, &here, previous, at, (now + running.unix_offset) / 1000);
            Some(Pair::Joining { expires: now + crate::CODE_MS * 1000, meet_by: now + MEET_US, joining: Box::new(joining), via: Via::Door { link, outbox: Vec::new() } })
        });
        // Without the server the code shows at once.
        let mut tells = Vec::new();
        self.with(|s, inner, now| {
            let Inner { presence, running, pairing, .. } = inner;
            let Some(running) = running.as_mut() else { return };
            if let Some(Pair::Joining { joining, via: Via::Door { link: None, .. }, .. }) = running.pair.as_mut() {
                if let Some(step) = joining.offline(Duration::from_micros(now.max(0) as u64)) {
                    s.join_step(running, presence, pairing, step, now, &mut tells);
                }
            }
        });
        self.tell(tells);
    }

    /// The user said yes on the new device: "Join `name`'s devices?".
    pub fn pair_join(&self) {
        self.approve_join(None);
    }

    /// Explicit approval on this device for the merge whose three words are on screen.
    pub fn pair_merge(&self, words: String) {
        self.approve_join(Some(&words));
    }

    /// Takes a code another device shows on this device, `name`: scanned, pasted, typed short, or from a
    /// nearby device, which is met through its LAN door. A code that does not read is refused at once;
    /// otherwise [`Syncing::pairing`] comes to what to confirm. A short code is looked for on this
    /// device's sync server, where the device showing it hands its link over.
    pub fn pair_take(&self, text: String, came: Came, name: String) -> Option<PairingRefused> {
        if let Some(code) = ShortCode::parse(&text).filter(|_| came != Came::Nearby) {
            self.pair_begin(false, |s, running, now| {
                let server = s.pairing_server();
                let link = s.link(&server, running.unix_offset, now);
                let seeking = Seeking::start(&link, code, server);
                Some(Pair::Seeking { expires: now + SEEK_US, seeking, link, name })
            });
            return None;
        }
        let mut refused = None;
        let service = (came == Came::Nearby).then(|| self.inner().nearby.found.iter().find(|(d, _)| d.link == text).map(|(d, doors)| (d.service.clone(), doors.clone()))).flatten().filter(|_| self.nearby_hook().is_some());
        let direct = service.is_some() && !self.sync_on();
        let mut tells = Vec::new();
        self.pair_begin(direct, |s, running, now| {
            let own = running.paired.as_ref().map(|p| &p.session);
            let mut admitting = match Admitting::scan(&text, name, own, &s.client.here(), Duration::from_micros(now.max(0) as u64)) {
                Ok(a) => a,
                Err(r) => {
                    refused = Some(r);
                    return None;
                }
            };
            match service.clone().filter(|_| direct) {
                Some(found) => {
                    let via = s.meet_directly(&mut admitting, found, &mut tells);
                    Some(Pair::Admitting { expires: now + crate::CODE_MS * 1000, meet_by: now + MEET_US, admitting: Box::new(admitting), via, approved: None, nearby: service })
                }
                None => {
                    let mut pair = s.admit_on_server(admitting, running.unix_offset, now);
                    if let Pair::Admitting { nearby, .. } = &mut pair {
                        *nearby = service;
                    }
                    Some(pair)
                }
            }
        });
        if let Some(reason) = refused.clone() {
            self.with(|_, inner, _| inner.pairing = PairingView::Refused { reason });
        }
        self.tell(tells);
        refused
    }

    /// The user confirmed on the device with the profiles; `keep_copy` is the answer to the first
    /// pairing's question. The key goes once the new device's user said yes too.
    pub fn pair_confirm(&self, keep_copy: bool) {
        if let PairingView::Confirm { confirmation } = self.pairing() {
            self.pair_confirm_displayed(confirmation, keep_copy);
        }
    }

    /// The prompt captured by a UI callback must still be the one on screen.
    pub fn pair_confirm_displayed(&self, displayed: Confirmation, keep_copy: bool) {
        if displayed.asks_keep_copy && self.wants_copy() != keep_copy {
            self.settings.change(|p| nori_settings::settings::StoredPrefs { sync_keep_copy: keep_copy, ..p.clone() });
        }
        let mut tells = Vec::new();
        self.with(|s, inner, now| {
            let Inner { presence, running, pairing, .. } = inner;
            let Some(running) = running.as_mut() else { return };
            if !matches!(pairing, PairingView::Confirm { confirmation } if *confirmation == displayed) {
                return;
            }
            let Some(Pair::Admitting { approved, via, .. }) = running.pair.as_mut() else { return };
            *approved = Some(keep_copy);
            if matches!(via, Via::Door { .. }) {
                *pairing = PairingView::Waiting { name: displayed.name, side: PairSide::Take };
            } else {
                s.admit(running, presence, pairing, now, &mut tells);
            }
        });
        self.tell(tells);
    }

    /// Where the nearby way of pairing and nearby jams reach the local network: the platform's mDNS; the
    /// pairing doors are nori-remote's.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn nearby_with(&self, mdns: Arc<dyn Nearby>) {
        self.nearby_over(mdns, Arc::new(nearby::LanDoors));
    }

    /// A pairing screen opened here (`on`) or closed: while open, it lists the devices nearby that wait to
    /// be paired ([`Syncing::nearby`]).
    pub fn pair_look(&self, on: bool) {
        let mut tells = Vec::new();
        let hook = self.nearby_hook();
        self.with(|_, inner, _| {
            let n = &mut inner.nearby;
            if n.looking == on {
                return;
            }
            n.looking = on;
            if !on {
                n.found.clear();
            }
            tells.extend(hook.map(|hook| Tell::Browse(hook, NearbyService::Pairing, on)));
        });
        self.tell(tells);
    }

    /// Join a Jam opened here (`on`) or closed: while open, it lists the jams shown to people nearby
    /// ([`Syncing::nearby_jams`]).
    pub fn jam_look(&self, on: bool) {
        let mut tells = Vec::new();
        let hook = self.nearby_hook();
        self.with(|_, inner, _| {
            let n = &mut inner.nearby;
            if n.jams_looking == on {
                return;
            }
            n.jams_looking = on;
            if !on {
                n.jams.clear();
            }
            tells.extend(hook.map(|hook| Tell::Browse(hook, NearbyService::Jam, on)));
        });
        self.tell(tells);
    }

    /// The platform's mDNS found `name`, a `service`, with TXT `txt`, resolved to addresses `hosts` and
    /// `port`.
    pub fn nearby_found(&self, service: NearbyService, name: String, txt: Vec<NearbyTxt>, hosts: Vec<String>, port: u16) {
        self.with(|_, inner, _| {
            let n = &mut inner.nearby;
            match service {
                NearbyService::Pairing => {
                    if !n.looking { return }
                    let Some(link) = nearby::code(&txt) else { return };
                    n.found.retain(|(d, _)| d.service != name);
                    if n.announced.as_ref() == Some(&link) || n.withdrawn.as_ref().is_some_and(|id| *id == nearby::pair_name(&link)) { return }
                    let Some((device, kind)) = crate::pairing::code_of(&link) else { return };
                    n.found.push((NearbyDevice { service: name, name: device, kind, link }, nearby::doors(&hosts, port)));
                }
                NearbyService::Jam => {
                    let Some(jam) = nearby::jam(name.clone(), &txt).filter(|_| n.jams_looking) else { return };
                    n.jams.retain(|j| j.service != name);
                    n.jams.push(jam);
                }
            }
        });
    }

    /// The platform's mDNS saw `name`, a `service`, go.
    pub fn nearby_lost(&self, service: NearbyService, name: String) {
        self.with(|_, inner, _| match service {
            NearbyService::Pairing => inner.nearby.found.retain(|(d, _)| d.service != name),
            NearbyService::Jam => inner.nearby.jams.retain(|j| j.service != name),
        });
    }

    /// The devices waiting to be paired that a pairing screen lists, by name: take one with
    /// [`Syncing::pair_take`], came [`Came::Nearby`].
    pub fn nearby(&self) -> Vec<NearbyDevice> {
        self.nearby_of(&self.inner())
    }

    /// The jams a device can join without their invite: those the group's other devices host, always, and
    /// those shown to people nearby while [`Syncing::jam_look`] is on.
    pub fn nearby_jams(&self) -> Vec<NearbyJam> {
        self.jams_of(&self.inner())
    }

    /// Stops the pairing under way, or forgets how the last one ended.
    pub fn pair_cancel(&self) {
        self.with(|_, inner, _| {
            if let Some(link) = inner.running.as_mut().and_then(|r| r.pair.take()).as_ref().and_then(Pair::link) {
                link.leave_all();
            }
            inner.pairing = PairingView::Idle;
        });
    }
}

/// Pairing's helpers, outside the bindings.
impl Syncing {
    fn approve_join(&self, merge: Option<&str>) {
        let mut tells = Vec::new();
        self.with(|s, inner, now| {
            let name = match (&inner.pairing, merge) {
                (PairingView::Join { name, .. }, None) => name.clone(),
                (PairingView::Merge { name, words, side: PairSide::Show }, Some(shown)) if words.join(" ") == shown => {
                    let Some(running) = inner.running.as_mut() else { return };
                    let reason = match running.paired.as_ref() {
                        Some(p) if p.link.room(&p.session.room()) != Some(RoomState::Open) => Some(PairingRefused::Server { reason: Refusal::Unavailable }),
                        Some(p) if p.session.can_merge_group() => None,
                        Some(p) => p.session.missing_key().map(|name| PairingRefused::MissingKey { name }).or(Some(PairingRefused::Gone)),
                        _ => Some(PairingRefused::Gone),
                    };
                    if let Some(reason) = reason {
                        if let Some(link) = running.pair.take().as_ref().and_then(Pair::link) { link.leave_all(); }
                        inner.pairing = PairingView::Refused { reason };
                        return;
                    }
                    name.clone()
                }
                (PairingView::Merge { words, side: PairSide::Take, .. }, Some(shown)) if words.join(" ") == shown => {
                    let Inner { presence, running, pairing, .. } = inner;
                    let Some(running) = running.as_mut() else { return };
                    let Some(Pair::Admitting { approved, .. }) = &mut running.pair else { return };
                    *approved = Some(false);
                    return s.admit(running, presence, pairing, now, &mut tells);
                }
                _ => return,
            };
            let Some(Pair::Joining { joining, via, .. }) = inner.running.as_mut().and_then(|r| r.pair.as_mut()) else { return };
            let server = match &*via {
                Via::Door { link, .. } => link.as_ref(),
                Via::Server(link) => Some(link),
                Via::Nearby { .. } => None,
            };
            let direct = Direct::new(server.map(|l| l as &dyn Relay));
            if joining.accept(&direct) {
                let answer = direct.answer();
                match via {
                    Via::Door { outbox, .. } => outbox.extend(answer),
                    Via::Nearby { service, doors, asking, poll_at } => {
                        *asking = true;
                        *poll_at = None;
                        if let Some(hook) = s.nearby_hook() {
                            tells.push(Tell::NearbySend(hook, service.clone(), doors.clone(), answer));
                        }
                    }
                    Via::Server(_) => {}
                }
                inner.pairing = PairingView::Waiting { name, side: PairSide::Show };
            }
        });
        self.tell(tells);
    }

    fn jams_of(&self, inner: &Inner) -> Vec<NearbyJam> {
        let group = inner.running.as_ref().and_then(|r| r.paired.as_ref()).map(|p| p.session.jams()).unwrap_or_default();
        let mut jams: Vec<NearbyJam> = group.into_iter().map(|(device, host, link)| NearbyJam { service: device, host, link }).collect();
        // One of the group's shown to people nearby too is found both ways.
        jams.extend(inner.nearby.jams.iter().filter(|j| !jams.iter().any(|g| g.link == j.link)).cloned().collect::<Vec<_>>());
        jams
    }

    /// The sync server a pairing meets on: the one the settings name, which a typed code is looked for
    /// on and a shown code waits on.
    fn wants_copy(&self) -> bool {
        self.settings.with_prefs(|p| p.sync_keep_copy).unwrap_or(true)
    }

    /// A group of this device alone goes to the server the settings name: nobody is left behind, and the
    /// next device paired meets it there.
    fn follow_server(&self, inner: &mut Inner, now: i64) {
        let Inner { presence, running, .. } = inner;
        let Some(running) = running.as_mut().filter(|r| r.pair.is_none()) else { return };
        let server = self.pairing_server();
        let Some(mut p) = running.paired.take_if(|p| p.session.alone() && !auth::same_server(p.session.server(), &server)) else { return };
        p.session.moved_alone(&p.link, server, (now + running.unix_offset) / 1000);
        p.link.leave_all();
        running.paired = Some(self.paired(p.session, running, presence, now, GroupStart::JustPaired));
        self.see_off(running, now);
    }

    fn pairing_server(&self) -> String {
        self.settings.with_prefs(|p| p.sync_server.clone()).flatten().unwrap_or_else(|| crate::NORI_SERVER.into())
    }

    /// Meets the device whose code `admitting` read in its meeting room on the code's server.
    fn admit_on_server(&self, admitting: Admitting, unix_offset: i64, now: i64) -> Pair {
        let link = self.link(admitting.server(), unix_offset, now);
        admitting.check(&link);
        Pair::Admitting { expires: now + crate::CODE_MS * 1000, meet_by: now + MEET_US, admitting: Box::new(admitting), via: Via::Server(link), approved: None, nearby: None }
    }
}

/// Remote control's side of the group room, for the core.
impl Syncing {
    /// The user acted on another device of the group. A press ends a transport backoff at once.
    /// On a live socket, a quick reply to the command also serves as the connection check.
    pub fn acted(&self, command: Option<u64>) {
        self.with(|_, inner, _| {
            if let Some(p) = inner.running.as_ref().and_then(|r| r.paired.as_ref()).filter(|p| !p.resting) {
                p.link.check_route(command);
            }
        });
    }

    /// An answer from the device that was sent the command, over this group's connection.
    pub fn answered(&self, command: u64) {
        self.with(|_, inner, _| {
            if let Some(p) = inner.running.as_ref().and_then(|r| r.paired.as_ref()) {
                p.link.answered(command);
            }
        });
    }

    /// The invite of the jam this device hosts, or that it hosts none: the group's other devices list it
    /// ([`Syncing::nearby_jams`]), shown to people nearby or not.
    pub fn jam_hosted(&self, link: Option<String>) {
        self.with(|_, inner, _| inner.nearby.hosted = link);
    }

    /// Shows the jam this device hosts to people nearby, as hosted by `host` with invite `link`, or stops
    /// (None): announced while shown, wherever this device has a local network.
    pub fn jam_nearby(&self, shown: Option<(String, String)>) {
        self.with(|_, inner, _| inner.nearby.jam = shown);
    }

    /// Attaches `room`, the remote of profile `local` (its id here), which says it is `card`: while the
    /// device is in its group room and the profile syncs, it hears what the group's devices with that
    /// profile open say, and what it says reaches them. The group's devices with another profile open
    /// list it with `card`. Replaces the one attached before.
    pub fn remote_open(&self, local: String, room: Arc<dyn RemoteRoom>, card: serde_json::Value) {
        self.with(|_, inner, _| inner.remote = Some(Attached { playing: false, local, room, card, in_room: None, left_as: None, lan_secret: None }));
    }

    /// One bit on the paired device card, only changed at play and pause. The queue stays
    /// scoped to the open profile.
    pub fn remote_playing(&self, room: &Arc<dyn RemoteRoom>, playing: bool) {
        self.with(|_, inner, _| {
            if let Some(a) = inner.remote.as_mut().filter(|a| Arc::ptr_eq(&a.room, room)) {
                a.playing = playing;
            }
        });
    }

    /// The listener explicitly picked a playing device. Recheck that it still plays and has a
    /// matching profile here before asking this client to reopen that profile.
    pub fn remote_follow(&self, local: &str, device: &str) {
        let mut tells = Vec::new();
        self.with(|s, inner, _| {
            if inner.remote.as_ref().is_none_or(|a| a.local != local) { return }
            let Some(p) = inner.running.as_ref().and_then(|r| r.paired.as_ref()) else { return };
            if let Some(profile) = p.session.playing_profile(device) {
                s.open(profile, &mut tells);
            }
        });
        self.tell(tells);
    }

    /// Detaches the remote attached, if it is `room`.
    pub fn remote_close(&self, room: &Arc<dyn RemoteRoom>) {
        self.with(|_, inner, _| {
            if inner.remote.as_ref().is_some_and(|a| Arc::ptr_eq(&a.room, room)) {
                inner.remote = None;
            }
        });
    }

    /// One snapshot for a whole queue. A member that stopped syncing has no shared identity.
    pub fn remote_sources(&self, profile: &str, members: impl Iterator<Item = String>) -> Vec<(String, String)> {
        let inner = self.inner();
        let Some(p) = inner.running.as_ref().and_then(|r| r.paired.as_ref()) else { return Vec::new() };
        if p.session.sync_id(profile).is_none() {
            return Vec::new();
        }
        members.filter_map(|local| {
            let shared = p.session.sync_id(&local)?;
            Some((local, format!("sync:{shared}")))
        }).collect()
    }

    /// The group's devices in the room that play profile `local` (its id here) but have another one
    /// open for remote control, with who their remote control says it is.
    pub fn remote_elsewhere(&self, local: &str) -> Vec<Elsewhere> {
        let kind = self.settings.with_prefs(|p| p.servers.iter().find(|s| s.id == local).map(|s| s.kind.clone())).flatten();
        let inner = self.inner();
        let Some((p, kind)) = inner.running.as_ref().and_then(|r| r.paired.as_ref()).zip(kind) else { return Vec::new() };
        p.session.sync_id(local).map(|id| p.session.elsewhere(id, &kind)).unwrap_or_default()
    }

    /// The synced local-files profiles whose music is on this device, by their ids here: their libraries are
    /// this device's to serve, whichever profile is open.
    pub fn own_libraries(&self) -> Vec<String> {
        let inner = self.inner();
        inner.running.as_ref().and_then(|r| r.paired.as_ref()).map(|p| p.session.own_libraries()).unwrap_or_default()
    }

    /// The group's devices in the room that have one of `profiles` (ids here) open, by group id, each with
    /// that profile.
    pub fn remote_readers(&self, profiles: &[String]) -> Vec<(String, String)> {
        let inner = self.inner();
        let Some(p) = inner.running.as_ref().and_then(|r| r.paired.as_ref()) else { return Vec::new() };
        p.session.readers().into_iter().filter(|(_, local)| profiles.contains(local)).collect()
    }

    /// What a device with synced profile `local` open signs its asks of a library with and seals them by,
    /// whichever profile is open here ([`Syncing::lan_secret`], [`Syncing::library_key`]).
    pub fn library_access(&self, local: &str) -> Option<(String, crate::LibraryKey)> {
        let inner = self.inner();
        let session = &inner.running.as_ref()?.paired.as_ref()?.session;
        let id = session.sync_id(local)?;
        Some((session.key().lan_secret(id), crate::LibraryKey::new(session.key(), id)))
    }

    /// Asks device `device` (its group id) to open profile `local` (its id here) for remote control;
    /// false when the profile does not sync or the device is not in the room.
    pub fn remote_switch(&self, local: &str, device: &str) -> bool {
        self.with(|_, inner, _| {
            let Some(p) = inner.running.as_ref().and_then(|r| r.paired.as_ref()).filter(|p| !p.resting) else { return false };
            p.session.sync_id(local).is_some_and(|id| p.session.switch(&p.link, device, id))
        })
    }

    /// Says remote control's `message` for profile `local` (its id here) to device `to` (its group id),
    /// or to every device with the same profile open; false when it cannot go: not in the room, the
    /// profile does not sync, or `to` is not there. It goes whether a remote is attached or not, so a
    /// remote's last word goes after it was detached, and after the profile stopped syncing, as the
    /// identity it was in the room with.
    pub fn remote_say(&self, local: &str, to: Option<String>, message: serde_json::Value) -> bool {
        self.remote_message(local, to, message, None)
    }

    /// A page of a long library read can wait. If it would exhaust this socket's
    /// allowance, send the reader a small reply telling it when to ask again.
    pub fn remote_page(&self, local: &str, to: String, message: serde_json::Value, wait: impl Fn(u32) -> serde_json::Value) -> bool {
        self.remote_message(local, Some(to), message, Some(&wait))
    }

    /// The reader has a frame limit too. Leave room for an ordinary page request.
    pub fn page_wait_ms(&self) -> Option<u32> {
        let inner = self.inner();
        let p = inner.running.as_ref()?.paired.as_ref()?;
        p.link.page_wait(&p.session.room(), Syncing::now(&inner), 1, 512)
    }

    fn remote_message(&self, local: &str, to: Option<String>, message: serde_json::Value, wait: Option<&dyn Fn(u32) -> serde_json::Value>) -> bool {
        self.with(|_, inner, now| {
            let Some(p) = inner.running.as_ref().and_then(|r| r.paired.as_ref()).filter(|p| !p.resting && p.link.room(&p.session.room()) == Some(RoomState::Open)) else { return false };
            let left_as = inner.remote.as_ref().filter(|a| a.local == local).and_then(|a| a.left_as.clone());
            let Some(profile) = p.session.sync_id(local).map(str::to_string).or(left_as) else { return false };
            let said = p.session.remote_say(&p.link, to.as_deref(), &profile, message, |frames, bytes| {
                let wait = wait?;
                p.link.page_wait(&p.session.room(), now, frames, bytes).map(wait)
            });
            if said && inner.clock.as_mut().is_some_and(|c| c.asks(now)) {
                p.link.sample_group_clock(&p.session.room(), 1);
            }
            said
        })
    }

    /// The sync server's clock less the clock this device's executors read, µs, once the server told it
    /// in the room remote control is in.
    pub fn server_clock(&self) -> Option<i64> {
        self.inner().clock.map(|c| c.offset)
    }

    /// What the group's devices with profile `local` open sign their requests to each other's LAN doors
    /// with and announce them by; None without another device in the group, or while the profile does not sync.
    pub fn lan_secret(&self, local: &str) -> Option<String> {
        let inner = self.inner();
        inner.remote.as_ref().filter(|a| a.local == local)?.lan_secret.clone()
    }

    /// A library request never uses the LAN signing key to encrypt its content.
    pub fn library_key(&self, local: &str) -> Option<crate::LibraryKey> {
        let inner = self.inner();
        inner.remote.as_ref().filter(|a| a.local == local)?;
        let session = &inner.running.as_ref()?.paired.as_ref()?.session;
        Some(crate::LibraryKey::new(session.key(), session.sync_id(local)?))
    }

    /// What seals a jam handed to another device of the group with profile `local` (its id here) open.
    pub fn handoff_key(&self, local: &str) -> Option<crate::HandoffKey> {
        let inner = self.inner();
        let session = &inner.running.as_ref()?.paired.as_ref()?.session;
        Some(crate::HandoffKey::new(session.key(), session.sync_id(local)?))
    }

    /// The invite of the jam device `device` (its group id) of the group hosts, as it told the group.
    pub fn jam_of(&self, device: &str) -> Option<String> {
        let inner = self.inner();
        let jams = inner.running.as_ref()?.paired.as_ref()?.session.jams();
        jams.into_iter().find(|(id, _, _)| id == device).map(|(_, _, link)| link)
    }

    /// What this device says first to a device of its group it reaches on the network, through that
    /// device's LAN door; None while not paired.
    pub fn direct_hello(&self) -> Option<Vec<u8>> {
        let here = self.client.here();
        let inner = self.inner();
        Some(inner.running.as_ref()?.paired.as_ref()?.session.direct_hello(&here))
    }

    /// What a device of the group reached on the network said ([`Syncing::direct_hello`] and what
    /// followed it); what to say back to it. Profile sync takes it as it takes what comes through the
    /// server, so the group's devices on one network sync without the server too.
    pub fn direct_heard(&self, payloads: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
        self.direct_reply(payloads).1
    }

    /// Like [`Self::direct_heard`], also returning the group id when the peer introduced itself.
    pub fn direct_reply(&self, payloads: Vec<Vec<u8>>) -> (Option<String>, Vec<Vec<u8>>) {
        let here = self.client.here();
        let mut tells = Vec::new();
        let answer = self.with(|s, inner, now| {
            let unix_ms = Syncing::unix_ms(inner, now);
            let Some(p) = inner.running.as_mut().and_then(|r| r.paired.as_mut()) else { return (None, Vec::new()) };
            let (out, device, answer) = p.session.direct(&p.link, payloads, &s.settings, &here, unix_ms);
            s.outcome(out, &mut tells);
            (device, answer)
        });
        self.tell(tells);
        answer
    }

    /// This device's id in its group; None while not paired.
    pub fn device(&self) -> Option<String> {
        let inner = self.inner();
        Some(inner.running.as_ref()?.paired.as_ref()?.session.group().device.clone())
    }
}

impl Syncing {
    /// What `device` (a group id) is called now, if the user ever renamed it.
    pub fn name_given(&self, device: &str) -> Option<String> {
        self.inner().running.as_ref()?.paired.as_ref()?.session.name_given(device)
    }

    /// The name the user chose for this device.
    pub fn my_chosen_name(&self) -> Option<String> {
        let inner = self.inner();
        inner.running.as_ref()?.paired.as_ref()?.session.my_chosen_name()
    }

    /// Enters jam room `room` on sync server `server` for `jam`, which hears what is said there, sync
    /// starting for it if it does not run, paired or not. `hosting`: this device hosts it, and holds its
    /// connection paused in the background as long as a phone holds one, with keep-alives about once a
    /// minute. Replaces the jam entered before.
    pub fn jam_open(&self, server: String, room: RoomName, hosting: bool, jam: Arc<dyn JamRoom>) {
        self.with(|s, inner, _| {
            if inner.running.is_none() {
                s.start(inner, GroupStart::Resume);
            }
            let now = Syncing::now(inner);
            let resting = !inner.presence.wants(now);
            let running = inner.running.as_mut().expect("started");
            if let Some(old) = running.jam.take() {
                old.link.leave_all();
            }
            let link = s.link(&server, running.unix_offset, now);
            if !resting {
                link.join(&room, RoomKind::Jam);
            }
            running.jam = Some(InJam { link, room, jam, hosting, resting, entered: false, share_wake_us: now });
        });
    }

    /// Says `payload` (sealed) in the jam's room, to member `to` or everyone else; false when it cannot go:
    /// not in the room now.
    pub fn jam_say(&self, to: Option<u32>, payload: Vec<u8>) -> bool {
        self.with(|_, inner, _| {
            let Some(j) = inner.running.as_ref().and_then(|r| r.jam.as_ref()).filter(|j| !j.resting && j.link.room(&j.room) == Some(RoomState::Open)) else { return false };
            let to = to.map_or(crate::room::To::Everyone, |m| crate::room::To::Member(crate::room::Member(m)));
            j.link.send(&j.room, to, payload);
            true
        })
    }

    /// Asks the sync server's clock in the jam's room; the jam hears it as [`JamHeard::Clock`].
    pub fn jam_time(&self) {
        self.with(|_, inner, _| {
            if let Some(j) = inner.running.as_ref().and_then(|r| r.jam.as_ref()).filter(|j| !j.resting) {
                j.link.ask_time(&j.room);
            }
        });
    }

    /// Leaves the jam's room, if it is `jam`'s.
    pub fn jam_close(&self, jam: &Arc<dyn JamRoom>) {
        self.with(|_, inner, _| {
            let Some(r) = inner.running.as_mut() else { return };
            if r.jam.as_ref().is_some_and(|j| Arc::ptr_eq(&j.jam, jam)) {
                r.jam.take().iter().for_each(|j| j.link.leave_all());
            }
        });
    }

    /// Starts a pairing that `begin` sets up, sync starting for it if it does not run; with sync off,
    /// only one that needs no server (`nearby`).
    fn pair_begin(&self, nearby: bool, begin: impl FnOnce(&Syncing, &Running, i64) -> Option<Pair>) {
        self.with(|s, inner, _| {
            // Only dismissal or completion can release a prompt for another pairing link.
            if matches!(inner.pairing, PairingView::Confirm { .. } | PairingView::Join { .. } | PairingView::Merge { .. } | PairingView::Merging { .. } | PairingView::Waiting { .. }) {
                return;
            }
            if !s.sync_on() && !nearby {
                inner.pairing = PairingView::Refused { reason: PairingRefused::SyncOff };
                return;
            }
            if inner.running.is_none() {
                s.start(inner, GroupStart::Resume);
            }
            let now = Syncing::now(inner);
            let running = inner.running.as_mut().expect("started");
            if let Some(link) = running.pair.take().as_ref().and_then(Pair::link) {
                link.leave_all();
            }
            running.pair_group = running.paired.as_ref().map(|p| p.session.room());
            running.pair = begin(s, running, now);
            if let Some(pair) = running.pair.as_mut() {
                pair.requested();
                inner.pairing = PairingView::Starting;
            }
        });
    }

    /// The device holds its connection again if it let go and wants it now.
    fn come_back(&self, inner: &mut Inner, now: i64) {
        // A jam needs the server, not sync: it comes back with sync off too.
        let wants = inner.presence.wants(now);
        let sync_on = self.sync_on();
        if let Some(p) = inner.running.as_mut().and_then(|r| r.paired.as_mut()).filter(|p| p.resting && wants && sync_on) {
            p.resting = false;
            p.session.connect(&p.link);
        }
        if let Some(j) = inner.running.as_mut().and_then(|r| r.jam.as_mut()).filter(|j| j.resting && wants) {
            j.resting = false;
            j.link.join(&j.room, RoomKind::Jam);
        }
        self.look_home(inner, now);
    }

    fn room_tells(&self) -> MutexGuard<'_, RoomTells> {
        self.room_tells.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tells the rooms what waits for them, unless a thread is at it: that one tells this too. It is not
    /// waited for, as what it is telling may need a lock held here.
    fn tell_rooms(&self) {
        /// A panic in a room must not keep the rest from ever being told.
        struct Turn<'a>(&'a Syncing);
        impl Drop for Turn<'_> {
            fn drop(&mut self) {
                if std::thread::panicking() {
                    self.0.room_tells().telling = false;
                }
            }
        }
        if std::mem::replace(&mut self.room_tells().telling, true) {
            return;
        }
        let _turn = Turn(self);
        loop {
            let next = {
                let mut rooms = self.room_tells();
                let next = rooms.waiting.pop_front();
                // Under the same lock as the look: what comes after it starts a turn of its own.
                rooms.telling = next.is_some();
                next
            };
            let Some(next) = next else { return };
            self.tell(vec![next]);
        }
    }

    fn tell(&self, tells: Vec<Tell>) {
        for t in tells {
            match t {
                Tell::Profiles(p) => self.client.profiles(p),
                Tell::Event(e) => {
                    // Finish recording the removal on disk before telling the client, outside the
                    // sync lock. A restart must not reopen a group that removed this device.
                    if matches!(e, SyncEvent::Unpaired { .. }) { self.settings.writer.flush(); }
                    self.client.event(e);
                }
                Tell::Changed => self.client.changed(),
                Tell::PairDoor(lan, open) => self.pair_door(&lan, open),
                Tell::ShowCode(lan, code) => self.show_code(&lan, code),
                Tell::Announce(lan, service, what) => lan.mdns.announce(service, what),
                Tell::Browse(lan, service, on) => lan.mdns.browse(service, on),
                Tell::NearbySend(lan, service, doors, said) => {
                    let me = self.me.clone();
                    lan.doors.send(doors, said, Box::new(move |answer| {
                        if let Some(me) = me.upgrade() {
                            me.nearby_reached(service, answer);
                        }
                    }));
                }
                Tell::Remote(room, ToRemote::Ready(device)) => room.ready(device),
                Tell::Remote(room, ToRemote::InRoom(now)) => room.in_room(now),
                Tell::Remote(room, ToRemote::Keyed) => room.keyed(),
                Tell::Remote(room, ToRemote::Clock) => room.clock_changed(),
                Tell::Remote(room, ToRemote::Changed(targets)) => room.changed(targets),
                Tell::Remote(room, ToRemote::Heard { device, message }) => room.heard(device, message),
                Tell::Remote(room, ToRemote::Asked { profile, device, message }) => room.asked(profile, device, message),
                Tell::Remote(room, ToRemote::Left { device }) => room.left(device),
                Tell::Remote(room, ToRemote::Gone { device }) => room.gone(device),
                Tell::Remote(room, ToRemote::Elsewhere) => room.elsewhere(),
                Tell::Jam(jam, heard) => jam.heard(heard),
            }
        }
    }
}

/// Whether a jam's connection sends keep-alives of its own now: whenever a group's would, and on the
/// host's phone paused in the background too, while it holds the connection.
fn jam_pings(p: &Presence, j: &InJam) -> bool {
    p.pings() == Pings::Timer || (j.hosting && p.pings() == Pings::None)
}

/// What a jam's room said, as the jam hears it; None for what is not the jam's (a kept copy).
fn jam_heard(received: Received) -> Option<JamHeard> {
    let heard = match received {
        Received::Event(h) => h,
        Received::Time { offset_us, rtt_us, .. } => return Some(JamHeard::Clock { offset_us, rtt_us }),
    };
    Some(match heard {
        Heard::Joined { me, members, .. } => JamHeard::Entered { me: me.0, members: members.into_iter().map(|m| m.0).collect() },
        Heard::Arrived { member, .. } => JamHeard::Arrived { member: member.0 },
        Heard::Left { member, .. } => JamHeard::Left { member: member.0 },
        Heard::Message { from, payload, .. } => JamHeard::Said { from: from.0, payload },
        Heard::Time { .. } | Heard::Closed { .. } | Heard::Refused { .. } | Heard::Copy { .. } | Heard::Retired { .. } | Heard::OffMarker { .. } | Heard::CopyChanged { .. } | Heard::CopyOff { .. } => return None,
    })
}

/// The timer task: sleeps until the next thing due, or until something changes what that is.
async fn timers(me: Weak<Syncing>, tasks: Arc<dyn Tasks>, wake: Arc<Notify>, stop: Arc<AtomicBool>) {
    loop {
        let woken = wake.notified();
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Some(s) = me.upgrade() else { return };
        let due = s.next_due(&s.inner());
        let profiles = s.profiles_changed.load(Ordering::Relaxed);
        drop(s);
        let now = tasks.now_us();
        match due {
            _ if profiles => {}
            Some(at) if at <= now => {}
            Some(at) => {
                let sleep = tasks.sleep(nori_time::Duration::from_micros((at - now) as u64));
                if let Either::Right(_) = select(sleep, std::pin::pin!(woken)).await {
                    continue;
                }
            }
            None => {
                woken.await;
                continue;
            }
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Some(s) = me.upgrade() else { return };
        s.tick();
    }
}

#[cfg(test)]
mod tests;
