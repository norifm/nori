//! Remote control over a client (nori-remote has the protocol). A [`Remote`] exists only while
//! remote control is switched on; it polls the relay only
//! while it serves (this device is controllable, and plays, shows the app or was paused less than the
//! engine's long pause), watches (a device picker is open),
//! mirrors the account's active device, and holds each poll up to [`HOLD_MS`], so a quiet
//! device wakes about once a minute. Nearby devices are reached through their LAN door instead of the relay.
//!
//! One device of the account plays at a time: the active one. This one is it until a transfer moves the
//! playback elsewhere ([`Remote::pick`], or another device's transfer); it then mirrors that device
//! ([`Remote::active`]) until playback comes back, a transfer moves it on, or the device goes. While it
//! mirrors, it keeps learning how the device's clock stands to its own (nori-remote's clock.rs): a burst
//! of time exchanges, then one every quarter minute, so the playhead shown is the one heard there.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::ops::Range;
use std::sync::Arc;
use futures_util::future::{select, Either};
use nori_tasks::{Notify, Tasks};
use nori_time::Duration;

use nori_remote::clock::{self, ClockSync};
use nori_remote::device::admit;
use nori_remote::lan::{self, Door};
use nori_player::engine::Plan;
use nori_player::transport::IDLE_RELEASE_MS;
use nori_player::types::TransitionPlan;
use crate::race::LyricsPick;
use nori_remote::wire::{Answer, Body, CastOutput, DeviceKind, DeviceState, Entry, Member, Mix, Obeyed, Op, Outgoing, Refusal, Room, SongLyrics, HOLD_MS};
use parking_lot::Mutex;

use crate::client::Client;
use crate::transport::{self, Exchange, NetError};
use crate::{db, Param, Song};
use nori_settings::settings_store::Settings;

mod pairing;
pub use pairing::{pairing_name, pairing_valid, PairedDevice, PairedReach};
pub use nori_remote::lan::PairError;

/// The frames, for clients that speak them (the terminal and desktop host).
pub use nori_remote::wire;
/// The invite's QR code, for clients that draw it themselves.
pub use nori_remote::{position_now, qr_code, QrCode};
/// Android's pairing scanner reads camera frames with it.
pub use nori_remote::qr_read;

/// Songs before and after the current one a published state lists.
const ENTRIES_BEFORE: usize = 10;
const ENTRIES_AFTER: usize = 40;

/// Songs a controller asks for at a time beyond that window, and the most a device answers with.
const PAGE: u32 = 100;
const PAGE_MAX: u32 = 200;

/// Back this far into a song, a controller's previous restarts it rather than going to the song before
/// (as the player's own rule does, before the device's next state says what it did).
const PREVIOUS_RESTARTS_MS: i64 = 3_000;

/// After a failed poll, the relay is asked again this much later, twice as late after each further
/// failure up to [`RETRY_MAX_MS`] (or at once when the network is back).
const RETRY_MS: u64 = 30_000;
const RETRY_MAX_MS: u64 = 300_000;

/// The longest [`Remote::sent`] waits for the sends queued before stopping (leaving the relay among them).
const SENT_WAIT_MS: u64 = 3_000;

/// How long a send waits for its answer.
const SEND_TIMEOUT_MS: u32 = 15_000;
/// How long a send to a nearby device's door waits: one on this network answers at once, and what it
/// does not take goes through the relay next.
const DOOR_TIMEOUT_MS: u32 = 3_000;
/// Commands remembered as taken ([`Inner::taken`]).
const TAKEN_KEPT: usize = 64;

/// A held poll's own timeout: the hold plus the way there and back.
const POLL_TIMEOUT_MS: u32 = HOLD_MS + 15_000;

/// A published position this close to where the last one runs on to is not sent again.
const POSITION_SLACK_MS: i64 = 5;

/// Time exchanges of a burst go out this far apart: more than most round trips through a relay, so an
/// answer does not wait behind the one before.
const BURST_GAP_MS: u64 = 250;

/// How long a command sent to the mirrored device shows as foreseen while the device does not say it
/// carried it out: an older device never says, and one that could not hear it falls back to its state.
const FORESEEN_US: i64 = 3_000_000;

/// What the platform's player does for the remote control.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait RemotePlayer: Send + Sync {
    /// Carries out an op the core admitted: never a transfer.
    fn apply(&self, op: Op);
}

/// Told whenever the devices, their states or a refusal changed; the platform reads them again.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait RemoteShown: Send + Sync {
    fn changed(&self);
    /// The account's library favorites changed on another device.
    fn marks_changed(&self);
}

/// The platform's mDNS (NsdManager on Android, mdns-sd on the desktop).
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait Discovery: Send + Sync {
    /// Announces this device's door ([`nori_remote::lan::SERVICE`]), or withdraws it (None).
    fn announce(&self, door: Option<Announcement>);
    /// Looks for other doors while on, reporting them to [`Remote::lan_found`] and [`Remote::lan_lost`].
    fn browse(&self, on: bool);
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Announcement {
    /// The service instance name.
    pub name: String,
    pub port: u16,
    pub txt: Vec<Param>,
}

/// This device as others list it.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct RemoteMe {
    pub name: String,
    pub kind: DeviceKind,
}

/// The platform player's side of a published state; the queue's side is the core's.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Playing {
    pub playing: bool,
    /// Waiting for the song's bytes while it should play.
    pub buffering: bool,
    pub mixing: bool,
    /// The queue entry mixed out of, even after the incoming song becomes current.
    pub mix_from: Option<u32>,
    pub mix_position_ms: i64,
    pub mix_rate: f32,
    pub position_ms: i64,
    /// Song ms per real ms: the speed times a mix's tempo (the engine's `Status::pace`).
    pub rate: f32,
    /// The list index heard: the queue's own current song moves only once the player says it arrived.
    pub index: Option<u32>,
    /// The media volume, 0 to 100, when it can be set.
    pub volume: Option<u8>,
}

impl Default for Playing {
    fn default() -> Self {
        Playing { playing: false, buffering: false,
            mixing: false,
            mix_from: None,
            mix_position_ms: 0,
            mix_rate: 1.0, position_ms: 0, rate: 1.0, index: None, volume: None }
    }
}

/// Another device of the account, as a picker lists it.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct RemoteDevice {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub state: Option<DeviceState>,
    /// The song it plays, while it plays or is the account's active device: one another took over from
    /// keeps its queue, but plays none of it.
    pub now: Option<Entry>,
    /// How long ago `state` arrived (`nori_remote::position_now`).
    pub age_ms: i64,
    /// Reached on this network rather than through the relay.
    pub nearby: bool,
    /// Its answer to the last command sent to it, when it refused.
    pub refused: Option<Refusal>,
}

/// A speaker or such another device casts to, as a picker lists it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ReachedOutput {
    /// The device it plays through.
    pub device: String,
    pub via: String,
    pub output: CastOutput,
}

/// What `devices` reach and this device, which casts to `own` itself, does not; each output once,
/// through the `active` device where it reaches it, else the first.
fn reached(own: &[CastOutput], devices: &[RemoteDevice], active: Option<&str>) -> Vec<ReachedOutput> {
    let same = |a: &CastOutput, b: &CastOutput| a.plugin == b.plugin && a.id == b.id;
    let mut out: Vec<ReachedOutput> = Vec::new();
    let (first, rest): (Vec<_>, Vec<_>) = devices.iter().partition(|d| Some(d.id.as_str()) == active);
    for d in first.into_iter().chain(rest) {
        for o in d.state.iter().flat_map(|s| &s.outputs) {
            if !own.iter().any(|m| same(m, o)) && !out.iter().any(|r| same(&r.output, o)) {
                out.push(ReachedOutput { device: d.id.clone(), via: d.name.clone(), output: o.clone() });
            }
        }
    }
    out
}

/// The account's active device while it is another one: what this device mirrors in its own player.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Mirror {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    /// The queue in play order, as far as it is known here: the whole of it once its pages are in.
    pub rows: Vec<MirrorRow>,
    /// The row playing.
    pub at: Option<u32>,
    /// Songs in the device's queue.
    pub len: u32,
    /// The queue's revision, for [`Op::Jump`], [`Op::Remove`] and [`Op::Move`].
    pub rev: u64,
    pub playing: bool,
    pub buffering: bool,
    pub mixing: bool,
    /// Where the song was at `at_us`; it runs on at `rate` from there while `playing`.
    pub position_ms: i64,
    /// Song ms per real ms there; zero while paused or waiting for audio.
    pub rate: f64,
    /// When the device's listener heard `position_ms`, on this device's clock (`nori_remote::clock::now_us`,
    /// Android's `SystemClock.elapsedRealtimeNanos` / 1000).
    pub at_us: i64,
    pub shuffle: bool,
    pub repeat: u8,
    /// The rows the next and previous buttons go to; None when they go nowhere.
    pub next: Option<u32>,
    pub previous: Option<u32>,
    /// The device's volume, 0 to 100, when it can be set.
    pub volume: Option<u8>,
    /// Its answer to the last command sent to it, when it refused.
    pub refused: Option<Refusal>,
}

/// The volume keys' step over a mirrored device's 0 to 100.
const VOLUME_KEY_STEP: u8 = 5;
/// The steps a system volume panel shows a mirrored device's volume in: one per volume key press.
const VOLUME_STEPS: u8 = 100 / VOLUME_KEY_STEP;

/// [`Mirror::next`] and [`Mirror::previous`] from row `at` of `rows` known, of `len` songs: repeat-one
/// skips like repeat-all (`Playlist::next`), and they wrap only once every row is known.
fn skips(at: Option<u32>, rows: u32, len: u32, repeat: u8) -> (Option<u32>, Option<u32>) {
    let Some(at) = at else { return (None, None) };
    let wraps = repeat != nori_player::playlist::REPEAT_OFF && rows == len;
    let next = (at + 1 < rows).then_some(at + 1).or(wraps.then_some(0));
    let previous = at.checked_sub(1).or(wraps.then(|| rows - 1));
    (next, previous)
}

impl Mirror {
    /// Where the song is at `now_us` on this device's clock, within the song.
    pub fn position_at(&self, now_us: i64) -> i64 {
        let pace = if self.playing { self.rate } else { 0.0 };
        let duration = self.at.and_then(|a| self.rows.get(a as usize)).map_or(0, |r| r.song.duration);
        nori_remote::run_on(self.position_ms, (now_us - self.at_us) as f64 / 1000.0, pace, duration)
    }

    /// Where the song is now: what the device's listener hears at this moment.
    pub fn position_now(&self) -> i64 {
        self.position_at(clock::now_us())
    }

    /// How long ago the device's listener heard `position_ms`, ms.
    pub fn heard_ago_ms(&self) -> i64 {
        (clock::now_us() - self.at_us) / 1000
    }

    /// The volume a press of a volume key sets the device to: the next step of [`VOLUME_KEY_STEP`] up or
    /// down, within 0 to 100. None when its volume cannot be set, and the key is this device's own.
    pub fn volume_key(&self, up: bool) -> Option<u8> {
        let now = self.volume?.min(100);
        let below = now - now % VOLUME_KEY_STEP;
        Some(if up { (below + VOLUME_KEY_STEP).min(100) } else if below == now { now.saturating_sub(VOLUME_KEY_STEP) } else { below })
    }

    /// The device's volume as the nearest of [`VOLUME_STEPS`]; None when its volume cannot be set.
    pub fn volume_step(&self) -> Option<u8> {
        self.volume.map(|v| (v.min(100) + VOLUME_KEY_STEP / 2) / VOLUME_KEY_STEP)
    }

    /// What a press of the system's media controls showing the device asks of it. A Bluetooth play or
    /// pause asks nothing: none of the device's sound comes through the accessory from here, and a headset
    /// joined to that device as well plays and pauses this one by itself as it switches between the two.
    pub fn system_press(&self, press: Press, on: PressedOn) -> Option<Op> {
        match (on, press) {
            (PressedOn::Bluetooth, Press::Play | Press::Pause | Press::Toggle) => None,
            _ => self.op(press),
        }
    }

    /// `press` as a command for the device; None when there is nothing to ask.
    pub fn op(&self, press: Press) -> Option<Op> {
        Some(match press {
            Press::Play => Op::Play,
            Press::Pause => Op::Pause,
            Press::Toggle if self.playing => Op::Pause,
            Press::Toggle => Op::Play,
            Press::Next => Op::Next,
            Press::Previous => Op::Previous,
            Press::Seek { ms } => Op::Seek { ms: ms.max(0) },
            Press::Jump { index } => Op::Jump { index, rev: self.rev },
            Press::Remove { index } => Op::Remove { index, rev: self.rev },
            Press::Move { from, to } => Op::Move { from, to, rev: self.rev },
            Press::Clear => Op::Clear,
            Press::Shuffle { on } => Op::Shuffle { on },
            Press::Repeat { mode } => Op::Repeat { mode },
            Press::Volume { level } => {
                let percent = (level.clamp(0.0, 1.0) * 100.0).round() as u8;
                self.volume.filter(|&now| now != percent)?;
                Op::Volume { percent }
            }
        })
    }
}

/// [`Mirror::volume_key`]: the volume a press of a volume key sets the mirrored device to.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn mirror_volume_key(mirror: Mirror, up: bool) -> Option<u8> {
    mirror.volume_key(up)
}

/// [`VOLUME_STEPS`].
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn mirror_volume_steps() -> u8 {
    VOLUME_STEPS
}

/// [`Mirror::volume_step`].
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn mirror_volume_step(mirror: Mirror) -> Option<u8> {
    mirror.volume_step()
}

/// The volume, 0 to 100, of `step` of [`VOLUME_STEPS`] set on a system volume panel.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn mirror_step_volume(step: u8) -> u8 {
    step.min(VOLUME_STEPS) * VOLUME_KEY_STEP
}

/// [`Mirror::op`]: what a press of the player's controls asks of the mirrored device.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn mirror_op(mirror: Mirror, press: Press) -> Option<Op> {
    mirror.op(press)
}

/// Where a press of the system's media controls came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PressedOn {
    /// This device: its screen (the app, the notification, the lock screen), a car, a wired headset.
    ThisDevice,
    /// A Bluetooth headset, speaker or car stereo.
    Bluetooth,
}

/// [`Mirror::system_press`].
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn mirror_system_press(mirror: Mirror, press: Press, on: PressedOn) -> Option<Op> {
    mirror.system_press(press, on)
}

/// What a client's player asks of the music.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Press {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Seek { ms: i64 },
    /// The song at this list index (a queue row's).
    Jump { index: u32 },
    Shuffle { on: bool },
    /// Off 0, one 1, all 2 (`nori_player::playlist`).
    Repeat { mode: u8 },
    /// 0 to 1.
    Volume { level: f32 },
    /// The song at this list index leaves the queue.
    Remove { index: u32 },
    /// The song at list index `from` moves to `to`.
    Move { from: u32, to: u32 },
    /// Everything after the song playing leaves the queue.
    Clear,
}

/// A song of a mirrored queue, and the list index commands name it by.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MirrorRow {
    pub index: u32,
    pub song: Song,
}

/// Where a command came from, and so how to answer it.
#[derive(Debug, Clone)]
enum Via {
    /// The relay.
    Relay,
    /// This device's door.
    Door,
    /// The door of a nearby device this one watches.
    Peer(String),
}

/// Where a send goes: the relay, or a nearby door's address.
#[derive(Debug, Clone)]
enum Link {
    Relay,
    Lan(String),
}

enum Out {
    Send(Link, Box<Outgoing>),
    /// This device's poll saying it no longer serves.
    Leave(String),
}

impl Out {
    fn send(link: Link, outgoing: Outgoing) -> Out {
        Out::Send(link, Box::new(outgoing))
    }
}

/// What shows the mirrored device on this one, and so how closely it is followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Sight {
    /// The app on screen: its playhead to the millisecond (the seek bar, lyrics), so its clock is learned.
    #[default]
    Screen,
    /// Only a notification: its song and whether it plays, not its clock.
    Notification,
    /// Nothing: a paused device is not followed (its poll ends) until it is in sight again.
    Nothing,
}

/// Whether the server relays remote control (octo-fiesta's `noriRemote.*`), as asked when the
/// remote is made for a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum RelaySupport {
    /// Not known yet (not asked, or the server was unreachable).
    #[default]
    Unknown,
    Supported,
    /// Plain Navidrome, or an octo-fiesta without the hub: nearby devices only. Asked again only
    /// when a device picker opens.
    Unsupported,
}

/// What a relay request's answer says of the relay; None when the network, not the server, answered.
fn support(got: &Result<Vec<u8>, NetError>) -> Option<RelaySupport> {
    match got {
        Ok(body) if answer(body).is_some() => Some(RelaySupport::Supported),
        Ok(body) if matches!(refusal_code(body), Some(0 | 70)) => Some(RelaySupport::Unsupported),
        Err(NetError::Http { status: 404 | 405 }) => Some(RelaySupport::Unsupported),
        _ => None,
    }
}

struct Peer {
    library_marks: bool,
    service: String,
    /// Where its door was seen (mDNS tells each of the device's addresses), the one answering first.
    bases: Vec<String>,
    /// Polls failed in a row, each at the next address.
    failed: usize,
    member: Member,
    /// When its state last changed, on this device's clock.
    received: i64,
    since: Option<u64>,
    /// Its poller, by id: each runs while it is the one.
    poller: Option<u64>,
    /// mDNS said its door went, as it also says of a device still there: it stays while followed, and
    /// goes when its poller hears nothing.
    lost: bool,
}

/// What this device knows of the active device it mirrors.
struct Mirrored {
    id: String,
    known: Known,
    /// Its state as known with this device's own commands since then foreseen in it.
    shown: Option<DeviceState>,
    /// When `shown`'s position was right, on this device's clock: as it arrived, or was foreseen here.
    at: i64,
    /// The same moment on the device's clock, as it said (None: foreseen here, or an older device).
    device_at: Option<i64>,
    /// How the device's clock stands to this one's.
    clock: ClockSync,
    /// The queue by turn, at `shown`'s revision, as its pages arrive.
    pages: Vec<Option<Entry>>,
    /// The turn the page asked for and not answered yet starts at.
    asking: Option<u32>,
    /// Songs this device removed there, and the list index each had, for [`Remote::put_back`].
    taken: Vec<(Song, u32)>,
    /// This device cleared the queue there, for [`Remote::put_back_cleared`].
    cleared: bool,
    /// This device's commands the device has not said it carried out yet, oldest first.
    foreseen: Vec<Foreseen>,
    presence: Presence,
    /// Its state (instance, seq) when playback was handed to it: a hand-off said in that state or an
    /// older one came before, and is not followed.
    handed_at: Option<(Option<u64>, u64)>,
}

/// What is known of the mirrored device's own state.
// One per device mirrored; boxed, each state heard would allocate.
#[allow(clippy::large_enum_variant)]
enum Known {
    Nothing,
    /// Nothing heard from it yet: what this device handed it shows.
    Handed,
    /// Its state as it last arrived, and when (this device's clock).
    Heard { state: DeviceState, arrived: i64 },
}

/// Whether the mirrored device is there.
enum Presence {
    /// Heard from; `unanswered`: time exchanges sent through the relay since.
    Answering { unanswered: u32 },
    /// Not there since `since` (this device's clock): shown paused from then.
    Gone { since: i64 },
}

/// A command sent to the mirrored device, as it is expected to come out.
struct Foreseen {
    /// The command's id.
    id: u64,
    /// Deadline on this device's clock; accepted position changes wait for the player.
    until: Option<i64>,
    change: Change,
}

/// What a command changes in the mirrored device's state.
#[derive(Clone)]
enum Change {
    /// Plays or pauses at `ms`, as of `at` (this device's clock).
    Playing { playing: bool, ms: i64, at: i64 },
    /// Goes to list index `index` at `ms`, as of `at`.
    Place { index: Option<u32>, ms: i64, at: i64 },
    Shuffle(bool),
    Repeat(u8),
    Volume(u8),
    Star { key: crate::ItemKey, on: bool },
    /// Playback handed to it as `state`, as of `at` (this device's clock).
    Handed { state: Box<DeviceState>, at: i64 },
}

impl Change {
    /// Whether the device's `state` shows what this changed. A device says it carried a command out in
    /// the next state it publishes, which may be before its player has played or paused.
    fn shown_in(&self, state: &DeviceState) -> bool {
        match *self {
            Change::Playing { playing, .. } => state.playing == playing,
            Change::Place { index, .. } => state.index == index,
            Change::Handed { state: ref handed, .. } => state.playing == handed.playing && song_at(state) == song_at(handed),
            _ => true,
        }
    }
}

/// The id of the song `state` is at.
fn song_at(state: &DeviceState) -> Option<&str> {
    state.entries.iter().find(|e| Some(e.index) == state.index).map(|e| e.id.as_str())
}

impl Mirrored {
    fn new(id: String, now: i64) -> Mirrored {
        Mirrored { id, known: Known::Nothing, shown: None, at: now, device_at: None, clock: ClockSync::default(), pages: Vec::new(), asking: None, taken: Vec::new(), cleared: false, foreseen: Vec::new(), presence: Presence::Answering { unanswered: 0 }, handed_at: None }
    }

    /// A state arrived from the device (`at`: when, on this device's clock). It ends the foresight of
    /// every command of this device's (`me`) it says it carried out and shows; the rest still shows over it. False
    /// when it is the one already heard.
    fn heard(&mut self, state: &DeviceState, at: i64, me: &str) -> bool {
        // Shown what this device handed it (`handed`), its state from before the hand-off is old news.
        let handed_here = matches!(self.known, Known::Handed);
        if handed_here && self.handed_at.is_some_and(|h| (state.instance, state.seq) <= h) {
            return false;
        }
        if let Some(last) = self.last() {
            if state.instance == last.instance {
                if state.seq < last.seq || state == last {
                    return false;
                }
            } else {
                if state.instance < last.instance {
                    return false;
                }
                self.clock = ClockSync::default();
                self.foreseen.clear();
                self.pages.clear();
                self.asking = None;
                self.shown = None;
            }
        }
        self.foreseen.retain(|f| !matches!(f.change, Change::Handed { .. }) || !f.change.shown_in(state));
        if let Some(done) = state.obeyed.iter().find(|o| o.from == me) {
            let confirmed = self.foreseen.iter().filter(|f| f.id <= done.id && f.change.shown_in(state));
            let playing = confirmed.clone().filter(|f| matches!(f.change, Change::Playing { .. })).map(|f| f.id).max();
            let place = confirmed.filter(|f| matches!(f.change, Change::Place { .. })).map(|f| f.id).max();
            self.foreseen.retain(|f| f.id > done.id || match f.change {
                Change::Playing { .. } => playing.is_none_or(|id| f.id > id),
                Change::Place { .. } => place.is_none_or(|id| f.id > id),
                _ => !f.change.shown_in(state),
            });
            for f in self.foreseen.iter_mut().filter(|f| f.id <= done.id && matches!(f.change, Change::Place { .. })) {
                f.until = None;
            }
        }
        let rev = self.shown.as_ref().map(|s| (s.rev, s.len));
        if rev != Some((state.rev, state.len)) {
            self.pages = vec![None; state.len as usize];
            self.asking = None;
        }
        for e in &state.entries {
            if let Some(slot @ None) = self.pages.get_mut(e.turn as usize) {
                *slot = Some(e.clone());
            }
        }
        self.known = Known::Heard { state: state.clone(), arrived: at };
        self.show();
        self.reached();
        true
    }

    /// Its state as it last arrived.
    fn last(&self) -> Option<&DeviceState> {
        match &self.known {
            Known::Heard { state, .. } => Some(state),
            Known::Nothing | Known::Handed => None,
        }
    }

    /// Playback was handed to it by command `id` as `state` at `at` (this device's clock): shown so until
    /// it plays that, or the command expires.
    fn handed(&mut self, id: u64, state: Box<DeviceState>, at: i64) {
        let change = Change::Handed { state, at };
        self.foreseen.push(Foreseen { id, until: Some(at + FORESEEN_US), change });
        if let Known::Nothing = self.known {
            self.known = Known::Handed;
        }
        self.show();
    }

    /// Heard from it: it is there.
    fn reached(&mut self) {
        self.presence = Presence::Answering { unanswered: 0 };
    }

    /// Found not there at `now`; whether that is news.
    fn lost(&mut self, now: i64) -> bool {
        let news = matches!(self.presence, Presence::Answering { .. });
        if news {
            self.presence = Presence::Gone { since: now };
        }
        news
    }

    /// A time exchange goes through the relay at `now`, `waited` a whole [`clock::EVERY_US`] after the one
    /// before: with the two before it unanswered, it is not there. Whether that is news.
    fn asked_time(&mut self, waited: bool, now: i64) -> bool {
        let Presence::Answering { unanswered } = &mut self.presence else { return false };
        if waited && *unanswered >= 2 {
            return self.lost(now);
        }
        *unanswered += 1;
        false
    }

    /// `shown`: the state heard, with the commands foreseen over it.
    fn show(&mut self) {
        // Nothing heard from it yet: what it was handed stays shown.
        if let Known::Heard { state, arrived } = &self.known {
            self.shown = Some(state.clone());
            self.at = *arrived;
            self.device_at = state.at_us;
        }
        let foreseen = std::mem::take(&mut self.foreseen);
        for f in &foreseen {
            self.put(&f.change);
        }
        self.foreseen = foreseen;
    }

    /// Drops a refused command or an unanswered command past its deadline; whether anything shown changed.
    fn forget(&mut self, id: Option<u64>, now: i64) -> bool {
        let before = self.foreseen.len();
        self.foreseen.retain(|f| Some(f.id) != id && f.until.is_none_or(|until| until > now));
        let changed = self.foreseen.len() != before;
        if changed {
            self.show();
        }
        changed
    }

    /// When the oldest unanswered command expires.
    fn foreseen_until(&self) -> Option<i64> {
        self.foreseen.iter().filter_map(|f| f.until).min()
    }

    fn put(&mut self, change: &Change) {
        let st = match change {
            Change::Handed { state, at } => {
                self.shown = Some((**state).clone());
                self.at = *at;
                self.device_at = None;
                return;
            }
            _ => match &mut self.shown {
                Some(st) => st,
                None => return,
            },
        };
        let (index, ms, at) = match *change {
            Change::Playing { playing, ms, at } => {
                st.playing = playing;
                st.buffering &= playing;
                (st.index, ms, at)
            }
            Change::Place { index, ms, at } => (index, ms, at),
            Change::Shuffle(on) => return st.shuffle = on,
            Change::Repeat(mode) => return st.repeat = mode,
            Change::Volume(percent) => return st.volume = Some(percent),
            Change::Star { ref key, on } => {
                for e in st.entries.iter_mut().chain(self.pages.iter_mut().flatten()).filter(|e| e.id == key.id && e.source == key.source) {
                    e.starred = on;
                }
                return;
            }
            Change::Handed { .. } => return,
        };
        st.index = index;
        st.position_ms = ms;
        self.at = at;
        self.device_at = None;
    }

    /// Whether the device plays as shown here: its playhead runs on, so its clock matters.
    fn playing(&self) -> bool {
        self.shown.as_ref().is_some_and(|s| s.playing)
    }

    /// When `shown`'s position was right, on this device's clock: the device's own word, once its clock
    /// is known here.
    fn shown_at(&self) -> i64 {
        match (self.device_at, self.clock.offset_at(self.at)) {
            (Some(there), Some(offset)) => there - offset,
            _ => self.at,
        }
    }

    /// A page of the queue arrived.
    fn page(&mut self, rev: u64, from: u32, entries: Vec<Entry>) {
        if self.shown.as_ref().map(|s| s.rev) != Some(rev) {
            return;
        }
        self.asking = None;
        for (k, e) in entries.into_iter().enumerate() {
            if let Some(slot) = self.pages.get_mut(from as usize + k) {
                *slot = Some(e);
            }
        }
    }

    /// The page to ask for next: where the first song not known yet is, unless one is being asked for.
    fn wanted(&self) -> Option<u32> {
        if self.asking.is_some() || matches!(self.presence, Presence::Gone { .. }) {
            return None;
        }
        self.pages.iter().position(Option::is_none).map(|p| p as u32)
    }

    /// The queue in play order: every page once all are in, the published window (newer) over them.
    fn rows(&self) -> Vec<Entry> {
        let Some(st) = &self.shown else { return Vec::new() };
        if self.pages.is_empty() || self.pages.iter().any(Option::is_none) {
            return st.entries.clone();
        }
        let mut all: Vec<Entry> = self.pages.iter().flatten().cloned().collect();
        for e in &st.entries {
            if let Some(slot) = all.get_mut(e.turn as usize).filter(|slot| slot.index == e.index) {
                *slot = e.clone();
            }
        }
        all
    }

    /// Command `id`, `op`, as expected: until the player reports it, it is refused, or an unanswered
    /// command expires.
    fn foresee(&mut self, id: u64, op: &Op, here: i64) {
        let rows = self.rows();
        let at = self.shown_at();
        let Some(st) = &self.shown else { return };
        let now = nori_remote::position_now(st, (here - at) / 1000);
        let at = rows.iter().position(|e| Some(e.index) == st.index);
        let to = |k: Option<usize>| k.and_then(|k| rows.get(k)).map(|e| e.index);
        let place = |index: Option<u32>, ms: i64| Change::Place { index, ms, at: here };
        let change = match *op {
            Op::Play => Change::Playing { playing: true, ms: now, at: here },
            Op::Pause => Change::Playing { playing: false, ms: now, at: here },
            Op::Seek { ms } => place(st.index, ms),
            Op::Next => match to(at.map(|a| a + 1)).or_else(|| (st.repeat != 0).then(|| to(Some(0))).flatten()) {
                Some(i) => place(Some(i), 0),
                None => return,
            },
            Op::Previous if now > PREVIOUS_RESTARTS_MS => place(st.index, 0),
            Op::Previous => place(to(at.and_then(|a| a.checked_sub(1))).or(st.index), 0),
            Op::Jump { index, .. } => place(Some(index), 0),
            Op::Shuffle { on } => Change::Shuffle(on),
            Op::Repeat { mode } => Change::Repeat(mode),
            Op::Volume { percent } => Change::Volume(percent),
            Op::Star { ref id, on, ref source } => Change::Star { key: crate::ItemKey { source: source.clone(), id: id.clone() }, on },
            _ => return,
        };
        self.put(&change);
        self.foreseen.push(Foreseen { id, until: Some(here + FORESEEN_US), change });
    }

    fn view(&self, name: String, kind: DeviceKind, refused: Option<Refusal>) -> Option<Mirror> {
        let st = self.shown.as_ref()?;
        let rows = self.rows();
        let at = rows.iter().position(|e| Some(e.index) == st.index).map(|p| p as u32);
        let (next, previous) = skips(at, rows.len() as u32, st.len, st.repeat);
        let mut mirror = Mirror {
            id: self.id.clone(),
            name,
            kind,
            at,
            next,
            previous,
            rows: rows.iter().map(|e| MirrorRow { index: e.index, song: e.song() }).collect(),
            len: st.len,
            rev: st.rev,
            playing: st.playing,
            buffering: st.buffering,

            mixing: st.mixing,
            position_ms: st.position_ms,
            rate: nori_remote::pace(st),
            at_us: self.shown_at(),
            shuffle: st.shuffle,
            repeat: st.repeat,
            volume: st.volume,
            refused,
        };
        if let Presence::Gone { since: at } = self.presence {
            mirror.position_ms = mirror.position_at(at);
            mirror.at_us = at;
            mirror.playing = false;
            mirror.buffering = false;
            mirror.mixing = false;
            mirror.rate = 0.0;
        }
        Some(mirror)
    }
}

/// How a device becomes the active one.
enum Becomes {
    /// It is followed as it is.
    Followed,
    /// Playback was handed to it.
    Handed,
    /// Playback was handed to it by command `id` as `state`, as of `at` (this device's clock): shown so
    /// until it plays that.
    HandedAs { id: u64, state: Box<DeviceState>, at: i64 },
}

/// The queue asked for, by command `id`, after this device took its controls back from `from`.
struct PendingTransfer {
    from: String,
    id: u64,
    rev: u64,
    /// Play was pressed here while it was awaited: the queue plays when it comes.
    held: bool,
}

/// The account's active device, as this one follows it.
enum Active {
    /// This one; `discovering`: a foreground app looks for playback already active on the account.
    Here { discovering: bool },
    /// Another one, mirrored here.
    There(Mirrored),
    /// The mirrored device's controls taken back: it shows until it answers with its queue.
    Taking(Mirrored, PendingTransfer),
    /// The queue asked for is late: the controls are here while it is awaited.
    Awaiting(PendingTransfer),
}

impl Default for Active {
    fn default() -> Self {
        Active::Here { discovering: false }
    }
}

impl Active {
    fn mirror(&self) -> Option<&Mirrored> {
        match self {
            Active::There(m) | Active::Taking(m, _) => Some(m),
            Active::Here { .. } | Active::Awaiting(_) => None,
        }
    }

    fn mirror_mut(&mut self) -> Option<&mut Mirrored> {
        match self {
            Active::There(m) | Active::Taking(m, _) => Some(m),
            Active::Here { .. } | Active::Awaiting(_) => None,
        }
    }

    fn taking(&self) -> Option<&PendingTransfer> {
        match self {
            Active::Taking(_, t) | Active::Awaiting(t) => Some(t),
            Active::Here { .. } | Active::There(_) => None,
        }
    }

    fn discovering(&self) -> bool {
        matches!(self, Active::Here { discovering: true })
    }

    /// Mirrors `mirror` (None: nothing), the queue asked for still awaited. A discovery ends once
    /// something is mirrored.
    fn set_mirror(&mut self, mirror: Option<Mirrored>) {
        *self = match (std::mem::take(self), mirror) {
            (Active::Here { .. } | Active::There(_), Some(m)) => Active::There(m),
            (Active::Taking(_, t) | Active::Awaiting(t), Some(m)) => Active::Taking(m, t),
            (here @ Active::Here { .. }, None) => here,
            (Active::There(_), None) => Active::default(),
            (Active::Taking(_, t) | Active::Awaiting(t), None) => Active::Awaiting(t),
        };
    }

    /// Asks for the queue by `taking`, the device mirrored still shown.
    fn take_back(&mut self, taking: PendingTransfer) {
        *self = match std::mem::take(self) {
            Active::There(m) | Active::Taking(m, _) => Active::Taking(m, taking),
            Active::Here { .. } | Active::Awaiting(_) => Active::Awaiting(taking),
        };
    }

    /// Stops waiting for the queue asked for; whether it was awaited.
    fn cancel_taking(&mut self) -> bool {
        let (rest, cancelled) = match std::mem::take(self) {
            Active::Taking(m, _) => (Active::There(m), true),
            Active::Awaiting(_) => (Active::default(), true),
            other => (other, false),
        };
        *self = rest;
        cancelled
    }

    /// This one is the active device; a discovery goes on.
    fn here(&mut self) {
        if !matches!(self, Active::Here { .. }) {
            *self = Active::default();
        }
    }
}

#[derive(Default)]
struct Inner {
    /// The app asked to look for the account's playing device ([`Remote::discover_active`]).
    looks_for_active: bool,
    /// What plugins here can cast to.
    outputs: Vec<CastOutput>,
    serving: bool,
    watching: bool,
    relay: RelaySupport,
    /// The relay poller running, by its id: each runs while it is the one.
    relay_poller: Option<u64>,
    /// The relay poller's poll is held and says this device does not serve: it keeps the device off the
    /// account's list until it ends.
    holds_unlisted: bool,
    /// Times the relay was asked whether it relays, and those its answers covered: its poller runs until
    /// it answered the last.
    probes_asked: u64,
    probes_answered: u64,
    /// The last relay poll failed: the devices it listed may have gone since, and are not shown.
    relay_down: bool,
    /// What the relay's last answer said of it, as logged.
    relay_said: Option<String>,
    since: Option<u64>,
    rooms: Vec<Room>,
    /// When each other member's state last changed here, on this device's clock.
    received: HashMap<String, i64>,
    /// When each other device was last heard playing, on this device's clock.
    heard_playing: HashMap<String, i64>,
    /// When music last played here, on this device's clock.
    played_last: Option<i64>,
    /// When this device last played, left the screen or began serving, on its clock: see [`Inner::serves`].
    stirred_at: i64,
    peers: Vec<Peer>,
    playing: Playing,
    /// When `playing` was said, on this device's clock: its position runs on from then.
    playing_at: Option<i64>,
    /// The device this one last handed its playback to, until it plays again or a queue is sent here.
    handed_to: Option<String>,
    /// The device that last handed its playback here, with its state (instance, seq) then: in that state
    /// or an older one it played before the hand-off, and is not found as the active device.
    handed_by: Option<(String, (Option<u64>, u64))>,
    /// A queue handed here went to the player, which had the session's queue at this rev: the device it
    /// came from shows until the player has it.
    handed_at_rev: Option<u64>,
    /// The last command carried out from each controller, as published states say it.
    obeyed: Vec<Obeyed>,
    /// The latest commands taken, by sender and id: one sent again (its door's answer lost, then sent
    /// through the relay) is answered without being carried out twice.
    taken: VecDeque<Obeyed>,
    active: Active,
    /// A task lets the mirrored device's foresights go as they end ([`Remote::end_foresight`]).
    ending_foresight: bool,
    /// Bumped to end the running time keeper (each runs while its generation is current).
    timing: u64,
    /// This device's state as last published, and when.
    published: Option<(DeviceState, i64)>,
    /// The relay has not heard this device's state: the next one goes out though only time moved.
    unsaid: bool,
    /// The last published state's [`DeviceState::seq`].
    seq: u64,
    /// Starts at the process's instance above 32 bits, so a restarted sender's ids are new to devices
    /// that took its earlier commands ([`Inner::taken`]).
    next_id: u64,
    refused: HashMap<String, Refusal>,
    door: Option<Door>,
    /// What shows the mirrored device here ([`Remote::sight`]).
    sight: Sight,
    /// [`Remote::stop`] ran: nothing starts again.
    stopped: bool,
}

impl Peer {
    fn base(&self) -> String {
        self.bases[0].clone()
    }
}

impl Inner {
    /// Whether `s`, device `id`'s state, was said before it handed its playback to `me`, or since without
    /// playing again.
    fn before_handing_here(&self, me: &str, id: &str, s: &DeviceState) -> bool {
        s.handed_to.as_deref() == Some(me) || self.handed_by.as_ref().is_some_and(|(by, at)| by == id && (s.instance, s.seq) <= *at)
    }

    fn browsing(&self) -> bool {
        self.watching || self.active.discovering() || (self.serving && self.sight == Sight::Screen && !self.stopped)
    }

    fn probing(&self) -> bool {
        self.probes_asked != self.probes_answered
    }

    /// Whether this device serves through the relay at `now`: while it plays, the app is on screen, or
    /// less than the engine's long pause has passed since it stirred, so a phone paused out of sight sleeps.
    fn serves(&self, now: i64) -> bool {
        self.serving && (self.playing.playing || self.sight == Sight::Screen || now - self.stirred_at < IDLE_RELEASE_MS * 1_000)
    }

    fn wants_relay(&self, now: i64) -> bool {
        self.probing() || self.relay != RelaySupport::Unsupported && (self.serves(now) || self.watching || self.active.discovering() || self.active.taking().is_some() || self.follows_mirror())
    }

    /// Whether the mirrored device is followed: while something here shows it, or it plays and this
    /// device serves (its media session may show it again at any moment; on a phone, its playback service).
    fn follows_mirror(&self) -> bool {
        self.active.mirror().is_some_and(|m| self.sight != Sight::Nothing || (m.playing() && self.serving))
    }

    /// Whether the door of nearby device `id` is followed: every one while a picker is open, else only
    /// the one mirrored.
    fn follows_peer(&self, id: &str) -> bool {
        self.watching || self.active.discovering() || self.active.taking().is_some_and(|t| t.from == id) || (self.follows_mirror() && self.active.mirror().is_some_and(|m| m.id == id))
    }

    /// Ends the relay poller; its held poll is given up once [`Remote::cancel`] is notified.
    fn end_relay_poll(&mut self) {
        self.relay_poller = None;
    }

    /// Ends the nearby doors' pollers as their polls end.
    fn end_peer_polls(&mut self) {
        for p in &mut self.peers {
            p.poller = None;
        }
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Device `id`'s last state and when it arrived; a nearby device's door says it first.
    fn state_of(&self, id: &str) -> Option<(&DeviceState, Option<i64>)> {
        if let Some(p) = self.peers.iter().find(|p| p.member.id == id) {
            return p.member.state.as_ref().map(|s| (s, Some(p.received)));
        }
        let m = self.rooms.iter().flat_map(|r| &r.members).find(|m| m.id == id)?;
        m.state.as_ref().map(|s| (s, self.received.get(id).copied()))
    }

    /// Lets go of the doors mDNS said went that nothing follows.
    fn forget_lost(&mut self) {
        let gone: Vec<String> = self.peers.iter().filter(|p| p.lost && !self.follows_peer(&p.member.id)).map(|p| p.service.clone()).collect();
        self.peers.retain(|p| !gone.contains(&p.service));
    }

    /// Whether device `id` is still there to be followed, as [`Remote::devices`] lists it: heard from nearby,
    /// or through the relay while it answers.
    fn listed(&self, id: &str) -> bool {
        let far = self.rooms.iter().filter(|_| !self.relay_down).flat_map(|r| &r.members);
        self.peers.iter().map(|p| &p.member).chain(far).any(|m| m.id == id && m.state.is_some())
    }

    /// Whether device `id` plays, as last heard.
    fn plays(&self, id: &str) -> bool {
        self.state_of(id).is_some_and(|(s, _)| s.playing)
    }

    /// Whether device `id`, picked while this one is the active device, is the active one rather than
    /// this one: this one does not play, and it plays, or it has a song and was heard playing since this
    /// one last played (or neither played since this one started).
    fn leads(&self, id: &str) -> bool {
        if self.playing.playing {
            return false;
        }
        let has_song = self.state_of(id).is_some_and(|(s, _)| s.index.is_some());
        self.plays(id) || (has_song && self.heard_playing.get(id).copied() >= self.played_last)
    }

    /// Device `id` as it is listed.
    fn member(&self, id: &str) -> Option<&Member> {
        self.peers.iter().map(|p| &p.member).chain(self.rooms.iter().flat_map(|r| &r.members)).find(|m| m.id == id)
    }

    /// Whether what device `id` plays is what a cast through it is to carry: it plays now and this one
    /// does not. What it played before stays behind, unlike [`Self::leads`].
    fn casts_its_own(&self, id: &str) -> bool {
        !self.playing.playing && self.plays(id)
    }

    /// Device `id`'s name and kind, as it is listed.
    fn who(&self, id: &str) -> Option<(String, DeviceKind)> {
        self.member(id).map(|m| (m.name.clone(), m.kind))
    }

    /// The device whose playback this one shows, and its state: the account's active device mirrored here.
    fn followed(&self) -> Option<(&str, &DeviceState)> {
        let m = self.active.mirror()?;
        self.state_of(&m.id).map(|(st, _)| (m.id.as_str(), st))
    }

    /// The device whose clock is learned now: the mirrored one.
    fn timed(&self) -> Option<String> {
        self.active.mirror().map(|m| m.id.clone())
    }

    /// Whether another clock is to be learned now: the mirrored device's while it plays on screen.
    fn wants_time(&self) -> bool {
        self.sight == Sight::Screen && self.active.mirror().is_some_and(Mirrored::playing)
    }

    fn age(&self, id: &str, now: i64) -> i64 {
        self.received.get(id).map_or(0, |t| (now - t) / 1000)
    }

    fn since_played_ms(&self, now_us: i64) -> i64 {
        self.playing_at.map_or(0, |t| (now_us - t) / 1000)
    }

    /// Where this device's song is now, run on from when the platform last said.
    fn position_now(&self, now: i64) -> i64 {
        let elapsed = self.since_played_ms(now);
        if self.playing.playing { self.playing.position_ms + (elapsed as f64 * self.playing.rate as f64) as i64 } else { self.playing.position_ms }
    }

    /// Where the ending a mix plays out of is at `now`.
    fn mix_position_now(&self, now: i64) -> i64 {
        let elapsed = self.since_played_ms(now);
        if self.playing.playing { self.playing.mix_position_ms + (elapsed as f64 * self.playing.mix_rate as f64) as i64 } else { self.playing.mix_position_ms }
    }

    /// Where this device's song is at `now_us`, held to the end of `state`'s song.
    fn position_at_of(&self, state: &DeviceState, now_us: i64) -> i64 {
        nori_remote::position_now(&DeviceState { position_ms: self.playing.position_ms, ..state.clone() }, self.since_played_ms(now_us))
    }
}

/// Remote control for one client. See the module.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct Remote {
    client: Arc<Client>,
    id: String,
    /// Keeps `id` this remote's until it stops.
    id_lock: Mutex<IdLock>,
    instance: Option<u64>,
    me: RemoteMe,
    player: Arc<dyn RemotePlayer>,
    shown: Arc<dyn RemoteShown>,
    discovery: Option<Arc<dyn Discovery>>,
    inner: Mutex<Inner>,
    /// Where the pollers, the time keeper and the sender run.
    tasks: Arc<dyn Tasks>,
    /// Wakes a relay poller waiting to try again.
    retry: Notify,
    /// Wakes the time keeper and the foresights' end when what they wait for may have changed.
    timing: Notify,
    /// Wakes the requests waiting for an answer to check they are still wanted.
    cancel: Notify,
    /// None once stopped: the sender ends with what was queued.
    out: Mutex<Option<Outbox>>,
    /// What `out` queues, kept to wait for the sender to end ([`Remote::sent`]).
    sends: Arc<Sends>,
    /// The tasks [`Remote::stop`] ends; `out` closes once they have.
    running: Arc<Running>,
}

/// The app's key for the one id every client over an app database had before each kind of client had
/// its own: the first account client to claim an id takes it over.
const SHARED_DEVICE_ID: &str = "remoteDeviceId";

/// The lock file a remote holds for its device id while it runs.
type IdLock = Option<nori_model::locked::Locked>;

/// `kind` as the wire names it ("desktop").
fn kind_name(kind: DeviceKind) -> String {
    serde_json::to_value(kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

/// Device ids are kept in the app database, one for each copy of a kind of client running at once.
/// The id of the first copy of `kind` over `settings`' app database that no running remote holds
/// (`remoteDeviceId.desktop.0`, `.1`, ...), made the first time, and its lock. A fresh id while the
/// database is not open; the first copy's when no lock file can be made.
fn claim_device_id(settings: &Settings, kind: DeviceKind) -> (String, IdLock) {
    let Some(db) = settings.app_db() else { return (nori_remote::new_id(), None) };
    let name = kind_name(kind);
    let path = db.lock().path().filter(|p| !p.is_empty()).map(str::to_string);
    let (key, lock) = (0..)
        .map(|copy| format!("{SHARED_DEVICE_ID}.{name}.{copy}"))
        .find_map(|key| id_lock(path.as_deref(), &key).map(|lock| (key, lock)))
        .expect("a copy no remote holds");
    let id = kept_device_id(&db.lock(), &key).unwrap_or_else(|e| {
        crate::alog::info(&format!("remote: could not keep the device id: {e}"));
        nori_remote::new_id()
    });
    (id, lock)
}

/// The lock of id `key` next to the app database at `db`; None while another remote holds it.
fn id_lock(db: Option<&str>, key: &str) -> Option<IdLock> {
    let Some(db) = db else { return Some(None) };
    let opened = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(format!("{db}.{key}.lock"));
    let locked = opened.and_then(|file| match file.try_lock() {
        Ok(()) => Ok(Some(nori_model::locked::Locked(file))),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    });
    match locked {
        Ok(None) => None,
        Ok(lock) => Some(lock),
        Err(e) => {
            crate::alog::info(&format!("remote: no lock for the device id: {e}"));
            Some(None)
        }
    }
}

/// The id kept at `key`: made the first time, or the shared one taken over.
fn kept_device_id(c: &rusqlite::Connection, key: &str) -> rusqlite::Result<String> {
    use rusqlite::OptionalExtension;
    let tx = c.unchecked_transaction()?;
    if let Some(id) = tx.query_row("SELECT value FROM app_kv WHERE key=?1 AND value<>''", [key], |r| r.get::<_, String>(0)).optional()? {
        return Ok(id);
    }
    let taken = tx.query_row("DELETE FROM app_kv WHERE key=?1 AND value<>'' RETURNING value", [SHARED_DEVICE_ID], |r| r.get::<_, String>(0)).optional()?;
    let id = taken.unwrap_or_else(nori_remote::new_id);
    tx.execute("INSERT OR REPLACE INTO app_kv(key, value) VALUES(?1, ?2)", [key, id.as_str()])?;
    tx.commit()?;
    Ok(id)
}

impl Remote {
    /// What [`crate::destination`] needs of the remote control, without building the mirror: the mirrored
    /// device's name.
    pub(crate) fn whereabouts(&self) -> Option<String> {
        let i = self.inner.lock();
        i.active.mirror().filter(|m| m.shown.is_some()).and_then(|m| i.who(&m.id)).map(|(name, _)| name)
    }

    /// [`Self::pick`]; `cast`: to carry a cast through it.
    fn pick_for(self: Arc<Self>, device: Option<String>, cast: bool) {
        self.clone().set_discovering(false);
        // Picked here again while the queue asked for is on its way: asked anew, the device would hand
        // it over twice and its first answer be refused; cancelled, the queue left here would play.
        if device.is_none() && self.inner.lock().active.taking().is_some() {
            return;
        }
        let cancelled = self.inner.lock().active.cancel_taking();
        let (active, idle, plays, leads) = {
            let i = self.inner.lock();
            let m = i.active.mirror();
            let (plays, leads) = device.as_deref().map_or((false, false), |d| (i.plays(d), if cast { i.casts_its_own(d) } else { i.leads(d) }));
            (m.map(|m| m.id.clone()), m.and_then(|m| m.shown.as_ref()).is_some_and(|s| s.index.is_none()), plays, leads)
        };
        let here = self.client.core.session.playlist(|p| p.current().is_some());
        match (active, device) {
            (None, None) => {}
            (Some(_), None) if idle => self.set_active(None, Becomes::Followed),
            (Some(a), None) => self.pull(a),
            (None, Some(d)) if here && !leads => self.clone().hand_over(d),
            (None, Some(d)) => self.set_active(Some(d), Becomes::Followed),
            (Some(a), Some(d)) if a == d => {}
            (Some(_), Some(d)) if plays => self.set_active(Some(d), Becomes::Followed),
            (Some(a), Some(d)) => {
                let id = self.next_id();
                let shown = self.inner.lock().active.mirror().and_then(|m| Some((m.shown.clone()?, m.shown_at())));
                self.clone().command(id, a, Op::Transfer { to: d.clone(), listen_handoff: false });
                let how = match shown {
                    Some((state, at)) => Becomes::HandedAs { id, state: Box::new(DeviceState { handed_to: None, obeyed: Vec::new(), ..state }), at },
                    None => Becomes::Handed,
                };
                self.set_active(Some(d), how);
                self.end_foresight();
            }
        }
        if cancelled {
            self.keep_polling();
        }
    }

    /// [`Self::played`], with the playback `read` under the remote's lock: reports from several threads
    /// apply in the order they were read, so an older one never overwrites a newer one.
    pub fn played_read(self: Arc<Self>, read: impl FnOnce() -> Playing) {
        // The report belongs to call entry, before waiting for the session lock.
        let now = self.now();
        let (publish, started, cancelled, playing, stopped, resumed) = {
            let mut i = self.inner.lock();
            let playing = read();
            let started = playing.playing && !i.playing.playing;
            let stopped = !playing.playing && i.playing.playing;
            if started {
                i.handed_to = None;
            }

            if playing.playing || i.playing.playing {
                i.played_last = Some(now);
                i.stirred_at = now;
            }
            let moved_here = started || (!i.playing.playing && (playing.index != i.playing.index || (playing.position_ms - i.playing.position_ms).abs() > POSITION_SLACK_MS));
            let cancelled = moved_here && i.active.cancel_taking();
            i.playing = playing;
            i.playing_at = Some(now);
            // Paused past the long pause, this device stopped polling the relay or polls saying it does not serve: playing, it serves again.
            let resumed = started && (i.relay_poller.is_none() || i.holds_unlisted);
            (i.serving, started && i.active.mirror().is_some(), cancelled, playing.playing, stopped, resumed)
        };
        if playing {
            self.clone().set_discovering(false);
        } else if stopped {
            self.discover_again();
        }
        if started {
            self.set_active(None, Becomes::Followed);
        } else {
            self.switch_once_handed();
        }
        if publish {
            self.publish();
        }
        if cancelled || resumed {
            self.keep_polling();
        }
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Remote {
    /// A remote whose work runs on a thread of its own.
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new(client: Arc<Client>, me: RemoteMe, player: Arc<dyn RemotePlayer>, shown: Arc<dyn RemoteShown>, discovery: Option<Arc<dyn Discovery>>) -> Arc<Remote> {
        let tasks = Arc::new(nori_tasks::Native::new("nori-remote").expect("a thread for the remote"));
        Remote::with_tasks(client, me, player, shown, discovery, tasks)
    }

    /// Whether the server relays remote control; the screens offer far devices only then.
    pub fn relay(&self) -> RelaySupport {
        self.inner.lock().relay
    }

    /// This device's id, as other devices and the relay know it.
    pub fn id(&self) -> String {
        self.id.clone()
    }

    /// This device as others list it.
    pub fn me(&self) -> RemoteMe {
        self.me.clone()
    }

    /// Makes this device controllable (its playback service is up) or not.
    pub fn serve(self: Arc<Self>, on: bool) {
        let (announce, browse) = {
            let mut i = self.inner.lock();
            if i.serving == on {
                return;
            }
            let before = i.browsing();
            i.serving = on;
            i.stirred_at = self.now();
            i.unsaid = true;
            // A held poll saying this device serves says so again as it ends: it is asked anew.
            if !on && i.relay_poller.is_some() {
                i.end_relay_poll();
                self.cancel.notify();
            }
            (self.reopen_door(&mut i, on), (before != i.browsing()).then_some(i.browsing()))
        };
        if let Some(d) = &self.discovery {
            d.announce(announce);
            if let Some(on) = browse { d.browse(on); }
        }
        if on {
            self.publish();
        } else {
            self.leave();
        }
        self.keep_polling();
    }

    /// A device picker is open: other devices' states are followed while on. Opened while
    /// the server was found without the relay, it is asked again (it may have gained one since).
    pub fn watch(self: Arc<Self>, on: bool) {
        let (probe, browse) = {
            let mut i = self.inner.lock();
            if i.watching == on {
                return;
            }
            let before = i.browsing();
            i.watching = on;
            let browse = i.browsing();
            if !i.watching && !i.active.discovering() {
                i.end_peer_polls();
            }
            (on && i.relay == RelaySupport::Unsupported, (before != browse).then_some(browse))
        };
        if let (Some(d), Some(on)) = (&self.discovery, browse) {
            d.browse(on);
        }
        if probe {
            self.probe();
        }
        self.keep_polling();
    }

    /// Looks for the account's playing device while this app is in front: from now, and again each time
    /// this device's music stops or the device mirrored goes.
    pub fn discover_active(self: Arc<Self>, on: bool) {
        self.inner.lock().looks_for_active = on;
        self.set_discovering(on);
    }

    /// What shows the mirrored device here; [`Sight::Screen`] until said otherwise.
    pub fn sight(self: Arc<Self>, sight: Sight) {
        let browse = {
            let mut i = self.inner.lock();
            if i.sight == sight {
                return;
            }
            let before = i.browsing();
            if i.sight == Sight::Screen {
                i.stirred_at = self.now();
            }
            i.sight = sight;
            (before != i.browsing()).then_some(i.browsing())
        };
        if sight != Sight::Screen {
            self.clone().set_discovering(false);
        }
        if let (Some(d), Some(on)) = (&self.discovery, browse) {
            d.browse(on);
        }
        self.timing.notify();
        self.keep_polling();
    }

    /// The platform's playback changed (play, pause, seek, another song, the queue, the volume). Music
    /// starting here makes this the active device again.
    pub fn played(self: Arc<Self>, playing: Playing) {
        self.played_read(|| playing);
    }

    /// The device is on a network again: a poll that failed is asked again now, not after its wait.
    pub fn network_back(&self) {
        self.retry.notify();
    }

    /// The device's volume moved by itself (its own keys), 0 to 100; None when it cannot be set.
    pub fn volume_changed(self: Arc<Self>, volume: Option<u8>) {
        let publish = {
            let mut i = self.inner.lock();
            if i.playing.volume == volume {
                return;
            }
            i.playing.volume = volume;
            i.serving
        };
        if publish {
            self.publish();
        }
    }

    /// What plugins here can cast to now: other devices see it, and may ask for it ([`Op::CastTo`]).
    pub fn outputs_changed(self: Arc<Self>, outputs: Vec<CastOutput>) {
        let publish = {
            let mut i = self.inner.lock();
            if i.outputs == outputs {
                return;
            }
            i.outputs = outputs;
            i.serving
        };
        if publish {
            self.publish();
        }
    }

    /// What other devices can cast to and this one cannot.
    pub fn outputs(&self) -> Vec<ReachedOutput> {
        let (own, active) = {
            let i = self.inner.lock();
            (i.outputs.clone(), i.active.mirror().map(|m| m.id.clone()))
        };
        reached(&own, &self.devices(), active.as_deref())
    }

    /// Moves the playback to `output`: the device reaching it takes the music and casts it there. Either
    /// may come first: what plays on that device goes to the cast.
    pub fn cast_on(self: Arc<Self>, output: ReachedOutput) {
        self.clone().pick_for(Some(output.device.clone()), true);
        self.send(output.device, Op::CastTo { output: output.output });
    }

    /// The account's active device while it is another one, as this device mirrors it; None while this
    /// one is the active device.
    pub fn active(&self) -> Option<Mirror> {
        let i = self.inner.lock();
        let m = i.active.mirror()?;
        let (name, kind) = i.who(&m.id)?;
        m.view(name, kind, i.refused.get(&m.id).copied())
    }

    /// Whether [`Remote::active`] has a device, without building its mirror.
    pub fn mirroring(&self) -> bool {
        let i = self.inner.lock();
        i.active.mirror().is_some_and(|m| m.shown.is_some() && i.member(&m.id).is_some())
    }

    /// Moves the playback to `device`, or here (None): the active device hands its queue over and
    /// pauses. A device that is the active one already (it plays, or played since this one did) is only
    /// followed, as is any device while nothing is queued here.
    pub fn pick(self: Arc<Self>, device: Option<String>) {
        self.pick_for(device, false);
    }

    /// A press on this device's own player; whether the remote took it. While a queue handed over is
    /// awaited, Play is held until it comes, for [`FORESEEN_US`] at most, then plays here. Pause, or a
    /// move to another song or place, ends the wait.
    pub fn pressed_here(self: Arc<Self>, press: Press) -> bool {
        let (held, took) = {
            let mut i = self.inner.lock();
            let Active::Awaiting(t) = &mut i.active else { return false };
            match press {
                Press::Play | Press::Toggle if !t.held => {
                    t.held = true;
                    (Some(t.id), true)
                }
                Press::Play => (None, true),
                Press::Toggle | Press::Pause if t.held => {
                    i.active.cancel_taking();
                    (None, true)
                }
                Press::Next | Press::Previous | Press::Seek { .. } | Press::Jump { .. } if t.held => {
                    i.active.cancel_taking();
                    (None, false)
                }
                _ => return false,
            }
        };
        if let Some(id) = held {
            let me = self.clone();
            self.spawn(async move {
                me.wait_timing(Duration::from_micros(FORESEEN_US as u64), |i| i.stopped).await;
                me.held_too_long(id);
            });
        } else {
            self.keep_polling();
        }
        self.shown.changed();
        took
    }

    /// Whether Play pressed here waits for the queue handed over: the player shows it buffering.
    pub fn play_held(&self) -> bool {
        self.inner.lock().active.taking().is_some_and(|t| t.held)
    }

    /// The account's other devices, nearby ones first; through the relay only while it answers.
    pub fn devices(&self) -> Vec<RemoteDevice> {
        let now = self.now();
        let i = self.inner.lock();
        let active = i.active.mirror().map(|m| m.id.as_str());
        let song = |m: &Member| m.state.as_ref().filter(|s| s.playing || active == Some(m.id.as_str())).and_then(|s| s.entries.iter().find(|e| Some(e.index) == s.index).cloned());
        let seen = |m: &Member, age_ms: i64, nearby: bool| RemoteDevice { id: m.id.clone(), name: m.name.clone(), kind: m.kind, state: m.state.clone(), now: song(m), age_ms, nearby, refused: i.refused.get(&m.id).copied() };
        let mut out: Vec<RemoteDevice> = i.peers.iter().filter(|p| p.member.state.is_some()).map(|p| seen(&p.member, (now - p.received) / 1000, true)).collect();
        for room in i.rooms.iter().filter(|_| !i.relay_down) {
            for m in room.members.iter().filter(|m| m.state.is_some()) {
                if !out.iter().any(|d| d.id == m.id) {
                    out.push(seen(m, i.age(&m.id, now), false));
                }
            }
        }
        out
    }

    /// Sends `op` to device `device`; its answer shows in [`Remote::devices`]. Sent to the mirrored
    /// device, it shows in [`Remote::active`] at once, as it is expected to come out.
    pub fn send(self: Arc<Self>, device: String, op: Op) {
        if matches!(&op, Op::Transfer { to, .. } if to == &self.id) {
            self.pull(device);
            return;
        }
        let id = self.next_id();
        self.command(id, device, op);
    }

    /// Undoes the removal of song `key` from the mirrored device `device`'s queue: it goes back where it
    /// was there ([`Op::Restore`]). False when this device did not take it out.
    pub fn put_back(self: Arc<Self>, device: String, key: crate::ItemKey) -> bool {
        let taken = {
            let mut i = self.inner.lock();
            let Some(m) = i.active.mirror_mut().filter(|m| m.id == device) else { return false };
            let Some(at) = m.taken.iter().rposition(|(s, _)| crate::Keyed::is(s, &key)) else { return false };
            m.taken.remove(at)
        };
        let (song, index) = taken;
        self.send(device, Op::Restore { song, index });
        true
    }

    /// Undoes this device's clear of the mirrored device `device`'s queue: the songs it took out go back
    /// where they were there ([`Op::RestoreCleared`]). False when this device did not clear it.
    pub fn put_back_cleared(self: Arc<Self>, device: String) -> bool {
        {
            let mut i = self.inner.lock();
            let Some(m) = i.active.mirror_mut().filter(|m| m.id == device) else { return false };
            if !std::mem::take(&mut m.cleared) {
                return false;
            }
        }
        self.send(device, Op::RestoreCleared);
        true
    }

    /// A heart pressed for song `key` while another device plays: sent there when its queue has the song
    /// (that device stars it in the song's source and shows it), so the source hears it once. False when
    /// this device stars it itself: nothing is mirrored, or the song is not in that queue.
    pub fn star_where_playing(self: Arc<Self>, key: crate::ItemKey, on: bool) -> bool {
        let device = self.inner.lock().active.mirror().filter(|m| m.rows().iter().any(|e| e.id == key.id && e.source == key.source)).map(|m| m.id.clone());
        let Some(device) = device else { return false };
        self.clone().send(device, Op::Star { id: key.id.clone(), on, source: key.source.clone() });
        self.marked(vec![wire::LibraryMark { kind: crate::client::Starrable::Song, id: key.id, on, source: key.source }]);
        true
    }

    /// The song an [`Op::Star`] for `id` of `source` asks this device to star. An older device names no
    /// source: the song of this queue with that id, or the profile's own of that id when the queue holds
    /// none; None when songs of two sources in the queue have it.
    pub fn star_asked(&self, id: String, source: Option<String>) -> Option<crate::ItemKey> {
        if source.is_some() {
            return Some(crate::ItemKey { source, id });
        }
        let mut queued: Vec<crate::ItemKey> = self.client.core.session.playlist(|p| p.ids().iter().filter(|k| k.id == id).cloned().collect());
        queued.dedup();
        match queued.len() {
            0 => Some(crate::ItemKey::own(id)),
            1 => queued.pop(),
            _ => None,
        }
    }

    /// A door the platform's discovery found: service `service` at `port` on each of `hosts` (every
    /// address it resolved to) with TXT `txt`.
    pub fn lan_found(self: Arc<Self>, service: String, hosts: Vec<String>, port: u16, txt: Vec<Param>) {
        let get = |k: &str| txt.iter().find(|p| p.key == k).map(|p| p.value.clone()).unwrap_or_default();
        let id = get("id");
        let known = match self.account_tag() {
            Some(tag) => get("acct") == tag,
            None => pairing::is_paired(&self.client, &id),
        };
        if !known || id.is_empty() || id == self.id {
            return;
        }
        let kind = serde_json::from_value(serde_json::Value::String(get("kind"))).unwrap_or_default();
        let doors = hosts.iter().filter_map(|h| h.parse().ok()).map(|ip| std::net::SocketAddr::new(ip, port));
        let bases: Vec<String> = lan::door_order(doors, &own_nets()).iter().map(|d| format!("http://{d}")).collect();
        if bases.is_empty() {
            return;
        }
        {
            let mut i = self.inner.lock();
            // Seen again, maybe at other addresses: its poller goes on, and tries those too.
            if let Some(p) = i.peers.iter_mut().find(|p| p.service == service && p.member.id == id) {
                p.library_marks = get("marks") == "1";
                p.lost = false;
                for base in bases {
                    if !p.bases.contains(&base) {
                        p.bases.push(base);
                    }
                }
                return;
            }
            i.peers.retain(|p| p.service != service && p.member.id != id);
            if self.account_tag().is_none() {
                pairing::seen(&self.client, &id);
            }
            let member = Member { id, name: get("name"), kind, state: None };
            i.peers.push(Peer { library_marks: get("marks") == "1", service, bases, failed: 0, member, received: self.now(), since: None, poller: None, lost: false });
        }
        self.keep_polling();
    }

    /// mDNS says a door went away.
    pub fn lan_lost(self: Arc<Self>, service: String) {
        {
            let mut i = self.inner.lock();
            i.peers.iter_mut().filter(|p| p.service == service).for_each(|p| p.lost = true);
            i.forget_lost();
        }
        self.follow_active();
        self.shown.changed();
    }

    /// Ends remote control here for good: leaves the relay, withdraws the door, stops
    /// mirroring, and ends every task this remote started, a held poll at once. It returns at once, its
    /// device id free for the next remote; what was queued still goes ([`Remote::sent`] waits for it).
    pub fn stop(self: Arc<Self>) {
        self.clone().serve(false);
        self.clone().discover_active(false);
        self.clone().watch(false);
        {
            let mut i = self.inner.lock();
            i.stopped = true;
            i.active.here();
            i.end_relay_poll();
            i.end_peer_polls();
            i.timing += 1;
        }
        self.retry.notify();
        self.timing.notify();
        self.cancel.notify();
        // The outbox closes after the tasks: a poller ending may send the leave again.
        let closing = self.clone();
        self.tasks.spawn(Box::pin(async move {
            closing.running.ended().await;
            closing.out.lock().take();
        }));
        self.id_lock.lock().take();
        self.shown.changed();
    }

    /// Waits, up to [`SENT_WAIT_MS`], for what a stopped remote still had to send: a client quitting
    /// next leaves the device lists at once.
    pub fn sent(&self) {
        let sent = async {
            self.running.ended().await;
            self.sends.ended().await;
        };
        self.tasks.block_on(std::pin::pin!(async {
            select(std::pin::pin!(sent), self.tasks.sleep(Duration::from_millis(SENT_WAIT_MS))).await;
        }));
    }

}

/// What a client calls each kind of device, for [`device_names`].
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct KindWords {
    pub phone: String,
    pub desktop: String,
    pub terminal: String,
}

impl KindWords {
    fn of(&self, kind: DeviceKind) -> &str {
        match kind {
            DeviceKind::Phone => &self.phone,
            DeviceKind::Desktop => &self.desktop,
            DeviceKind::Terminal => &self.terminal,
        }
    }
}

/// Characters of a device id that tell apart devices of one name and kind.
const SHORT_ID: usize = 4;

/// The names to list `devices` by, told apart from each other and from this device (`me`): a name
/// another one has too gets the device's kind in brackets ("Mac (terminal)"), or a short id when one of
/// those is of its kind too ("Mac (3fa2)").
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn device_names(devices: Vec<RemoteDevice>, me: RemoteMe, words: KindWords) -> Vec<String> {
    let all: Vec<(&str, DeviceKind)> = std::iter::once((me.name.as_str(), me.kind)).chain(devices.iter().map(|d| (d.name.as_str(), d.kind))).collect();
    devices
        .iter()
        .enumerate()
        .map(|(k, d)| {
            let others: Vec<DeviceKind> = all.iter().enumerate().filter(|&(j, &(name, _))| j != k + 1 && name == d.name).map(|(_, &(_, kind))| kind).collect();
            if others.is_empty() {
                d.name.clone()
            } else if !others.contains(&d.kind) {
                format!("{} ({})", d.name, words.of(d.kind))
            } else {
                format!("{} ({})", d.name, d.id.chars().take(SHORT_ID).collect::<String>())
            }
        })
        .collect()
}

/// An answer from the relay; None when the server has no relay (a Subsonic error for an unknown endpoint).
/// The Subsonic error code a relay answers with instead of an [`Answer`].
fn refusal_code(body: &[u8]) -> Option<i64> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    v.get("subsonic-response")?.get("error")?.get("code")?.as_i64()
}

fn answer(body: &[u8]) -> Option<Answer> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    if v.get("subsonic-response").is_some() {
        return None;
    }
    serde_json::from_value(v).ok()
}

/// The sends waiting to go, in order.
#[derive(Default)]
struct Sends {
    queue: Mutex<Queued>,
    /// Something was queued, the queue closed, or the sender ended.
    changed: Notify,
}

#[derive(Default)]
struct Queued {
    waiting: VecDeque<Out>,
    sender: Sending,
    /// Leaves queued or on their way: a poll saying this device serves goes after them.
    leaving: usize,
}

/// Where the sender is.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Sending {
    #[default]
    Open,
    /// Nothing more comes: the sender ends once the waiting ones went.
    Closed,
    Ended,
}

impl Sends {
    /// Until no leave waits to reach the relay, or the sender ended.
    async fn left(&self) {
        self.changed.until(|| {
            let q = self.queue.lock();
            q.leaving == 0 || q.sender == Sending::Ended
        })
        .await;
    }

    /// Until the sender ended.
    async fn ended(&self) {
        self.changed.until(|| self.queue.lock().sender == Sending::Ended).await;
    }
}

/// Queues sends; dropped, it closes the queue.
struct Outbox(Arc<Sends>);

impl Outbox {
    fn send(&self, o: Out) {
        {
            let mut q = self.0.queue.lock();
            q.leaving += usize::from(matches!(o, Out::Leave(_)));
            q.waiting.push_back(o);
        }
        self.0.changed.notify();
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        self.0.queue.lock().sender = Sending::Closed;
        self.0.changed.notify();
    }
}

/// Sends what `sends` queues one at a time, in order, until it closes; `who` is this device's
/// [`Remote::who`]. It holds no [`Remote`], so it ends once the remote stops or goes.
async fn send_all(sends: Arc<Sends>, client: Arc<Client>, who: Vec<(String, String)>) {
    loop {
        let changed = sends.changed.notified();
        let (next, closed) = {
            let mut q = sends.queue.lock();
            (q.waiting.pop_front(), q.sender == Sending::Closed)
        };
        match next {
            Some(o) => {
                let leave = matches!(o, Out::Leave(_));
                deliver(&client, &who, o).await;
                if leave {
                    sends.queue.lock().leaving -= 1;
                    sends.changed.notify();
                }
            }
            None if closed => break,
            None => changed.await,
        }
    }
    sends.queue.lock().sender = Sending::Ended;
    sends.changed.notify();
}

/// The tasks a remote started and has not seen end.
#[derive(Default)]
struct Running {
    count: Mutex<usize>,
    /// One of them ended.
    ended: Notify,
}

impl Running {
    /// Until none runs.
    async fn ended(&self) {
        self.ended.until(|| *self.count.lock() == 0).await;
    }
}

/// The address a packet to the internet would leave this device from (nothing is sent).
fn route_ip() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// This device's IPv4 networks, from its interfaces that are up.
pub(crate) fn own_nets() -> Vec<lan::Net> {
    let interfaces = if_addrs::get_if_addrs().unwrap_or_default();
    interfaces.into_iter().filter(|i| i.is_oper_up()).filter_map(|i| match i.addr {
        if_addrs::IfAddr::V4(a) => Some(lan::Net { ip: a.ip, prefix: a.prefixlen }),
        if_addrs::IfAddr::V6(_) => None,
    }).collect()
}

/// Each address another device may reach this one's door at ([`lan::door_addresses`]).
pub(crate) fn door_ips() -> Vec<std::net::IpAddr> {
    lan::door_addresses(&own_nets(), route_ip())
}

impl crate::Core {
    /// The wall clock this profile's LAN requests are signed by: its remote's ([`Tasks::unix_ms`], a
    /// test's simulated one), the system's while it has none.
    pub(crate) fn lan_wall_ms(&self) -> i64 {
        self.remote.lock().upgrade().map_or_else(db::now_ms, |r| r.tasks.unix_ms())
    }
}

/// Sends `o`; `who` is this device's [`Remote::who`].
async fn deliver(client: &Client, who: &[(String, String)], o: Out) {
    let relay = || client.core.server.read().url("noriRemote.send", who);
    let (url, json, timeout_ms, relayed) = match o {
        Out::Leave(url) => (url, None, SEND_TIMEOUT_MS, None),
        Out::Send(link, outgoing) => {
            let json = serde_json::to_string(&outgoing).unwrap_or_default();
            match link {
                Link::Relay => (relay(), Some(json), SEND_TIMEOUT_MS, None),
                Link::Lan(base) => {
                    let Some(secret) = outgoing.to.as_deref().and_then(|to| pairing::lan_key(client, to)) else { return };
                    let dev = &who[0].1;
                    let url = format!("{base}{}", lan::signed(&secret, "POST", &format!("/rest/noriRemote.send?dev={dev}"), json.as_bytes(), client.core.lan_wall_ms()));
                    // A time exchange measures the door itself; anything else may go by the relay.
                    let timing = matches!(&outgoing.body, Some(Body::Command { op, .. }) if matches!(**op, Op::Clock { .. })) || matches!(outgoing.body, Some(Body::Clock { .. }));
                    let relayed = (!timing && !client.core.lan_only()).then(relay);
                    (url, Some(json), DOOR_TIMEOUT_MS, relayed)
                }
            }
        }
    };
    let sent = client.transport.send(Exchange { url, json: json.clone(), timeout_ms, ..Default::default() }).await;
    let failed = match sent {
        Ok(answer) if (200..300).contains(&answer.status) => return,
        Ok(answer) => format!("HTTP {}", answer.status),
        Err(e) => e.to_string(),
    };
    crate::alog::info(&format!("remote: not sent: {failed}"));
    // A door seen on this network that does not take it (the device asleep, its address stale): the
    // relay reaches the device where it polls there.
    if let Some(url) = relayed {
        if let Err(e) = client.transport.send(Exchange { url, json, timeout_ms: SEND_TIMEOUT_MS, ..Default::default() }).await {
            crate::alog::info(&format!("remote: not sent through the relay either: {e}"));
        }
    }
}

impl Remote {
    /// Hands this device's queue and position to device `to`, which plays on; this one pauses.
    pub fn hand_over(self: Arc<Self>, to: String) {
        let me = self.id.clone();
        self.transfer(&Via::Relay, &me, to, None, false);
    }

    /// A remote whose work runs on `tasks`.
    pub fn with_tasks(client: Arc<Client>, me: RemoteMe, player: Arc<dyn RemotePlayer>, shown: Arc<dyn RemoteShown>, discovery: Option<Arc<dyn Discovery>>, tasks: Arc<dyn Tasks>) -> Arc<Remote> {
        let settings = &client.core.session.settings;
        let (id, id_lock) = claim_device_id(settings, me.kind);
        // Persist once per process so delayed states stay ordered across restarts.
        let instance = settings.app_db().and_then(|db| {
            db.lock().query_row(
                "INSERT INTO app_kv(key,value) VALUES('remoteInstance','1') ON CONFLICT(key) DO UPDATE SET value=CAST(value AS INTEGER)+1 RETURNING value",
                [], |row| row.get::<_, String>(0),
            ).map_err(|e| crate::alog::info(&format!("remote: could not keep instance: {e}"))).ok()?.parse().ok()
        });
        let sends = Arc::new(Sends::default());
        let remote = Arc::new(Remote { client, id, id_lock: Mutex::new(id_lock), instance, me, player, shown, discovery, inner: Mutex::new(Inner { next_id: instance.map_or(0, |n| n << 32), ..Inner::default() }), tasks, retry: Notify::default(), timing: Notify::default(), cancel: Notify::default(), out: Mutex::new(Some(Outbox(sends.clone()))), sends: sends.clone(), running: Arc::default() });
        remote.tasks.spawn(Box::pin(send_all(sends, remote.client.clone(), remote.who())));
        *remote.client.core.remote.lock() = Arc::downgrade(&remote);
        if remote.client.core.lan_only() {
            remote.inner.lock().relay = RelaySupport::Unsupported;
        } else { remote.probe(); }
        remote
    }

    /// Lets each foresight of the mirrored device go once it has shown for long enough, in a task that
    /// runs while there are any.
    fn end_foresight(self: &Arc<Self>) {
        {
            let mut i = self.inner.lock();
            if i.ending_foresight {
                return;
            }
            i.ending_foresight = true;
        }
        let me = self.clone();
        self.spawn(async move {
            loop {
                let timing = me.timing.notified();
                let wait = {
                    let mut i = me.inner.lock();
                    let Some(until) = i.active.mirror().and_then(Mirrored::foreseen_until) else {
                        i.ending_foresight = false;
                        return;
                    };
                    Duration::from_micros((until - me.now()).max(0) as u64)
                };
                if let Either::Right(_) = select(me.tasks.sleep(wait), timing).await {
                    continue;
                }
                let changed = me.inner.lock().active.mirror_mut().is_some_and(|m| m.forget(None, me.now()));
                if changed {
                    me.shown.changed();
                }
            }
        });
    }

    /// The lyrics shown here changed: the state says them.
    pub(crate) fn lyrics_changed(self: &Arc<Self>) {
        self.publish();
    }

    /// Song `id`'s lyrics as the device whose playback this one shows shows them: Some while it shows
    /// another device playing `id`, with its lyrics once that device sent them.
    pub(crate) fn lyrics_followed(&self, id: &str) -> Option<Option<LyricsPick>> {
        let i = self.inner.lock();
        let (_, st) = i.followed()?;
        (song_at(st) == Some(id)).then(|| st.lyrics.as_ref().filter(|l| l.song == id).and_then(lyrics_pick))
    }

    /// Asks the device whose playback this one shows to move song `id`'s lyrics a step (`dir`, as
    /// [`Op::LyricsTiming`]); false when they are not that device's.
    pub(crate) fn lyrics_nudge_sent(self: Arc<Self>, id: &str, dir: i32) -> bool {
        let device = {
            let i = self.inner.lock();
            let Some((device, st)) = i.followed() else { return false };
            if !st.lyrics.as_ref().is_some_and(|l| l.song == id) || song_at(st) != Some(id) {
                return false;
            }
            device.to_string()
        };
        self.send(device, Op::LyricsTiming { song: id.to_string(), dir });
        true
    }

    /// The lyrics shown here for the song at list index `index`.
    fn lyrics_shown(&self, index: u32) -> Option<SongLyrics> {
        let core = &self.client.core;
        let song = core.session.playlist(|p| p.ids().get(index as usize).cloned())?;
        let pick = core.lyrics_here(&song)?;
        Some(SongLyrics { song: song.id, origin: pick.origin.name(), timing: pick.lyrics.timing, lyrics: pick.lyrics })
    }

    fn out(&self, o: Out) {
        if let Some(out) = &*self.out.lock() {
            out.send(o);
        }
    }

    /// Starts a task [`Remote::stop`] waits for; none once stopped.
    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        {
            // Counted under the lock stop reads the count with: a task starts before stop counts, or not at all.
            let mut count = self.running.count.lock();
            if self.inner.lock().stopped {
                return;
            }
            *count += 1;
        }
        let running = self.running.clone();
        self.tasks.spawn(Box::pin(async move {
            task.await;
            *running.count.lock() -= 1;
            running.ended.notify();
        }));
    }

    /// Until `gap` passed, or sooner once `done` holds, rechecked at each [`Remote::timing`] notice.
    async fn wait_timing(&self, gap: Duration, done: impl Fn(&Inner) -> bool) {
        let mut sleep = self.tasks.sleep(gap);
        loop {
            let timing = self.timing.notified();
            if done(&self.inner.lock()) {
                return;
            }
            if let Either::Left(_) = select(&mut sleep, timing).await {
                return;
            }
        }
    }

    /// A GET through the client; None when the remote stopped or the request is no longer `current`
    /// meanwhile (it is cancelled).
    async fn get(&self, url: String, timeout_ms: u32, current: impl Fn(&Inner) -> bool) -> Option<Result<Vec<u8>, NetError>> {
        match select(std::pin::pin!(self.given_up(current)), std::pin::pin!(transport::get(&*self.client.transport, url, timeout_ms))).await {
            Either::Left(_) => None,
            Either::Right((got, _)) => Some(got),
        }
    }

    /// Until the remote stopped, or a request is no longer `current`, checked at each [`Remote::cancel`].
    async fn given_up(&self, current: impl Fn(&Inner) -> bool) {
        loop {
            let cancel = self.cancel.notified();
            {
                let i = self.inner.lock();
                if i.stopped || !current(&i) {
                    return;
                }
            }
            cancel.await;
        }
    }

    /// This device's clock, µs, as the remote's executor keeps it.
    fn now(&self) -> i64 {
        self.tasks.now_us()
    }

    fn next_id(&self) -> u64 {
        self.inner.lock().next_id()
    }

    /// This device's id, name and kind, as the relay is told them (the device id first).
    fn who(&self) -> Vec<(String, String)> {
        let kind = kind_name(self.me.kind);
        vec![("dev".into(), self.id.clone()), ("name".into(), self.me.name.clone()), ("kind".into(), kind)]
    }

    /// A poll for the events after `since`, held until there are some if `hold`.
    fn poll_url(&self, since: Option<u64>, hold: bool, serve: bool) -> String {
        let mut p = self.who();
        p.push(("serve".into(), (serve as u8).to_string()));
        if let Some(s) = since {
            p.push(("since".into(), s.to_string()));
            if hold {
                p.push(("hold".into(), "1".into()));
            }
        }
        self.client.core.server.read().url("noriRemote.poll", &p)
    }

    /// What the account's devices announce their doors with; None where devices pair one by one and are
    /// known by id.
    fn account_tag(&self) -> Option<String> {
        let user = self.client.core.account.read().as_ref().map(|a| a.user.clone()).unwrap_or_else(|| "youtube".into());
        pairing::shared_key(&self.client).map(|secret| lan::account_tag(&user, &secret))
    }

    /// Likes this account made on another device: this session's marks in the source each is kept in,
    /// and the cached pages they touch stale. A mark of a source the profile does not have is passed over.
    fn marked(&self, marks: Vec<wire::LibraryMark>) {
        if marks.is_empty() {
            return;
        }
        for mark in marks {
            let Ok(kept) = self.client.in_source(&mark.source) else { continue };
            for prefix in crate::cache_policy::stale(&crate::client::Write::Star { kind: mark.kind, id: mark.id.clone(), on: mark.on }) {
                let _ = kept.core.cache_stale(prefix);
            }
            kept.core.stars.lock().insert(mark.kind, mark.id, mark.on);
        }
        self.shown.marks_changed();
    }

    /// A like made here, of item `key`: shown in this device's state, and sent to nearby devices that keep
    /// marks.
    pub(crate) fn sync_mark(self: &Arc<Self>, kind: crate::client::Starrable, key: crate::ItemKey) {
        // Its queue's hearts are in its state.
        self.publish();
        if !self.client.core.session.settings.with_effective(|p| p.remote_control).unwrap_or(false) {
            return;
        }
        let Ok(kept) = self.client.in_source(&key.source) else { return };
        let Some(on) = kept.core.stars.lock().get(kind, &key.id) else { return };
        let (command, peers) = {
            let mut i = self.inner.lock();
            if i.stopped { return }
            let command = i.next_id();
            let peers: Vec<_> = i.peers.iter().filter(|p| p.library_marks)
                .map(|p| (p.member.id.clone(), p.base())).collect();
            (command, peers)
        };
        for (to, base) in peers {
            let op = Op::LibraryMarks { marks: vec![wire::LibraryMark { kind, id: key.id.clone(), on, source: key.source.clone() }] };
            self.out(Out::send(Link::Lan(base), Outgoing { to: Some(to), body: Some(Body::Command { id: command, op: Box::new(op) }), ..Default::default() }));
        }
    }

    fn announcement(&self, port: u16) -> Announcement {
        let mut txt = self.who();
        txt[0].0 = "id".into();
        txt.push(("marks".into(), "1".into()));
        txt.push(("acct".into(), self.account_tag().unwrap_or_default()));
        Announcement { name: format!("nori-{}", self.id), port, txt: txt.into_iter().map(|(key, value)| Param { key, value }).collect() }
    }

    /// Closes this device's door, and opens a new one while it serves; what is announced of it.
    fn reopen_door(self: &Arc<Self>, i: &mut Inner, serving: bool) -> Option<Announcement> {
        i.door = None;
        if serving { i.door = self.open_door(); }
        i.door.as_ref().filter(|_| serving).map(|d| self.announcement(d.port()))
    }

    fn open_door(self: &Arc<Self>) -> Option<Door> {
        let access = pairing::door_access(&self.client)?;
        let me = Member { id: self.id.clone(), name: self.me.name.clone(), kind: self.me.kind, state: None };
        let weak = Arc::downgrade(self);
        let paired = weak.clone();
        let opened = Door::open(
            me,
            access,
            Box::new(move |from, body| {
                if let (Some(r), Body::Command { id, op }) = (weak.upgrade(), body) {
                    r.obey(Via::Door, from.to_string(), id, *op, r.now());
                }
            }),
            Box::new(move |change| {
                if let Some(r) = paired.upgrade() {
                    r.door_paired(change);
                }
            }),
            self.tasks.clone(),
        );
        opened.map_err(|e| crate::alog::info(&format!("remote: no door: {e}"))).ok()
    }

    /// Asks whether the server relays: the relay poller's first poll, which is not held. Polls side by
    /// side could reach the relay out of order, a late one saying this device does not serve.
    fn probe(self: &Arc<Self>) {
        if self.client.core.lan_only() { return; }
        let poller = {
            let mut i = self.inner.lock();
            i.probes_asked += 1;
            if i.relay_poller.is_some() {
                return;
            }
            let poller = i.next_id();
            i.relay_poller = Some(poller);
            poller
        };
        self.spawn(self.clone().poll_relay(poller));
    }

    /// Tells the relay this device no longer serves.
    fn leave(&self) {
        let i = self.inner.lock();
        self.leave_locked(&i);
    }

    /// [`Remote::leave`], queued under the lock [`Remote::publish`] says this device's state under, so the
    /// relay hears them in the order they were decided.
    fn leave_locked(&self, i: &Inner) {
        if i.relay != RelaySupport::Unsupported {
            self.out(Out::Leave(self.poll_url(None, false, false)));
        }
    }

    /// Starts the pollers that should run and are not.
    fn keep_polling(self: &Arc<Self>) {
        let mut start_relay = None;
        let mut start_peers = Vec::new();
        {
            let now = self.now();
            let mut i = self.inner.lock();
            if i.wants_relay(now) {
                // A poll held from before this device served again keeps it off the account's list until it
                // ends: another replaces it.
                let stale = i.relay_poller.is_some() && i.holds_unlisted && i.serves(now);
                if stale {
                    self.cancel.notify();
                }
                if i.relay_poller.is_none() || stale {
                    i.holds_unlisted = false;
                    let poller = i.next_id();
                    i.relay_poller = Some(poller);
                    start_relay = Some(poller);
                }
            } else if i.relay_poller.is_some() {
                i.end_relay_poll();
                self.cancel.notify();
            }
            i.forget_lost();
            for k in 0..i.peers.len() {
                if i.peers[k].poller.is_none() && i.follows_peer(&i.peers[k].member.id) {
                    let poller = i.next_id();
                    i.peers[k].poller = Some(poller);
                    start_peers.push((i.peers[k].service.clone(), poller));
                }
            }
        }
        if let Some(poller) = start_relay {
            // An older poller resting after a failure ends now.
            self.retry.notify();
            self.spawn(self.clone().poll_relay(poller));
        }
        for (service, poller) in start_peers {
            self.spawn(self.clone().poll_peer(service, poller));
        }
        self.shown.changed();
    }

    async fn poll_relay(self: Arc<Self>, poller: u64) {
        let said_serving = self.clone().relay_polls(poller).await;
        // Its last poll, saying this device serves, may reach the relay after the leave: it goes again.
        let i = self.inner.lock();
        if said_serving && !i.serves(self.now()) {
            self.leave_locked(&i);
        }
    }

    /// Polls the relay while `poller` is current; whether its last poll said this device serves.
    async fn relay_polls(self: Arc<Self>, poller: u64) -> bool {
        let mut first_poll = true;
        let mut said_serving = false;
        let mut retry_ms = RETRY_MS;
        loop {
            // A leave reaching the relay after this poll would take the device off its list.
            let serves = self.inner.lock().serves(self.now());
            let sends = self.out.lock().as_ref().map(|o| o.0.clone()).filter(|_| serves);
            if let Some(sends) = sends {
                select(std::pin::pin!(self.given_up(|i| i.relay_poller == Some(poller))), std::pin::pin!(sends.left())).await;
            }
            let (url, probes) = {
                let now = self.now();
                let mut i = self.inner.lock();
                if i.relay_poller != Some(poller) {
                    return said_serving;
                }
                // A mirrored device paused out of sight, or this one: nothing else wants the relay.
                if !i.wants_relay(now) {
                    i.relay_poller = None;
                    return said_serving;
                }
                let hold = !first_poll && !i.relay_down;
                let url = self.poll_url(i.since, hold, i.serves(now));
                first_poll = false;
                said_serving = i.serves(now);
                i.holds_unlisted = hold && !said_serving;
                (url, i.probes_asked)
            };
            let poll = std::pin::pin!(transport::get(&*self.client.transport, url, POLL_TIMEOUT_MS));
            let got = match select(std::pin::pin!(self.given_up(|i| i.relay_poller == Some(poller))), poll).await {
                Either::Left(((), poll)) => {
                    // A poll saying this device serves may reach the relay after its leave: the leave goes
                    // again once the relay answered it (or the remote stopped).
                    if said_serving && !self.inner.lock().serves(self.now()) {
                        select(std::pin::pin!(self.given_up(|_| true)), poll).await;
                    }
                    return said_serving;
                }
                Either::Right((got, _)) => got,
            };
            let received = self.now();
            let asked_since = {
                let mut i = self.inner.lock();
                // Asked for before the rooms changed: its seq may pass events of a room it did not cover.
                if i.relay_poller != Some(poller) {
                    return said_serving;
                }
                i.probes_answered = probes;
                i.probing()
            };
            let found = support(&got);
            self.note_relay(found, &got);
            match (found, got) {
                (Some(RelaySupport::Supported), Ok(body)) => {
                    self.inner.lock().relay = RelaySupport::Supported;
                    retry_ms = RETRY_MS;
                    self.took(answer(&body).unwrap_or_default(), received);
                }
                // Asked again while this answer was on its way: the server may have gained the relay since.
                (Some(_), _) if asked_since => first_poll = true,
                (Some(_), _) => {
                    self.no_relay(poller);
                    return said_serving;
                }
                (None, _) => {
                    self.inner.lock().holds_unlisted = false;
                    if !std::mem::replace(&mut self.inner.lock().relay_down, true) {
                        self.follow_active();
                        self.shown.changed();
                    }
                    let retry = self.retry.notified();
                    if self.inner.lock().relay_poller == Some(poller) {
                        retry_ms = match select(self.tasks.sleep(Duration::from_millis(retry_ms)), retry).await {
                            Either::Left(_) => (retry_ms * 2).min(RETRY_MAX_MS),
                            Either::Right(_) => RETRY_MS,
                        };
                    }
                }
            }
        }
    }

    /// Logs what the relay's answer says of it when that differs from the last one: the relay answering,
    /// the server answering something else, the network failing.
    fn note_relay(&self, found: Option<RelaySupport>, got: &Result<Vec<u8>, NetError>) {
        let said = match (found, got) {
            (Some(RelaySupport::Supported), _) => "answers".to_string(),
            (Some(_), Ok(body)) => format!("is not there, the server said {}", String::from_utf8_lossy(&body[..body.len().min(120)])),
            (Some(_), Err(e)) => format!("is not there: {e}"),
            (None, Ok(_)) => return,
            (None, Err(e)) => format!("cannot be reached: {e}"),
        };
        if self.inner.lock().relay_said.replace(said.clone()).as_deref() != Some(&said) {
            crate::alog::info(&format!("remote: the relay {said}"));
        }
    }

    fn no_relay(&self, poller: u64) {
        let mut i = self.inner.lock();
        if i.relay_poller == Some(poller) {
            i.relay = RelaySupport::Unsupported;
            i.relay_poller = None;
        }
        drop(i);
        self.shown.changed();
    }

    /// A door answers no more.
    fn lan_gone(self: &Arc<Self>, service: &str) {
        self.inner.lock().peers.retain(|p| p.service != service);
        self.follow_active();
        self.shown.changed();
    }

    async fn poll_peer(self: Arc<Self>, service: String, poller: u64) {
        loop {
            let (base, since, peer) = {
                let mut i = self.inner.lock();
                let Some(at) = i.peers.iter().position(|p| p.service == service) else { return };
                if i.peers[at].poller != Some(poller) {
                    return;
                }
                if !i.follows_peer(&i.peers[at].member.id) {
                    i.peers[at].poller = None;
                    return;
                }
                (i.peers[at].base(), i.peers[at].since, i.peers[at].member.id.clone())
            };
            let Some(secret) = pairing::lan_key(&self.client, &peer) else { return };
            let query = match since {
                Some(s) => format!("/rest/noriRemote.poll?dev={}&since={s}&hold=1", self.id),
                None => format!("/rest/noriRemote.poll?dev={}", self.id),
            };
            let url = format!("{base}{}", lan::signed(&secret, "GET", &query, b"", self.tasks.unix_ms()));
            let Some(got) = self.get(url, POLL_TIMEOUT_MS, |_| true).await else { return };
            let got = got.ok().and_then(|b| serde_json::from_slice::<Answer>(&b).ok());
            let received = self.now();
            let Some(a) = got else {
                // Not there at this address: the next one it was seen at, until none answers.
                let gone = {
                    let mut i = self.inner.lock();
                    let Some(p) = i.peers.iter_mut().find(|p| p.service == service) else { return };
                    p.failed += 1;
                    p.bases.rotate_left(1);
                    p.failed >= p.bases.len()
                };
                if gone {
                    self.lan_gone(&service);
                    return;
                }
                continue;
            };
            let mut commands = Vec::new();
            let (from, base) = {
                let mut i = self.inner.lock();
                let Some(p) = i.peers.iter_mut().find(|p| p.service == service) else { return };
                p.since = Some(a.seq);
                let mut played = false;
                if let Some(m) = a.rooms.into_iter().flat_map(|r| r.members).next() {
                    if m.state != p.member.state {
                        p.received = received;
                    }
                    played = p.member.state.iter().chain(&m.state).any(|s| s.playing);
                    p.member.state = m.state;
                }
                p.failed = 0;
                let (from, base) = (p.member.id.clone(), p.base());
                if played {
                    i.heard_playing.insert(from.clone(), received);
                }
                commands.extend(a.events.into_iter().filter_map(|e| heard(&mut i, &from, e.body, received)));
                (from, base)
            };
            for (id, op) in commands {
                self.obey(Via::Peer(base.clone()), from.clone(), id, op, received);
            }
            self.follow_active();
            self.shown.changed();
        }
    }

    /// A relay poll's answer, received at `received` (this device's clock).
    fn took(self: &Arc<Self>, mut a: Answer, received: i64) {
        // A request from before this device served, reaching the relay late, takes it off the list.
        let unlisted = !a.rooms.iter().flat_map(|r| &r.members).any(|m| m.id == self.id && m.state.is_some());
        // The relay may still list this device from before it restarted: it is never one of the others.
        for r in &mut a.rooms {
            r.members.retain(|m| m.id != self.id);
        }
        let mut commands = Vec::new();
        let mut republish = false;
        {
            let mut i = self.inner.lock();
            let clock_before = i.timed();
            // Commands are heard from the first answer on: only then is this device's state said to the
            // relay, so no controller sends it one before it can hear it.
            let serves = i.serves(self.now());
            if serves && (i.since.is_none() || unlisted) {
                i.unsaid = true;
                republish = true;
            }
            i.since = Some(a.seq);
            i.relay_down = false;
            for m in a.rooms.iter().flat_map(|r| &r.members) {
                let before = i.rooms.iter().flat_map(|r| &r.members).find(|o| o.id == m.id).map(|o| &o.state);
                let played = before.into_iter().chain([&m.state]).flatten().any(|s| s.playing);
                if before != Some(&m.state) {
                    i.received.insert(m.id.clone(), received);
                }
                // It played until this answer if it plays, or did as last heard.
                if played {
                    i.heard_playing.insert(m.id.clone(), received);
                }
            }
            for e in a.events {
                if let Some((id, op)) = heard(&mut i, &e.from, e.body, received) {
                    commands.push((e.from, id, op));
                }
            }
            i.rooms = a.rooms;
            if i.timed() != clock_before {
                self.timing.notify();
            }
        }
        for (from, id, op) in commands {
            self.obey(Via::Relay, from, id, op, received);
        }
        if republish {
            self.publish();
        }
        self.follow_active();
        self.shown.changed();
    }

    /// Takes up the search the app asked for, if it did.
    fn discover_again(self: &Arc<Self>) {
        let on = self.inner.lock().looks_for_active;
        self.clone().set_discovering(on);
    }

    fn set_discovering(self: Arc<Self>, on: bool) {
        let browse = {
            let mut i = self.inner.lock();
            let on = on && !i.stopped && i.sight == Sight::Screen && matches!(i.active, Active::Here { .. }) && !i.playing.playing;
            if i.active.discovering() == on {
                return;
            }
            let before = i.browsing();
            i.active = Active::Here { discovering: on };
            if on {
                i.end_relay_poll();
                self.cancel.notify();
            }
            let browse = i.browsing();
            if !i.watching && !i.active.discovering() {
                i.end_peer_polls();
            }
            (before != browse).then_some(browse)
        };
        if let (Some(d), Some(on)) = (&self.discovery, browse) {
            d.browse(on);
        }
        self.follow_active();
        self.keep_polling();
    }

    /// Makes `to` the active device (None: this one), and follows it while it is another.
    fn set_active(self: &Arc<Self>, to: Option<String>, how: Becomes) {
        let browse = {
            let mut i = self.inner.lock();
            i.handed_at_rev = None;
            if i.active.mirror().map(|m| &m.id) == to.as_ref() {
                return;
            }
            let handed = !matches!(how, Becomes::Followed);
            let handed_at = to.as_deref().filter(|_| handed).and_then(|id| i.state_of(id)).map(|(s, _)| (s.instance, s.seq));
            let before = i.browsing();
            i.active.set_mirror(to.map(|id| {
                let mut m = Mirrored { handed_at, ..Mirrored::new(id, self.now()) };
                if let Becomes::HandedAs { id, state, at } = how {
                    m.handed(id, state, at);
                }
                m
            }));
            (before != i.browsing()).then_some(i.browsing())
        };
        if let (Some(d), Some(on)) = (&self.discovery, browse) {
            d.browse(on);
        }
        self.retime();
        self.follow_active();
        self.keep_polling();
    }

    /// This is the active device once the player has the queue handed here: shown before, its player
    /// would show what it held before the queue came. A player may take it later than it was given.
    fn switch_once_handed(self: &Arc<Self>) {
        let Some(before) = self.inner.lock().handed_at_rev else { return };
        if self.client.core.session.playlist(|p| p.rev()) != before {
            self.set_active(None, Becomes::Followed);
        }
    }

    /// What needs another clock changed: the time keeper starts again for it, or ends.
    fn retime(self: &Arc<Self>) {
        let generation = {
            let mut i = self.inner.lock();
            i.timing += 1;
            i.active.mirror().is_some().then_some(i.timing)
        };
        self.timing.notify();
        if let Some(generation) = generation {
            self.spawn(self.clone().keep_time(generation));
        }
    }

    /// While the mirrored device stays the same (`generation`), learns how its clock stands to this
    /// one's: a burst of time exchanges, then one every [`clock::EVERY_US`]. Only while it plays on screen
    /// (paused its playhead stands still, and off screen nothing shows it to the millisecond: nothing wakes
    /// for it), through its door when it is near, else through the relay, whose answer comes with a poll.
    async fn keep_time(self: Arc<Self>, generation: u64) {
        let mut sent = 0;
        let mut last = None;
        loop {
            if sent > 0 {
                let gap = if sent < clock::BURST { Duration::from_millis(BURST_GAP_MS) } else { Duration::from_micros(clock::EVERY_US as u64) };
                self.wait_timing(gap, |i| i.timing != generation || i.timed() != last).await;
            }
            let (id, link) = loop {
                let timing = self.timing.notified();
                {
                    let i = self.inner.lock();
                    if i.timing != generation {
                        return;
                    }
                    if i.wants_time() {
                        let Some(id) = i.timed() else { return };
                        let door = i.peers.iter().find(|p| p.member.id == id).map(|p| Link::Lan(p.base()));
                        break (id, door.or((i.relay != RelaySupport::Unsupported).then_some(Link::Relay)));
                    }
                }
                timing.await;
            };
            // Another clock: its burst again.
            if last.as_ref() != Some(&id) {
                sent = 0;
                last = Some(id.clone());
            }
            sent += 1;
            match link {
                Some(Link::Lan(base)) => {
                    let Some(secret) = pairing::lan_key(&self.client, &id) else { return };
                    let t1 = self.now();
                    let url = format!("{base}{}", lan::signed(&secret, "GET", &format!("/rest/noriRemote.time?dev={}&t1={t1}", self.id), b"", self.tasks.unix_ms()));
                    let Some(got) = self.get(url, 5_000, |_| true).await else { return };
                    let t4 = self.now();
                    match got {
                        Ok(body) => {
                            if let Ok(Body::Clock { t1, t2, t3 }) = serde_json::from_slice(&body) {
                                let mut i = self.inner.lock();
                                if let Some(m) = i.active.mirror_mut().filter(|m| m.id == id) {
                                    m.reached();
                                }
                                timed(&mut i, &id, clock::Exchange { t1, t2, t3, t4 });
                                drop(i);
                                self.shown.changed();
                            }
                        }
                        // Without the relay nothing else reaches it; with it, the relay's exchanges decide.
                        Err(NetError::Transport { .. }) => {
                            let lost = {
                                let mut i = self.inner.lock();
                                let alone = i.relay == RelaySupport::Unsupported;
                                i.active.mirror_mut().filter(|m| alone && m.id == id).is_some_and(|m| m.lost(t4))
                            };
                            if lost {
                                self.shown.changed();
                            }
                        }
                        Err(_) => {}
                    }
                }
                Some(Link::Relay) => {
                    let waited = sent > clock::BURST;
                    let now = self.now();
                    let lost = self.inner.lock().active.mirror_mut().filter(|m| m.id == id).is_some_and(|m| m.asked_time(waited, now));
                    if lost {
                        self.shown.changed();
                    }
                    let command = Body::Command { id: self.next_id(), op: Box::new(Op::Clock { t1: self.now() }) };
                    self.out(Out::send(Link::Relay, Outgoing { to: Some(id), body: Some(command), ..Default::default() }));
                }
                None => {}
            }
        }
    }

    /// Takes the mirrored device's newest state, follows it on to the device it handed its playback to,
    /// lets it go once it is gone, and asks for the next page of its queue.
    fn follow_active(self: &Arc<Self>) {
        // Other devices' states arrived: a lyrics view following one looks again.
        self.client.core.lyrics_moved();
        let gone = {
            let mut i = self.inner.lock();
            let gone = i.active.taking().is_some_and(|t| !i.listed(&t.from));
            if gone { i.active.cancel_taking(); }
            gone
        };
        if gone { self.keep_polling(); }
        let discovered = {
            let mut i = self.inner.lock();
            let to = if i.active.discovering() && !i.playing.playing {
                i.peers.iter().map(|p| &p.member).chain(i.rooms.iter().filter(|_| !i.relay_down).flat_map(|r| &r.members))
                    .find(|m| i.state_of(&m.id).is_some_and(|(s, _)| s.playing && s.index.is_some() && !i.before_handing_here(&self.id, &m.id, s)))
                    .map(|m| m.id.clone())
            } else {
                None
            };
            to.map(|id| {
                let before = i.browsing();
                i.active = Active::There(Mirrored::new(id, self.now()));
                if !i.watching {
                    i.end_peer_polls();
                }
                (before != i.browsing()).then_some(i.browsing())
            })
        };
        if let Some(browse) = discovered {
            if let (Some(d), Some(on)) = (&self.discovery, browse) {
                d.browse(on);
            }
            self.retime();
            self.keep_polling();
        }
        let mut page = None;
        let mut liked = Vec::new();
        let next = {
            let mut i = self.inner.lock();
            let Some(id) = i.active.mirror().map(|m| m.id.clone()) else { return };
            if !i.listed(&id) {
                i.active.set_mirror(None);
                drop(i);
                self.retime();
                self.keep_polling();
                self.discover_again();
                return;
            }
            let heard = i.state_of(&id).map(|(s, at)| (s.clone(), at.unwrap_or_else(|| self.now())));
            let me = self.id.clone();
            let m = i.active.mirror_mut().expect("mirrored");
            if let (Some((st, _)), Some(last)) = (&heard, m.last()) {
                liked = liked_since(last, st);
            }
            let moved = match heard {
                Some((st, at)) if m.heard(&st, at, &me) => {
                    // It may have started or stopped playing: the time keeper looks again.
                    self.timing.notify();
                    let newer = m.handed_at.is_none_or(|h| (st.instance, st.seq) > h);
                    st.handed_to.filter(|to| *to != me && *to != id && newer)
                }
                _ => None,
            };
            if moved.is_none() {
                if let Some(from) = m.wanted() {
                    m.asking = Some(from);
                    page = Some((id, from));
                }
            }
            moved
        };
        self.marked(liked);
        if let Some(to) = next {
            return self.set_active(Some(to), Becomes::Handed);
        }
        if let Some((id, from)) = page {
            self.clone().send(id, Op::Page { from, count: PAGE });
        }
    }

    /// Carries out a command, received at `received` (this device's clock), and answers it.
    fn obey(self: &Arc<Self>, via: Via, from: String, id: u64, op: Op, received: i64) {
        let body = match op {
            Op::LibraryMarks { marks } => {
                let allowed = matches!(via, Via::Door) && !self.inner.lock().stopped
                    && self.client.core.session.settings.with_effective(|p| p.remote_control).unwrap_or(false);
                let refusal = if allowed {
                    self.marked(marks);
                    self.publish();
                    None
                } else {
                    Some(Refusal::NotAllowed)
                };
                Body::Ack { id, refusal }
            }
            Op::Clock { t1 } => Body::Clock { t1, t2: received, t3: self.now() },
            Op::Page { from: turn, count } => {
                let q = self.read_queue(|_, len| {
                    let start = (turn as usize).min(len);
                    start..(turn.saturating_add(count.min(PAGE_MAX)) as usize).min(len)
                });
                Body::Page { id, rev: q.rev, from: turn, entries: q.entries }
            }
            op => {
                let taken = Obeyed { from: from.clone(), id };
                let again = {
                    let mut i = self.inner.lock();
                    let again = i.taken.contains(&taken);
                    if !again {
                        if i.taken.len() == TAKEN_KEPT {
                            i.taken.pop_front();
                        }
                        i.taken.push_back(taken.clone());
                    }
                    again
                };
                let refusal = if again { None } else { self.carry_out(&via, &from, id, op).err() };
                if refusal.is_some() {
                    self.inner.lock().taken.retain(|t| *t != taken);
                }
                Body::Ack { id, refusal }
            }
        };
        self.answer_to(via, from, body);
    }

    fn answer_to(&self, via: Via, to: String, body: Body) {
        match via {
            Via::Relay => self.out(Out::send(Link::Relay, Outgoing { to: Some(to), body: Some(body), ..Default::default() })),
            Via::Door => {
                if let Some(d) = &self.inner.lock().door {
                    d.reply(&to, body);
                }
            }
            Via::Peer(base) => self.out(Out::send(Link::Lan(base), Outgoing { to: Some(to), body: Some(body), ..Default::default() })),
        }
    }

    fn carry_out(self: &Arc<Self>, via: &Via, from: &str, id: u64, mut op: Op) -> Result<(), Refusal> {
        let (rev, len) = self.client.core.session.playlist(|p| (p.rev(), p.len() as u32));
        admit(&op, rev, len)?;
        if let Op::Replace { transfer, .. } = &op {
            let mut i = self.inner.lock();
            if let Some(request) = transfer {
                if !i.active.taking().is_some_and(|t| t.from == from && t.id == *request) {
                    return Err(Refusal::Stale);
                }
            }
            let stale = i.active.taking().is_some_and(|t| t.from == from && t.rev != rev);
            let held = i.active.taking().is_some_and(|t| t.held);
            let cancelled = i.active.cancel_taking();
            drop(i);
            if cancelled {
                self.keep_polling();
            }
            if stale {
                return Err(Refusal::Stale);
            }
            if held {
                if let Op::Replace { play, .. } = &mut op {
                    *play = true;
                }
            }
        }
        // Said with the next state published, which shows what the player made of it.
        {
            let mut i = self.inner.lock();
            i.obeyed.retain(|o| o.from != from);
            i.obeyed.push(Obeyed { from: from.to_string(), id });
        }
        match op {
            Op::Transfer { to, listen_handoff } => {
                let transfer = (to == from).then_some(id);
                self.transfer(via, from, to, transfer, listen_handoff);
            }
            Op::LyricsTiming { song, dir } => self.client.core.lyrics_retime(crate::ItemKey::own(song), dir),
            op => {
                // A queue sent here plays here: this is the active device.
                let replaced = matches!(op, Op::Replace { .. });
                if let Op::Replace { listen, songs, mix, .. } = &op {
                    // Before the song starts: its ending mixes by the plan it came with.
                    if let Some(m) = mix {
                        if let (Some(from), Ok(plan)) = (songs.get(m.from as usize), serde_json::from_str::<TransitionPlan>(&m.plan)) {
                            self.client.core.session.planner.handed(&crate::Keyed::key(from), &crate::ItemKey::own(&m.into), &plan);
                        }
                    }
                    self.client.core.session.receive_listen(listen.clone());
                    let mut i = self.inner.lock();
                    i.handed_to = None;
                    i.handed_by = i.state_of(from).map(|(s, _)| (from.to_string(), (s.instance, s.seq)));
                }
                self.player.apply(op);
                // Once the player has the queue, which it may take later than now; its reports while it
                // takes it come before its song does.
                if replaced {
                    self.inner.lock().handed_at_rev = Some(rev);
                    self.switch_once_handed();
                }
            }
        }
        Ok(())
    }

    /// Sends `op` to device `device` as command `id`.
    fn command(self: Arc<Self>, id: u64, device: String, op: Op) {
        if let Op::Add { songs, .. } | Op::Replace { songs, .. } = &op {
            if self.refuse_other_source(&device) || self.refuse_sources_songs(&device, songs) {
                return;
            }
        }
        let mut foreseen = false;
        let link = {
            let mut i = self.inner.lock();
            if let Some(m) = i.active.mirror_mut().filter(|m| m.id == device) {
                match op {
                    Op::Remove { index, .. } => {
                        if let Some(e) = m.rows().into_iter().find(|e| e.index == index) {
                            m.taken.push((e.song(), index));
                        }
                    }
                    Op::Clear => m.cleared = true,
                    _ => {}
                }
                m.foresee(id, &op, self.now());
                // A play foreseen starts the time keeper, and a foresight ends on time.
                self.timing.notify();
                foreseen = true;
            }
            i.refused.remove(&device);
            let lan = i.peers.iter().find(|p| p.member.id == device).map(|p| Link::Lan(p.base()));
            match lan {
                Some(l) => l,
                None if i.relay == RelaySupport::Unsupported => return,
                None => Link::Relay,
            }
        };
        if foreseen {
            self.end_foresight();
        }
        self.out(Out::send(link, Outgoing { to: Some(device), body: Some(Body::Command { id, op: Box::new(op) }), ..Default::default() }));
        self.shown.changed();
    }

    /// Whether songs handed between this device and device `id` would not play on the other (as its last
    /// state says): they are refused here, as the device would ([`songs_refused`]).
    fn refuse_other_source(&self, id: &str) -> bool {
        let kind = self.client.core.kind();
        let mut i = self.inner.lock();
        let refused = i.state_of(id).and_then(|(s, _)| s.source.as_deref()).and_then(|there| songs_refused(&kind, there));
        if let Some(r) = refused {
            i.refused.insert(id.to_string(), r);
            drop(i);
            self.shown.changed();
        }
        refused.is_some()
    }

    /// Whether `songs` hold a song of one of the profile's other sources, which device `id` does not
    /// have: refused here, as songs of another source are.
    fn refuse_sources_songs(&self, id: &str, songs: &[Song]) -> bool {
        let other = songs.iter().any(|s| s.source.is_some());
        if other {
            self.inner.lock().refused.insert(id.to_string(), Refusal::OtherSource);
            self.shown.changed();
        }
        other
    }

    /// Takes the playback back here: the previous device goes on being shown until it answers with its
    /// queue, for [`FORESEEN_US`] at most, so one that is gone holds the controls no longer than that.
    fn pull(self: &Arc<Self>, from: String) {
        if self.refuse_other_source(&from) {
            return;
        }
        let id = self.next_id();
        let rev = self.client.core.session.playlist(|p| p.rev());
        let link = {
            let mut i = self.inner.lock();
            let link = i.peers.iter().find(|p| p.member.id == from).map_or(Link::Relay, |p| Link::Lan(p.base()));
            i.active.take_back(PendingTransfer { from: from.clone(), id, rev, held: false });
            link
        };
        self.out(Out::send(link, Outgoing { to: Some(from), body: Some(Body::Command { id, op: Box::new(Op::Transfer { to: self.id.clone(), listen_handoff: true }) }), ..Default::default() }));
        self.keep_polling();
        let me = self.clone();
        self.spawn(async move {
            me.wait_timing(Duration::from_micros(FORESEEN_US as u64), |i| i.stopped).await;
            me.taken_late(id);
        });
    }

    /// The queue asked for by command `id` has not come: the controls are here while it is awaited.
    fn taken_late(self: &Arc<Self>, id: u64) {
        let released = {
            let mut i = self.inner.lock();
            let late = matches!(&i.active, Active::Taking(m, t) if t.id == id && m.id == t.from);
            if late {
                i.active.set_mirror(None);
            }
            late
        };
        if released {
            self.retime();
            self.keep_polling();
        }
    }

    /// Play was held for the queue asked for by command `id`, which has not come: it plays here.
    fn held_too_long(self: &Arc<Self>, id: u64) {
        let held = {
            let mut i = self.inner.lock();
            let held = matches!(&i.active, Active::Awaiting(t) if t.id == id && t.held);
            if held {
                i.active.cancel_taking();
            }
            held
        };
        if held {
            self.keep_polling();
            self.player.apply(Op::Play);
            self.shown.changed();
        }
    }

    /// Hands the queue, its play order, shuffle, repeat and the position to device `to`, then pauses here
    /// and follows `to`, the active device now. In the middle of a mix it hands the song mixed out of, where
    /// its ending is, with the transition's plan, so the mix plays on there as it was.
    fn transfer(self: &Arc<Self>, via: &Via, from: &str, to: String, transfer: Option<u64>, listen_handoff: bool) {
        let session = &self.client.core.session;
        // A weighted shuffle's list is already in play order: shown shuffled, it goes as that order.
        let (ids, index, order, shuffle, repeat) = session.playlist(|p| (p.ids().to_vec(), p.current(), p.lit().then(|| p.play_order().map(|i| i as u32).collect()), p.lit(), p.repeat()));
        let Some(current) = index else { return };
        let songs: Vec<Song> = ids.iter().map(|id| session.song(id).unwrap_or_else(|| Song::only_key(id.clone()))).collect();
        if to != from && self.refuse_sources_songs(&to, &songs) {
            return;
        }
        let (playing, index, position_ms, mix, handed) = {
            let mut i = self.inner.lock();
            i.handed_to = Some(to.clone());
            let now = self.now();
            let shown = DeviceState { playing: i.playing.playing, buffering: false, position_ms: i.position_now(now), handed_to: None, obeyed: Vec::new(), ..self.state_now(&i) };
            let mixed_out_of = i.playing.mix_from.filter(|&from| i.playing.mixing && (from as usize) < ids.len());
            let (index, position_ms, mix) = match mixed_out_of {
                Some(from) => {
                    let mix = session.planner.made(&ids[from as usize]).flatten().and_then(|plan| mix_of(from, &plan));
                    (from, i.mix_position_now(now), mix)
                }
                None => (current as u32, i.position_now(now), None),
            };
            (i.playing.playing, index, position_ms, mix, shown)
        };
        let accepts_listen = (to == from && listen_handoff) || {
            let i = self.inner.lock();
            i.peers.iter().map(|p| &p.member).chain(i.rooms.iter().flat_map(|r| &r.members))
                .any(|m| m.id == to && m.state.as_ref().is_some_and(|s| s.listen_handoff))
        };
        let listen = accepts_listen.then(|| session.hand_listen(self.now() / 1_000)).flatten();
        let op = Op::Replace { songs, index, position_ms, play: playing, order, shuffle, repeat, transfer, listen, mix };
        let id = self.next_id();
        let command = Body::Command { id, op: Box::new(op) };
        if to == from {
            self.answer_to(via.clone(), to.clone(), command);
        } else {
            let link = self.inner.lock().peers.iter().find(|p| p.member.id == to).map_or(Link::Relay, |p| Link::Lan(p.base()));
            self.out(Out::send(link, Outgoing { to: Some(to.clone()), body: Some(command), ..Default::default() }));
        }
        self.player.apply(Op::Pause);
        self.set_active(Some(to), Becomes::HandedAs { id, state: Box::new(handed), at: self.now() });
        self.end_foresight();
        self.shown.changed();
        self.publish();
    }

    /// The songs at the turns of the play order `span` picks (from where the song heard is, and how many
    /// there are), with the queue's revision, length, shuffle and repeat.
    fn read_queue(&self, span: impl FnOnce(Option<usize>, usize) -> Range<usize>) -> QueueRead {
        self.read_queue_at(&self.inner.lock(), span)
    }

    fn read_queue_at(&self, i: &Inner, span: impl FnOnce(Option<usize>, usize) -> Range<usize>) -> QueueRead {
        let session = &self.client.core.session;
        let heard = i.playing.index.map(|i| i as usize);
        let (mut entries, index, rev, len, shuffle, repeat) = session.playlist(|p| {
            let current = heard.filter(|&i| i < p.len()).or(p.current());
            let at = current.and_then(|c| p.play_order().position(|o| o == c));
            let r = span(at, p.play_order().count());
            let entries: Vec<Entry> = session.store(|s| {
                p.play_order()
                    .skip(r.start)
                    .take(r.len())
                    .zip(r.start..)
                    .map(|(i, turn)| {
                        let id = &p.ids()[i];
                        match s.songs.get(id) {
                            Some((song, _)) => Entry::of(i as u32, turn as u32, song),
                            None => Entry::of(i as u32, turn as u32, &Song::only_key(id.clone())),
                        }
                    })
                    .collect()
            });
            (entries, current.map(|c| c as u32), p.rev(), p.len() as u32, p.lit(), p.repeat())
        });
        // Hearts as this device shows them: pressed here or by another device since the song was read,
        // listed by the song's source or kept here.
        for e in &mut entries {
            e.starred = self.client.core.starred_in(e.source.clone(), crate::client::Starrable::Song, &e.id, e.starred);
        }
        QueueRead { entries, index, rev, len, shuffle, repeat }
    }

    /// This device's state now, its position where the song is at this moment.
    fn state_now(&self, i: &Inner) -> DeviceState {
        let q = self.read_queue_at(i, |at, len| {
            let at = at.unwrap_or(0);
            at.saturating_sub(ENTRIES_BEFORE)..(at + ENTRIES_AFTER + 1).min(len)
        });
        let p = i.playing;
        let mut st = DeviceState {
            seq: i.seq,
            listen_handoff: true,
            instance: self.instance,
            playing: p.playing,
            buffering: p.buffering,
            mixing: p.mixing,
            position_ms: p.position_ms,
            index: q.index,
            rev: q.rev,
            len: q.len,
            entries: q.entries,
            volume: p.volume,
            shuffle: q.shuffle,
            repeat: q.repeat,
            handed_to: i.handed_to.clone(),
            obeyed: i.obeyed.clone(),
            at_us: None,
            rate: Some(p.rate),
            source: Some(self.client.core.kind().id().to_string()),
            outputs: i.outputs.clone(),
            lyrics: q.index.and_then(|at| self.lyrics_shown(at)),
        };
        let now = self.now();
        st.position_ms = i.position_at_of(&st, now);
        st.at_us = Some(now);
        st
    }

    /// Publishes this device's state where it is followed, unless only time moved on.
    fn publish(self: &Arc<Self>) {
        {
            let mut i = self.inner.lock();
            let mut state = self.state_now(&i);
            if !i.unsaid && i.published.as_ref().is_some_and(|(last, _)| same_but_time(last, &state)) {
                return;
            }
            i.unsaid = false;
            i.seq += 1;
            state.seq = i.seq;
            i.published = Some((state.clone(), self.now()));
            if let Some(d) = &i.door {
                d.publish(state.clone());
            }
            let heard = i.since.is_some();
            // Listed on the relay only while it polls there, so a controller's command is heard; queued under
            // the lock its leave is queued under, so a leave decided after it goes after it.
            if i.serves(self.now()) && heard && i.relay != RelaySupport::Unsupported {
                self.out(Out::send(Link::Relay, Outgoing { state: Some(state), ..Default::default() }));
            }
        }
        self.shown.changed();
    }
}

/// What [`Remote::read_queue`] read.
struct QueueRead {
    entries: Vec<Entry>,
    index: Option<u32>,
    rev: u64,
    len: u32,
    shuffle: bool,
    repeat: u8,
}

/// The lyrics another device sent, as shown here; none from an origin this version does not know.
fn lyrics_pick(l: &SongLyrics) -> Option<LyricsPick> {
    let origin = nori_settings::lyrics_sources::LyricsOrigin::named(&l.origin)?;
    Some(LyricsPick { lyrics: nori_model::Lyrics { timing: l.timing, ..l.lyrics.clone() }, origin })
}

/// The transition planned out of list index `from`, as a device handed the queue mid-mix gets it.
fn mix_of(from: u32, plan: &Plan) -> Option<Mix> {
    Some(Mix { from, into: plan.incoming_id.id.clone(), plan: serde_json::to_string(&plan.mixer).ok()? ,
        position_ms: None,
        rate: None})
}

/// Event `body` from device `from` arrived at `received` (this device's clock): an answer, a page or a
/// time exchange is noted in `i`; a command is handed back, to obey once `i` is let go.
fn heard(i: &mut Inner, from: &str, body: Body, received: i64) -> Option<(u64, Op)> {
    if let Some(m) = i.active.mirror_mut().filter(|m| m.id == from) {
        m.reached();
    }
    match body {
        Body::Command { id, op } => return Some((id, *op)),
        Body::Ack { id, refusal } => note(i, from, id, refusal, received),
        Body::Page { rev, from: turn, entries, .. } => paged(i, from, rev, turn, entries),
        Body::Clock { t1, t2, t3 } => timed(i, from, clock::Exchange { t1, t2, t3, t4: received }),
    }
    None
}

/// A page of the queue of device `from` arrived.
fn paged(i: &mut Inner, from: &str, rev: u64, turn: u32, entries: Vec<Entry>) {
    if let Some(m) = i.active.mirror_mut().filter(|m| m.id == from) {
        m.page(rev, turn, entries);
    }
}

/// A time exchange with device `from` came back.
fn timed(i: &mut Inner, from: &str, exchange: clock::Exchange) {
    if let Some(m) = i.active.mirror_mut().filter(|m| m.id == from) {
        m.clock.add(exchange);
    }
}

/// Device `from` answered command `id`; a refusal ends its foresight.
fn note(i: &mut Inner, from: &str, id: u64, refusal: Option<Refusal>, now: i64) {
    match refusal {
        Some(r) => {
            i.refused.insert(from.to_string(), r);
            if let Some(m) = i.active.mirror_mut().filter(|m| m.id == from) {
                m.forget(Some(id), now);
            }
        }
        None => {
            i.refused.remove(from);
        }
    }
}

/// The songs whose like changed from state `last` to `now` of the same device: its account's likes.
fn liked_since(last: &DeviceState, now: &DeviceState) -> Vec<wire::LibraryMark> {
    now.entries
        .iter()
        .filter(|e| last.entries.iter().any(|l| l.id == e.id && l.source == e.source && l.starred != e.starred))
        .map(|e| wire::LibraryMark { kind: crate::client::Starrable::Song, id: e.id.clone(), on: e.starred, source: e.source.clone() })
        .collect()
}

/// Whether `now` is `last` with only its position run on as time passed.
fn same_but_time(last: &DeviceState, now: &DeviceState) -> bool {
    let elapsed_ms = now.at_us.zip(last.at_us).map_or(0, |(now, last)| (now - last) / 1000);
    let expected = nori_remote::position_now(last, elapsed_ms);
    // Each field named, so a new one is compared too.
    let DeviceState { instance, seq: _, listen_handoff, playing, buffering, mixing, position_ms: _, at_us: _, rate, index, rev, len, entries, volume, shuffle, repeat, handed_to, obeyed, source, outputs, lyrics } = last;
    (expected - now.position_ms).abs() <= POSITION_SLACK_MS
        && *instance == now.instance
        && *listen_handoff == now.listen_handoff
        && *playing == now.playing
        && *buffering == now.buffering
        && *mixing == now.mixing
        && *rate == now.rate
        && *index == now.index
        && *rev == now.rev
        && *len == now.len
        && *volume == now.volume
        && *shuffle == now.shuffle
        && *repeat == now.repeat
        && *handed_to == now.handed_to
        && *obeyed == now.obeyed
        && *source == now.source
        && *outputs == now.outputs
        && *entries == now.entries
        && *lyrics == now.lyrics
}

/// Why songs of a device playing from `here` and one playing from `there` (a profile's kind as its
/// state says) cannot go from one to the other; None when they can. Local files play only on their
/// device, and another source's songs do not play here.
pub(crate) fn songs_refused(here: &crate::settings::ServerKind, there: &str) -> Option<Refusal> {
    let local = crate::settings::ServerKind::Local;
    if *here == local || there == local.id() {
        Some(Refusal::DeviceFiles)
    } else if there != here.id() {
        Some(Refusal::OtherSource)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn each_output_shows_once_through_the_device_playing_and_none_this_one_reaches() {
        use nori_remote::wire::CastOutput;
        let speaker = |id: &str| CastOutput { plugin: "p".into(), id: id.into(), name: id.to_uppercase(), look: Default::default() };
        let device = |id: &str, outputs: Vec<CastOutput>| RemoteDevice { id: id.into(), name: id.to_uppercase(), kind: DeviceKind::Phone, state: Some(DeviceState { outputs, ..Default::default() }), now: None, age_ms: 0, nearby: true, refused: None };
        let devices = [device("a", vec![speaker("kitchen"), speaker("hall")]), device("b", vec![speaker("kitchen"), speaker("bath")]), device("c", vec![speaker("own")])];
        let list = |active| reached(&[speaker("own")], &devices, active).into_iter().map(|r| (r.output.id, r.device)).collect::<Vec<_>>();
        let pair = |o: &str, d: &str| (o.to_string(), d.to_string());
        assert_eq!(list(None), [pair("kitchen", "a"), pair("hall", "a"), pair("bath", "b")]);
        assert_eq!(list(Some("b")), [pair("kitchen", "b"), pair("bath", "b"), pair("hall", "a")], "the music need not move");
    }

    use super::*;
    use crate::ItemKey;

    struct Quiet;
    impl RemotePlayer for Quiet { fn apply(&self, _: Op) {} }
    impl RemoteShown for Quiet {
        fn changed(&self) {}
        fn marks_changed(&self) {}
    }

    #[test]
    fn the_players_controls_become_the_devices_commands() {
        let mut m = Mirror { id: "desk".into(), name: "Desk".into(), kind: DeviceKind::Desktop, rows: Vec::new(), at: None, len: 3, rev: 7, playing: true, buffering: false, mixing: false, position_ms: 0, rate: 1.0, at_us: 0, shuffle: false, repeat: 0, next: None, previous: None, volume: Some(40), refused: None };
        let pressed = [
            (Press::Toggle, Some(Op::Pause)),
            (Press::Play, Some(Op::Play)),
            (Press::Seek { ms: -40 }, Some(Op::Seek { ms: 0 })),
            (Press::Jump { index: 1 }, Some(Op::Jump { index: 1, rev: 7 })),
            (Press::Repeat { mode: 2 }, Some(Op::Repeat { mode: 2 })),
            (Press::Remove { index: 2 }, Some(Op::Remove { index: 2, rev: 7 })),
            (Press::Move { from: 2, to: 0 }, Some(Op::Move { from: 2, to: 0, rev: 7 })),
            (Press::Clear, Some(Op::Clear)),
            (Press::Volume { level: 0.254 }, Some(Op::Volume { percent: 25 })),
            (Press::Volume { level: 0.4 }, None),
        ];
        for (press, op) in pressed {
            assert_eq!(m.op(press), op, "{press:?}");
        }
        m.playing = false;
        assert_eq!(m.op(Press::Toggle), Some(Op::Play));
        m.volume = None;
        assert_eq!(m.op(Press::Volume { level: 0.9 }), None, "a volume the device does not offer");
    }

    #[test]
    fn a_bluetooth_play_or_pause_leaves_the_device_playing_and_its_skips_reach_it() {
        let m = Mirror { id: "desk".into(), name: "Desk".into(), kind: DeviceKind::Desktop, rows: Vec::new(), at: None, len: 3, rev: 7, playing: true, buffering: false, mixing: false, position_ms: 0, rate: 1.0, at_us: 0, shuffle: false, repeat: 0, next: None, previous: None, volume: Some(40), refused: None };
        // press: from this device, from Bluetooth
        let table = [
            (Press::Pause, Some(Op::Pause), None),
            (Press::Play, Some(Op::Play), None),
            (Press::Toggle, Some(Op::Pause), None),
            (Press::Next, Some(Op::Next), Some(Op::Next)),
            (Press::Previous, Some(Op::Previous), Some(Op::Previous)),
        ];
        for (press, here, bluetooth) in table {
            assert_eq!(m.system_press(press, PressedOn::ThisDevice), here, "{press:?} here");
            assert_eq!(m.system_press(press, PressedOn::Bluetooth), bluetooth, "{press:?} from Bluetooth");
        }
    }

    #[test]
    fn a_volume_key_steps_the_devices_volume_by_fives_within_its_range() {
        let mut m = Mirror { id: "desk".into(), name: "Desk".into(), kind: DeviceKind::Desktop, rows: Vec::new(), at: None, len: 0, rev: 0, playing: true, buffering: false, mixing: false, position_ms: 0, rate: 1.0, at_us: 0, shuffle: false, repeat: 0, next: None, previous: None, volume: None, refused: None };
        assert_eq!(m.volume_key(true), None, "a volume the device does not offer");
        // volume now: up, down
        let table = [(40, 45, 35), (42, 45, 40), (98, 100, 95), (100, 100, 95), (3, 5, 0), (0, 5, 0)];
        for (now, up, down) in table {
            m.volume = Some(now);
            assert_eq!((m.volume_key(true), m.volume_key(false)), (Some(up), Some(down)), "from {now}");
        }
    }

    #[test]
    fn a_system_volume_panel_sees_the_devices_volume_one_key_step_a_notch() {
        let mut m = Mirror { id: "desk".into(), name: "Desk".into(), kind: DeviceKind::Desktop, rows: Vec::new(), at: None, len: 0, rev: 0, playing: true, buffering: false, mixing: false, position_ms: 0, rate: 1.0, at_us: 0, shuffle: false, repeat: 0, next: None, previous: None, volume: None, refused: None };
        assert_eq!(m.volume_step(), None, "a volume the device does not offer");
        // volume now: the notch shown, the volume of the notch above
        for (now, step, above) in [(0, 0, 5), (2, 0, 5), (3, 1, 10), (45, 9, 50), (47, 9, 50), (100, 20, 100)] {
            m.volume = Some(now);
            assert_eq!(m.volume_step(), Some(step), "{now}");
            assert_eq!(mirror_step_volume(step + 1), above, "above {now}");
        }
        assert_eq!(mirror_step_volume(u8::MAX), 100, "beyond the panel's notches");
    }

    #[test]
    fn a_mirrors_skips_wrap_by_its_repeat_once_every_row_is_known() {
        let (some, none) = (Some, None::<u32>);
        // at, rows known, len, repeat: next, previous
        let table = [
            (None, 3, 3, 2, none, none),
            (some(0), 3, 3, 0, some(1), none),
            (some(1), 3, 3, 0, some(2), some(0)),
            (some(2), 3, 3, 0, none, some(1)),
            (some(0), 3, 3, 1, some(1), some(2)),
            (some(2), 3, 3, 1, some(0), some(1)),
            (some(0), 3, 3, 2, some(1), some(2)),
            (some(2), 3, 3, 2, some(0), some(1)),
            (some(0), 1, 1, 2, some(0), some(0)),
            (some(0), 3, 5, 2, some(1), none),
            (some(2), 3, 5, 1, none, some(1)),
        ];
        for (at, rows, len, repeat, next, previous) in table {
            assert_eq!(skips(at, rows, len, repeat), (next, previous), "at {at:?} of {rows}/{len}, repeat {repeat}");
        }
    }

    #[test]
    fn controls_taken_back_wait_for_the_queue_while_the_device_shows() {
        let mirror = |id: &str| Mirrored::new(id.into(), 0);
        let taking = PendingTransfer { from: "desk".into(), id: 1, rev: 0, held: false };
        let mut a = Active::Here { discovering: true };
        a.set_mirror(Some(mirror("desk")));
        assert!(matches!(&a, Active::There(m) if m.id == "desk"), "a device mirrored ends the discovery");
        a.take_back(taking);
        assert!(matches!(&a, Active::Taking(m, t) if m.id == "desk" && t.id == 1));
        a.set_mirror(Some(mirror("tv")));
        assert!(matches!(&a, Active::Taking(m, t) if m.id == "tv" && t.id == 1), "followed on, the queue is still awaited");
        a.set_mirror(None);
        assert!(matches!(&a, Active::Awaiting(t) if t.id == 1), "late, the controls are here");
        assert!(a.cancel_taking());
        assert!(matches!(a, Active::Here { discovering: false }));
        assert!(!a.cancel_taking());

        let mut a = Active::Here { discovering: true };
        a.here();
        a.set_mirror(None);
        assert!(a.discovering(), "nothing mirrored, the discovery goes on");
    }

    #[test]
    fn a_mirrored_device_is_gone_after_three_unanswered_exchanges_until_heard() {
        let mut m = Mirrored::new("tv".into(), 0);
        assert!(!m.asked_time(true, 1) && !m.asked_time(true, 2));
        assert!(!m.asked_time(false, 3), "a burst does not wait between exchanges");
        assert!(m.asked_time(true, 4), "gone is news once");
        assert!(!m.asked_time(true, 5) && !m.lost(6));
        assert!(matches!(m.presence, Presence::Gone { since: 4 }));
        m.reached();
        assert!(!m.asked_time(true, 7), "heard from, it counts again");
        assert!(m.lost(8), "a door that refuses is gone at once");
    }

    #[test]
    fn songs_go_only_to_a_device_of_the_same_source() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let remote = Remote::new(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None);
        let device = |id: &str, source: Option<&str>| Member { id: id.into(), name: id.into(), kind: DeviceKind::Phone, state: Some(DeviceState { source: source.map(Into::into), ..Default::default() }) };
        remote.inner.lock().rooms = vec![Room { room: "u".into(), members: vec![device("youtube", Some("fm.nori.youtube-music")), device("same", Some("subsonic")), device("older", None)] }];
        let add = || Op::Add { songs: vec![Song { id: "s".into(), ..Default::default() }], next: false };
        for (id, refused) in [("youtube", Some(Refusal::OtherSource)), ("same", None), ("older", None)] {
            remote.clone().command(1, id.into(), add());
            assert_eq!(remote.inner.lock().refused.get(id).copied(), refused, "{id}");
        }
        remote.pull("youtube".into());
        assert_eq!(remote.inner.lock().refused.get("youtube").copied(), Some(Refusal::OtherSource), "nor are its songs taken here");
        let theirs = Op::Add { songs: vec![Song { id: "s".into(), ..Default::default() }, Song { id: "y".into(), source: Some("yt".into()), ..Default::default() }], next: false };
        remote.clone().command(1, "same".into(), theirs);
        assert_eq!(remote.inner.lock().refused.get("same").copied(), Some(Refusal::OtherSource), "a song of the profile's other source");
    }

    #[test]
    fn local_files_go_to_no_other_device() {
        use crate::settings::ServerKind::{Local, Subsonic};
        for (here, there, refused) in [
            (Subsonic, "subsonic", None),
            (Subsonic, "fm.nori.youtube-music", Some(Refusal::OtherSource)),
            (Local, "local", Some(Refusal::DeviceFiles)),
            (Local, "subsonic", Some(Refusal::DeviceFiles)),
            (Subsonic, "local", Some(Refusal::DeviceFiles)),
        ] {
            assert_eq!(songs_refused(&here, there), refused, "{here:?} and {there}");
        }
    }

    /// A command a nearby device's door does not take goes through the relay instead of being lost;
    /// one the door takes goes once; a time exchange, which only measures the door, is not sent on.
    #[test]
    fn a_command_the_door_does_not_take_goes_through_the_relay() {
        use crate::transport::FailureKind;
        let (client, net) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let who = vec![("dev".to_string(), "me".to_string())];
        let command = |op: Op| Out::send(Link::Lan("http://phone.test".into()), Outgoing { to: Some("phone".into()), body: Some(Body::Command { id: 1, op: Box::new(op) }), ..Default::default() });
        let transfer = || command(Op::Transfer { to: "me".into(), listen_handoff: true });
        let sent = |net: &crate::client::tests::Fake| -> Vec<String> { net.sent.lock().drain(..).map(|e| e.url.split('?').next().unwrap_or_default().to_string()).collect() };

        net.answers.lock().extend([Err(FailureKind::Connect), Ok((200, crate::client::tests::OK.as_bytes().to_vec()))]);
        crate::transport::block_on(deliver(&client, &who, transfer()));
        assert_eq!(sent(&net), ["http://phone.test/rest/noriRemote.send", "http://test/rest/noriRemote.send"]);

        net.answers.lock().push_back(Ok((200, b"{}".to_vec())));
        crate::transport::block_on(deliver(&client, &who, transfer()));
        assert_eq!(sent(&net), ["http://phone.test/rest/noriRemote.send"]);

        net.answers.lock().push_back(Err(FailureKind::Connect));
        crate::transport::block_on(deliver(&client, &who, command(Op::Clock { t1: 1 })));
        assert_eq!(sent(&net), ["http://phone.test/rest/noriRemote.send"]);
    }

    #[test]
    fn a_lost_door_reply_does_not_skip_twice() {
        #[derive(Default)]
        struct Player(Mutex<Vec<Op>>);
        impl RemotePlayer for Player {
            fn apply(&self, op: Op) {
                self.0.lock().push(op);
            }
        }

        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let player = Arc::new(Player::default());
        let remote = Remote::new(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, player.clone(), Arc::new(Quiet), None);
        remote.obey(Via::Door, "phone".into(), 4, Op::Next, 1);
        remote.obey(Via::Door, "phone".into(), 5, Op::Pause, 2);
        remote.obey(Via::Relay, "phone".into(), 4, Op::Next, 3);
        remote.obey(Via::Relay, "other".into(), 4, Op::Next, 4);
        assert_eq!(*player.0.lock(), [Op::Next, Op::Pause, Op::Next]);
    }

    #[test]
    fn a_restarted_senders_ids_are_new() {
        let dir = nori_testdir::TempDir::new("remote-ids");
        let first_id = |used: u64| {
            let settings = crate::settings_store::Settings::new();
            settings.open(&dir.path().join("app.db").to_string_lossy()).unwrap();
            let core = crate::Core::new(String::new(), "t".into(), Arc::new(nori_queue::Session::new(settings))).unwrap();
            let client = Client::new(core, Arc::new(crate::client::tests::Fake::default()), Default::default());
            let remote = Remote::new(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None);
            let ids: Vec<u64> = (0..used).map(|_| remote.inner.lock().next_id()).collect();
            remote.clone().stop();
            ids[0]
        };
        let before = first_id(1_000);
        assert!(first_id(1) > before + 1_000);
    }

    /// This device picked again while the queue it asked for is on its way keeps waiting for that
    /// queue: asked once, it is still taken when it comes, also after the controls came back here. The
    /// request is held in flight: one that failed would end the wait.
    #[test]
    fn picking_here_again_keeps_the_queue_asked_for() {
        let (client, net) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        *net.held.lock() = true;
        let remote = Remote::new(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None);
        let playing = DeviceState { index: Some(0), playing: true, ..Default::default() };
        {
            let mut i = remote.inner.lock();
            let member = Member { id: "phone".into(), name: "phone".into(), kind: DeviceKind::Phone, state: Some(playing.clone()) };
            i.peers.push(Peer { library_marks: false, service: "phone".into(), bases: vec!["http://phone.test".into()], failed: 0, member, received: 0, since: None, poller: None, lost: false });
            let mut phone = Mirrored::new("phone".into(), 0);
            phone.shown = Some(playing);
            i.active.set_mirror(Some(phone));
        }
        let asked = || remote.inner.lock().active.taking().map(|t| (t.from.clone(), t.id));
        remote.clone().pick(None);
        let first = asked().expect("the phone's queue is asked for");
        remote.clone().pick(None);
        assert_eq!(asked(), Some(first.clone()), "picked again while it is awaited");
        remote.taken_late(first.1);
        assert!(remote.inner.lock().active.mirror().is_none(), "late: the controls are here");
        remote.clone().pick(None);
        assert_eq!(asked(), Some(first), "still awaited once the controls are here");
        remote.clone().pick(Some("phone".into()));
        assert_eq!(asked(), None, "another device picked: no longer asked for");
        net.release();
    }

    /// Stopping ends remote control at once, as a client switching profiles has it; what was queued
    /// still goes, and [`Remote::sent`] waits for it, as a client quitting has it.
    #[test]
    fn stop_returns_at_once_and_its_last_sends_go_after() {
        let (client, fake) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        *fake.held.lock() = true;
        let sim = Arc::new(nori_tasks::Native::simulated("remote-test", 0).unwrap());
        let remote = Remote::with_tasks(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, sim.clone());
        remote.out(Out::send(Link::Relay, Outgoing { room: Some("room".into()), to: None, body: None, state: None }));
        sim.settle();
        // The send is held until the test lets it go: a stop that waited for it would never return.
        let (stopped, returned) = std::sync::mpsc::channel();
        let stopping = remote.clone();
        std::thread::spawn(move || {
            stopping.stop();
            let _ = stopped.send(());
        });
        assert_eq!(returned.recv_timeout(nori_testdir::STUCK), Ok(()), "stop waited for a send to a slow server");
        let ended = || remote.sends.queue.lock().sender == Sending::Ended;
        assert!(!ended(), "the send is still under way");
        fake.release();
        remote.sent();
        assert!(ended(), "sent returned before the sender ended");
        assert_eq!(fake.sent.lock().len(), 1, "the send queued before stop went");
    }

    #[test]
    fn stop_returns_while_a_task_starts_another() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let sim = Arc::new(nori_tasks::Native::simulated("remote-test", 0).unwrap());
        let remote = Remote::with_tasks(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, sim.clone());
        let late = remote.clone();
        let (started, running) = std::sync::mpsc::channel();
        remote.spawn(async move {
            // Starts another task once stop is under way.
            loop {
                let timing = late.timing.notified();
                let _ = started.send(());
                if late.inner.lock().stopped {
                    break;
                }
                timing.await;
            }
            late.spawn(async {});
        });
        sim.settle();
        assert!(running.try_recv().is_ok(), "the task waits for stop");
        let (sent, stopped) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            remote.clone().stop();
            remote.sent();
            let _ = sent.send(*remote.running.count.lock());
        });
        assert_eq!(stopped.recv_timeout(nori_testdir::STUCK), Ok(0), "stop waited for a task waiting on it, or a task started after it");
    }

    #[test]
    fn published_state_uses_one_player_report() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        client.core.session.set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, None);
        let remote = Remote::new(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None);
        remote.inner.lock().playing = Playing { index: Some(0), volume: Some(0), ..Default::default() };
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let start = Arc::new(std::sync::Barrier::new(2));
        let reporter = {
            let (remote, done, start) = (remote.clone(), done.clone(), start.clone());
            std::thread::spawn(move || {
                start.wait();
                let mut index = 0;
                while !done.load(std::sync::atomic::Ordering::Acquire) {
                    index ^= 1;
                    remote.inner.lock().playing = Playing { index: Some(index), volume: Some(index as u8), ..Default::default() };
                }
            })
        };
        start.wait();
        let inconsistent = (0..50_000).find_map(|_| {
            remote.publish();
            let i = remote.inner.lock();
            let state = &i.published.as_ref().expect("published").0;
            (state.index != state.volume.map(u32::from)).then_some((state.index, state.volume, state.seq))
        });
        done.store(true, std::sync::atomic::Ordering::Release);
        reporter.join().unwrap();
        remote.stop();
        assert!(inconsistent.is_none(), "a published frame mixed player reports: {inconsistent:?}");
    }

    #[test]
    fn acknowledged_skip_waits_for_the_heard_song() {
        let entries = (0..3).map(|index| Entry { index, turn: index, duration: 300, ..Default::default() }).collect();
        let old = DeviceState { seq: 1, index: Some(0), len: 3, entries, ..Default::default() };
        for refused in [false, true] {
            let mut m = Mirrored::new("desk".into(), clock::now_us());
            m.heard(&old, 0, "me");
            m.foresee(1, &Op::Next, clock::now_us());
            assert_eq!(m.shown.as_ref().unwrap().index, Some(1));
            let accepted = DeviceState { seq: 2, obeyed: vec![Obeyed { from: "me".into(), id: 1 }], ..old.clone() };
            m.heard(&accepted, 1, "me");
            assert_eq!(m.shown.as_ref().unwrap().index, Some(1), "accepting the command keeps the next song");
            assert!(!m.forget(None, clock::now_us() + FORESEEN_US * 2), "an accepted skip waits for the player");
            assert_eq!(m.shown.as_ref().unwrap().index, Some(1));
            if refused {
                assert!(m.forget(Some(1), clock::now_us()));
            } else {
                m.heard(&DeviceState { seq: 3, index: Some(1), ..accepted }, 2, "me");
            }
            assert!(m.foreseen.is_empty(), "the heard song or a refusal settles the skip");
            assert_eq!(m.shown.as_ref().unwrap().index, Some(if refused { 0 } else { 1 }));
        }
        let mut unanswered = Mirrored::new("legacy".into(), clock::now_us());
        unanswered.heard(&old, 0, "me");
        unanswered.foresee(1, &Op::Next, clock::now_us());
        assert!(unanswered.forget(None, clock::now_us() + FORESEEN_US * 2));
        assert_eq!(unanswered.shown.as_ref().unwrap().index, Some(0), "an unanswered skip expires");
    }

    #[test]
    fn older_remote_state_cannot_undo_a_confirmed_command() {
        let old = DeviceState { seq: 2, playing: true, index: Some(0), len: 1, entries: vec![Entry { duration: 300, ..Default::default() }], ..Default::default() };
        let mut m = Mirrored::new("desk".into(), clock::now_us());
        m.heard(&old, 0, "me");
        m.foresee(1, &Op::Pause, clock::now_us());
        let paused = DeviceState { seq: 3, playing: false, obeyed: vec![Obeyed { from: "me".into(), id: 1 }], ..old.clone() };
        m.heard(&paused, 1, "me");
        assert!(m.foreseen.is_empty());
        assert!(!m.heard(&old, 2, "me"), "a delayed relay answer cannot replace the newer direct answer");
        assert!(!m.shown.as_ref().unwrap().playing);
    }

    #[test]
    fn the_last_confirmed_command_replaces_earlier_ones() {
        for ops in [vec![Op::Next, Op::Next], vec![Op::Pause, Op::Play]] {
            let entries = (0..3).map(|index| Entry { index, turn: index, duration: 300, ..Default::default() }).collect();
            let old = DeviceState { seq: 1, index: Some(0), len: 3, entries, playing: true, ..Default::default() };
            let mut m = Mirrored::new("desk".into(), clock::now_us());
            m.heard(&old, 0, "me");
            for (k, op) in ops.iter().enumerate() {
                m.foresee(k as u64 + 1, op, clock::now_us());
            }
            let expected = m.shown.clone().unwrap();
            let confirmed = DeviceState { seq: 2, obeyed: vec![Obeyed { from: "me".into(), id: 2 }], ..expected.clone() };
            m.heard(&confirmed, 1, "me");
            assert!(m.foreseen.is_empty());
            let shown = m.shown.as_ref().unwrap();
            assert_eq!((shown.index, shown.playing), (expected.index, expected.playing));
        }
    }

    #[test]
    fn a_handed_device_shows_what_it_was_handed_until_it_says_more() {
        let entry = |index: u32| Entry { index, turn: index, id: format!("s{index}"), duration: 300, ..Default::default() };
        let before = DeviceState { seq: 5, index: Some(0), len: 4, entries: (0..4).map(entry).collect(), ..Default::default() };
        let handed = DeviceState { seq: 9, index: Some(2), position_ms: 40_000, playing: true, ..before.clone() };
        let mut m = Mirrored { handed_at: Some((before.instance, before.seq)), ..Mirrored::new("desk".into(), clock::now_us()) };
        m.handed(1, Box::new(handed), clock::now_us());
        assert!(!m.heard(&before, 0, "me"), "its state from before the hand-off is old news");
        let shown = m.shown.as_ref().unwrap();
        assert_eq!((shown.index, shown.playing, shown.position_ms), (Some(2), true, 40_000));
        assert!(m.heard(&DeviceState { seq: 6, index: Some(2), position_ms: 40_100, playing: true, ..before }, 1, "me"));
        assert_eq!(m.shown.as_ref().unwrap().position_ms, 40_100);
    }

    #[test]
    fn restarted_remote_replaces_its_old_process() {
        let old = DeviceState { instance: Some(1), seq: 80, playing: true, len: 2, rev: 1, ..Default::default() };
        let mut m = Mirrored::new("desk".into(), clock::now_us());
        m.heard(&old, 0, "me");
        m.foresee(1, &Op::Pause, clock::now_us());
        let restarted = DeviceState { instance: Some(2), seq: 1, len: 2, rev: 1, playing: true, ..Default::default() };
        assert!(m.heard(&restarted, 1, "me"));
        assert!(m.foreseen.is_empty());
        assert!(m.shown.as_ref().unwrap().playing);
        assert!(!m.heard(&DeviceState { seq: 81, ..old }, 2, "me"));
        assert!(!m.heard(&DeviceState { seq: 90, ..Default::default() }, 3, "me"));
        assert_eq!(m.last().unwrap().instance, Some(2));
        let mut fresh = Mirrored::new("desk".into(), clock::now_us());
        fresh.heard(&restarted, 0, "me");
        assert!(!fresh.heard(&DeviceState { instance: Some(1), seq: 100, ..Default::default() }, 1, "me"));
    }

    #[test]
    fn only_time_moving_is_not_news() {
        let last = DeviceState { playing: true, position_ms: 10_000, rev: 2, at_us: Some(1_000_000), ..Default::default() };
        let later = |position_ms: i64| DeviceState { position_ms, at_us: Some(6_000_000), ..last.clone() };
        assert!(same_but_time(&last, &later(15_003)));
        assert!(!same_but_time(&last, &later(15_020)), "a place 20 ms off is said again");
        assert!(!same_but_time(&last, &later(40_000)), "a seek");
        assert!(!same_but_time(&last, &DeviceState { rev: 3, ..later(15_000) }), "the queue changed");
        assert!(!same_but_time(&last, &DeviceState { playing: false, ..later(15_000) }), "paused");
        // At another speed: the place runs on at it, and a new speed is news at once.
        let fast = DeviceState { rate: Some(1.25), ..last.clone() };
        assert!(same_but_time(&fast, &DeviceState { position_ms: 16_250, ..DeviceState { at_us: Some(6_000_000), ..fast.clone() } }));
        assert!(!same_but_time(&fast, &DeviceState { rate: Some(1.0), position_ms: 16_250, at_us: Some(6_000_000), ..fast.clone() }), "the speed changed");
    }

    #[test]
    fn a_mirrored_playhead_runs_on_from_when_it_was_heard_there() {
        let entries = vec![Entry { index: 0, duration: 300, ..Default::default() }];
        let st = DeviceState { seq: 4, playing: true, position_ms: 10_000, index: Some(0), len: 1, entries, at_us: Some(50_000_000), ..Default::default() };
        let mut m = Mirrored::new("desk".into(), clock::now_us());
        let view = |m: &Mirrored| m.view("Desk".into(), DeviceKind::Desktop, None).unwrap();
        // Its clock not known yet: as of when the state arrived.
        assert!(m.heard(&st, 2_000_000, "me"));
        assert_eq!((view(&m).position_ms, view(&m).at_us), (10_000, 2_000_000));
        // The same state read again (every poll answer carries it) does not start the clock again.
        assert!(!m.heard(&st, 3_000_000, "me"));
        assert_eq!(view(&m).at_us, 2_000_000);
        // Its clock 49.2 s ahead of this one's: heard there at 0.8 s here, though it arrived at 2 s.
        m.clock.add(clock::Exchange { t1: 1_000_000, t2: 50_201_000, t3: 50_201_500, t4: 1_002_500 });
        let v = view(&m);
        assert_eq!(v.at_us, 800_000);
        assert_eq!(v.position_at(1_800_000), 11_000);
        assert_eq!(v.position_at(400_000_000), 300_000, "held at the song's end");
        // Playing at 1.25 times: a second there is a second and a quarter of the song.
        assert!(m.heard(&DeviceState { seq: 5, rate: Some(1.25), ..st.clone() }, 3_500_000, "me"));
        assert_eq!(view(&m).position_at(1_800_000), 11_250);
        let stalled = DeviceState { seq: 6, buffering: true, ..st.clone() };
        assert!(m.heard(&stalled, 4_000_000, "me"));
        assert_eq!(view(&m).position_at(9_000_000), 10_000, "waiting for audio holds the playhead");
        assert_eq!(view(&m).rate, 0.0, "client clocks hold while buffering");
        assert!(m.heard(&DeviceState { seq: 7, position_ms: 12_000, at_us: Some(55_000_000), ..st }, 6_000_000, "me"));
        assert_eq!(view(&m).position_at(6_800_000), 13_000, "the playhead resumes from the next heard position");
        // A command foreseen here runs on from when it was sent.
        m.foresee(1, &Op::Pause, clock::now_us());
        assert!(!view(&m).playing && view(&m).position_at(900_000_000) == view(&m).position_ms);
    }

    #[test]
    fn devices_of_one_name_are_told_apart() {
        use DeviceKind::*;
        let words = KindWords { phone: "phone".into(), desktop: "computer".into(), terminal: "terminal".into() };
        let me = RemoteMe { name: "Mac".into(), kind: Desktop };
        /// (name, kind, id) of each device.
        type Listed = &'static [(&'static str, DeviceKind, &'static str)];
        let cases: &[(Listed, &[&str])] = &[
            (&[("Pixel", Phone, "aa11")], &["Pixel"]),
            (&[("Mac", Terminal, "bb22")], &["Mac (terminal)"]),
            (&[("Mac", Desktop, "3fa29c01")], &["Mac (3fa2)"]),
            (&[("Pixel", Phone, "aa11"), ("Pixel", Terminal, "bb22"), ("Desk", Desktop, "cc33")], &["Pixel (phone)", "Pixel (terminal)", "Desk"]),
            (&[("Mac", Terminal, "1111ab"), ("Mac", Terminal, "2222cd")], &["Mac (1111)", "Mac (2222)"]),
        ];
        for (devices, want) in cases {
            let devices = devices.iter().map(|&(name, kind, id)| RemoteDevice { id: id.into(), name: name.into(), kind, state: None, now: None, age_ms: 0, nearby: false, refused: None }).collect();
            assert_eq!(device_names(devices, me.clone(), words.clone()), *want);
        }
    }

    #[test]
    fn a_mix_ending_or_a_pause_is_published() {
        let last = DeviceState { index: Some(1), len: 2, playing: true, mixing: true, position_ms: 2_000, rate: Some(1.04), at_us: Some(1_000_000), ..Default::default() };
        let now = DeviceState { position_ms: 3_040, at_us: Some(2_000_000), ..last.clone() };
        assert!(same_but_time(&last, &now), "the playhead moving on is not news");
        assert!(!same_but_time(&now, &DeviceState { mixing: false, ..now.clone() }), "the mix ending must be published");
        assert!(!same_but_time(&now, &DeviceState { playing: false, ..now.clone() }), "a pause must be published");
    }

    #[test]
    fn a_server_without_a_relay_answers_with_an_error() {
        assert!(answer(br#"{"subsonic-response":{"status":"failed","error":{"code":0}}}"#).is_none());
        assert_eq!(answer(br#"{"seq":3,"you":"a"}"#).map(|a| a.seq), Some(3));
    }
}
