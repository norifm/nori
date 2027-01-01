//! Remote control and jams over a client (nori-remote has the protocol). A [`Remote`] exists only while
//! remote control or jams are switched on, or the profile is a jam guest's.
//!
//! "My devices" are the devices paired into this one's group (nori-sync) that have the same synced
//! profile open. They meet in the group's room on the sync server, which carries what they say sealed
//! ([`GroupSaid`]), or directly on one network through each other's LAN door. Nothing goes on a timer: a
//! device says its state when it changes, and a watching device runs the playhead on by the sync
//! server's clock, which both know. A jam meets in a room of its own on the sync server (room.rs), its
//! host the authority over it, or on the host's LAN door for a profile without a server, whose guests
//! poll it, holding each poll up to [`HOLD_MS`].
//!
//! One of my devices plays at a time: the active one. This one is it until a transfer moves the
//! playback elsewhere ([`Remote::pick`], or another device's transfer); it then mirrors that device
//! ([`Remote::active`]) until playback comes back, a transfer moves it on, or the device goes.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use futures_util::future::{select, Either};
use nori_tasks::{Notify, Tasks};
use nori_time::Duration;

use nori_remote::clock::{self, ClockSync};
use nori_remote::device::{admit, is_jam, Sender};
pub use nori_remote::device::{Controls, Reach};
use nori_remote::jam::{By, Jam};
use nori_remote::lan;
#[cfg(not(target_arch = "wasm32"))]
use nori_remote::lan::Door;
use nori_player::engine::Plan;
use nori_player::transitions::engine_plan;
use nori_player::types::TransitionPlan;
use crate::library::MarkOrigin;
use crate::race::LyricsPick;
use nori_remote::wire::{Along, Answer, Apart, Body, CastOutput, DeviceKind, DeviceState, Edited, Entry, GroupSaid, JamChange, JamLyrics, JamMember, JamState, Member, Mix, Obeyed, Op, Outgoing, Pending, Refusal, Role, Room, SongLyrics, HOLD_MS};
use nori_sync::{InRoom, LanTargets, RemoteRoom, Syncing};

mod apart;
mod files;
mod jam_note;
mod kept_jam;
mod providers;
mod room;
mod shelves;
pub use jam_note::{jam_admits, jam_call, jam_lists_people, jam_note, JamCall, JamNote};
use room::RoomJam;
pub use room::JamGuests;
pub use room::peer::{PeerFailure, PeerSong};
use parking_lot::Mutex;

use crate::client::Client;
use crate::transport::{self, Exchange, NetError, Transport};
use crate::{db, Param, Song};
use nori_model::QueueModes;
use nori_remote::edits;
use nori_settings::settings_store::Settings;


/// The frames, for clients that speak them (the terminal and desktop host).
pub use nori_remote::wire;
/// The invite's QR code, for clients that draw it themselves.
pub use nori_remote::{is_guest_key, is_home_only, is_invite, is_passing_key, is_visitor_key, parse_invite, position_now, qr_code, Invite, QrCode};
/// Android's pairing scanner reads camera frames with it; a browser has no scanner.
#[cfg(not(target_arch = "wasm32"))]
pub use nori_remote::qr_read;

/// Songs before and after the current one a published state lists.
const ENTRIES_BEFORE: usize = 10;
const ENTRIES_AFTER: usize = 40;

/// Songs a controller asks for at a time beyond that window, and the most a device answers with.
const PAGE: u32 = 200;
const PAGE_MAX: u32 = 200;

/// Back this far into a song, a controller's previous restarts it rather than going to the song before
/// (as the player's own rule does, before the device's next state says what it did).
const PREVIOUS_RESTARTS_MS: i64 = 3_000;

/// After a failed poll, a LAN jam's host is asked again this much later, twice as late after each further
/// failure up to [`RETRY_MAX_MS`] (or at once when the network is back).
const RETRY_MS: u64 = 30_000;
const RETRY_MAX_MS: u64 = 300_000;

/// The longest [`Remote::sent`] waits for the sends queued before stopping (leaving a jam among them).
#[cfg(not(target_arch = "wasm32"))]
const SENT_WAIT_MS: u64 = 3_000;

/// How long a send waits for its answer.
const SEND_TIMEOUT_MS: u32 = 15_000;
/// How long a send to a nearby device's door waits: one on this network answers at once, and what it
/// does not take goes through the group's room next.
const DOOR_TIMEOUT_MS: u32 = 3_000;
/// A held LAN poll can outlive a change of network. Leave time for the same command to
/// reach a paired device through the group before a handoff expires.
const PAIRED_DOOR_TIMEOUT_MS: u32 = 150;
/// Commands remembered as taken ([`Inner::taken`]).
const TAKEN_KEPT: usize = 64;
/// Exchanges a profile sync through a door makes at most: who it is and the answer, what each holds
/// newer than the other, and the pictures, a few in each.
const SYNC_ROUNDS: usize = 12;

/// A held poll's own timeout: the hold plus the way there and back.
const POLL_TIMEOUT_MS: u32 = HOLD_MS + 15_000;

/// A published position this close to where the last one runs on to is not sent again.
const POSITION_SLACK_MS: i64 = 5;

/// The sync server's clock learned this close to as last published is not sent again, µs.
const SERVER_SLACK_US: i64 = 1_000;

/// Time exchanges of a burst go out this far apart: a guest starts once they are answered, and answers
/// that take longer than this do not wait for each other.
const BURST_GAP_MS: u64 = 90;

/// How long a device asked to open this profile has to say it is here before the pick waiting for it is
/// let go, µs.
const SWITCH_WAIT_US: i64 = 20_000_000;

/// How long who or what is asked about over the screen takes no answer after coming up, µs: longer than a
/// second tap on the one before, shorter than reading a name takes.
const CALL_NEW_US: i64 = 400_000;

/// How long a command sent to the mirrored device shows as foreseen while the device does not say it
/// carried it out: an older device never says, and one that could not hear it falls back to its state.
const FORESEEN_US: i64 = 3_000_000;
/// Pages of a mirrored queue asked for in vain before no more are, until the queue changes.
const PAGES_LOST: u8 = 3;
/// How long pages rest once the device sending them has used up the relay's allowance.
const PAGES_REST_US: i64 = 5_000_000;

/// How long a device whose connection to the group's room ended, or every device when this one's did,
/// stays listed as last heard, µs. A reconnect takes from under a second to a few (crates/sync's link
/// tries once quickly, then waits 1 to 5 s): through it the device controlled stays the one controlled.
const AWAY_US: i64 = 10_000_000;
/// The orders of this device's queue kept of those last read by a device mirroring it, to tell it what changed.
const ORDERS_KEPT: usize = 3;
/// The most songs that come and that go in an edit told so: past them the pages cost less.
const EDIT_COMES: usize = 100;
const EDIT_GOES: usize = 1_000;
/// The least a device has to say it is here once this one is back in the room, µs.
const BACK_US: i64 = 3_000_000;
/// A command this old is not carried out by a device that slept when it came: whoever pressed saw
/// nothing happen and gave up on it. Heard after a silence this long, commands are looked at for
/// [`WOKEN_MS`].
const OUTLIVED_MS: i64 = 30_000;
const WOKEN_MS: i64 = 5_000;
/// Commands kept to say again ([`Inner::unanswered`]).
const UNANSWERED_KEPT: usize = 32;

/// What the platform's player does for the remote control.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait RemotePlayer: Send + Sync {
    /// Carries out an op the core admitted: never a jam op or a transfer.
    fn apply(&self, op: Op);
    /// Another device took the playback. End any plugin cast still running here.
    fn stop_cast(&self);
}

/// Told whenever the devices, their states, the jam or a refusal changed; the platform reads them again.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait RemoteShown: Send + Sync {
    fn changed(&self);
    /// The account's library favorites changed on another device.
    fn marks_changed(&self);
    /// The jam this guest was in ended (its host ended it or sent it out, or was gone too long), once:
    /// the platform leaves it as after [`Remote::jam_leave`]. `host`: its host's name, if seen.
    fn jam_ended(&self, host: Option<String>);
    /// Someone new waits for this device to decide in a jam, told once, after [`RemoteShown::changed`]:
    /// the platform says so wherever the app is. [`JamView::call`] is who still waits.
    fn jam_called(&self, call: JamCall);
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
    /// Audible time left at the instant of a paused reading, in microseconds.
    pub fade_us: u32,
    /// Waiting for the song's bytes while it should play.
    pub buffering: bool,
    /// Listening along with a jam, paused on this device alone.
    pub held: bool,
    /// The network would not bring the song: held and tried again.
    pub waiting: bool,
    pub mixing: bool,
    pub mix_in_ms: Option<i64>,
    pub mix_out: Option<wire::MixRange>,
    /// The queue entry mixed out of, even after the incoming song becomes current.
    pub mix_from: Option<u32>,
    pub mix_position_ms: i64,
    pub mix_rate: f32,
    pub position_ms: i64,
    /// Song ms per real ms: the speed times a mix's tempo (the engine's `Status::pace`).
    pub rate: f32,
    /// The list index heard: the queue's own current song moves only once the player says it arrived.
    pub index: Option<u32>,
    /// The entry at `index`, where the player says it: an edit can move it before the player takes the new queue.
    pub seq: Option<u64>,
    /// The media volume, 0 to 100, when it can be set.
    pub volume: Option<u8>,
}

impl Default for Playing {
    fn default() -> Self {
        Playing { playing: false, fade_us: 0, buffering: false, held: false, waiting: false,
            mixing: false,
            mix_in_ms: None,
            mix_out: None,
            mix_from: None,
            mix_position_ms: 0,
            mix_rate: 1.0, position_ms: 0, rate: 1.0, index: None, seq: None, volume: None }
    }
}

impl Playing {
    /// Where the entry heard is in `p` now.
    pub(crate) fn heard_in(&self, p: &nori_player::playlist::Playlist) -> Option<usize> {
        let index = self.index.map(|i| i as usize);
        self.seq.and_then(|seq| index.filter(|&i| p.seqs().get(i) == Some(&seq)).or_else(|| p.index_of(seq))).or(index).filter(|&i| i < p.len())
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
    /// How long ago the player heard `state` (for `nori_remote::position_now`).
    pub age_ms: i64,
    /// Reached on this network, at its door.
    pub nearby: bool,
    /// Its answer to the last command sent to it, when it refused.
    pub refused: Option<Refusal>,
    /// Another profile is open there: picking it, or handing it the music, opens this one there first.
    pub elsewhere: bool,
    /// What its page in a picker offers; None: it has no page.
    pub page: Option<DevicePage>,
}

/// What another device's page in a picker does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum DevicePage {
    /// This device controls it, and can leave it playing ([`Remote::disconnect`]).
    Disconnect,
    /// It plays on its own, and can be controlled from here ([`Remote::connect`]).
    Connect,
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

/// A mirrored queue's rows, shared by everything that reads them.
#[derive(Debug, Clone)]
pub struct MirrorRows(Arc<[MirrorRow]>);

impl std::ops::Deref for MirrorRows {
    type Target = [MirrorRow];

    fn deref(&self) -> &[MirrorRow] {
        &self.0
    }
}

impl PartialEq for MirrorRows {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl From<Vec<MirrorRow>> for MirrorRows {
    fn from(rows: Vec<MirrorRow>) -> Self {
        MirrorRows(rows.into())
    }
}

impl Remote {
    /// Keep a native output command ordered with acceptance of an incoming queue. The callback
    /// runs under the remote lock and may only enqueue a command, never call back into the remote.
    pub fn with_output_elsewhere<T>(&self, act: impl FnOnce(bool) -> T) -> T {
        let i = self.inner.lock();
        act(i.handed_at_rev.is_none() && i.mirroring())
    }

    /// [`Remote::active`] with the queue's rows apart, shared by every reader rather than copied.
    pub fn mirrored(&self) -> Option<(Mirror, MirrorRows)> {
        let mut i = self.inner.lock();
        let id = i.active.mirror()?.id.clone();
        let (own, kind) = i.who(&id)?;
        let name = self.listed_name(&i, &id, own);
        let refused = i.refused.get(&id).copied();
        i.active.mirror_mut()?.view(name, kind, refused)
    }
}

impl MirrorRows {
    /// Rows built just now, with their number for [`Mirror::rows_rev`].
    fn made<'a>(entries: impl Iterator<Item = &'a Entry>) -> (MirrorRows, u64) {
        static MADE: AtomicU64 = AtomicU64::new(1);
        let rows: Vec<MirrorRow> = entries.map(|e| MirrorRow { index: e.index, sequence: e.sequence, song: e.song() }).collect();
        (rows.into(), MADE.fetch_add(1, Ordering::Relaxed))
    }
}

/// The account's active device while it is another one: what this device mirrors in its own player.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Mirror {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    /// The queue in play order, as far as it is known here: the whole of it once its pages are in, and
    /// until then the whole it had before an edit. Empty from [`Remote::mirrored`], which shares them.
    pub rows: Vec<MirrorRow>,
    /// Another number whenever the rows are others ([`Remote::active_since`]).
    pub rows_rev: u64,
    /// The page its queue was started from; None if unknown.
    pub page: Option<nori_model::PageOrigin>,
    /// The row playing.
    pub at: Option<u32>,
    /// Songs in the device's queue.
    pub len: u32,
    /// The queue's revision, for [`Op::Jump`], [`Op::Remove`] and [`Op::Move`].
    pub rev: u64,
    pub playing: bool,
    pub buffering: bool,
    pub mixing: bool,
    pub mix_in_ms: Option<i64>,
    pub mix_out: Option<wire::MixRange>,
    /// During a pause the output can keep moving for this long from `at_us`.
    pub fade_us: u32,
    /// Where the song was at `at_us`; it runs on at `rate` while playing or fading.
    pub position_ms: i64,
    /// How long the song playing is, s (0 unknown).
    pub duration: u32,
    /// Song ms per real ms there, zero once paused or while waiting for audio.
    pub rate: f64,
    /// When the device's listener heard `position_ms`, on this device's clock (`nori_remote::clock::now_us`,
    /// Android's `SystemClock.elapsedRealtimeNanos` / 1000).
    pub at_us: i64,
    pub shuffle: bool,
    pub repeat: u8,
    /// How its queue plays on, which [`Op::QueueMode`] changes; None when it doesn't say, and in a jam.
    pub modes: Option<QueueModes>,
    /// The queue it played before this one, which [`Op::RestoreQueue`] takes back; None when it has none,
    /// and in a jam.
    pub previous_queue: Option<nori_model::PreviousQueue>,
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
    /// This with its queue's rows.
    fn with(self, rows: &[MirrorRow]) -> Mirror {
        Mirror { rows: rows.to_vec(), ..self }
    }

    /// Where the song is at `now_us` on this device's clock, within the song.
    pub fn position_at(&self, now_us: i64) -> i64 {
        let elapsed = now_us.saturating_sub(self.at_us);
        let ran = if self.playing { elapsed } else { elapsed.min(i64::from(self.fade_us)) };
        nori_remote::run_on(self.position_ms, ran as f64 / 1000.0, self.rate, self.duration)
    }

    /// Whether a visible playhead still needs redraws.
    pub fn runs_now(&self) -> bool {
        !self.buffering && self.rate > 0.0 && (self.playing || self.fading_us(clock::now_us()) > 0)
    }

    /// The remaining audible tail of a pause on this clock.
    pub fn fading_us(&self, now_us: i64) -> u64 {
        if self.playing || self.fade_us == 0 { return 0; }
        i64::from(self.fade_us).saturating_sub(now_us.saturating_sub(self.at_us).max(0)).max(0) as u64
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
    pub sequence: Option<u64>,
    pub song: Song,
}

/// A jam this device hosts or is a guest in.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct JamView {
    /// A listener needs a fallback. Only a local user action can authorize this device.
    pub peer_prompt: bool,
    pub hosting: bool,
    /// The host can offer guests external songs from this profile.
    pub remote_songs_offered: bool,
    pub remote_songs: bool,
    /// Whether this device automatically accepts new requests while hosting.
    pub auto_accept: bool,
    /// The invite link (and QR code) while hosting.
    pub link: Option<String>,
    /// This device's member id.
    pub you: String,
    pub members: Vec<JamMember>,
    pub pending: Vec<Pending>,
    /// The host's playback and queue.
    pub queue: Option<DeviceState>,
    pub age_ms: i64,
    /// The host's answer to this guest's last request, when it refused.
    pub refused: Option<Refusal>,
    /// The host lets its guests listen along.
    pub along: bool,
    /// This guest's listening along.
    pub listening: Listening,
    /// Who joins waits until the host or an admin lets them in.
    pub ask_first: bool,
    /// The host shows the jam to people nearby: Join a Jam lists it on the host's network.
    pub nearby: bool,
    /// Who waits to be let in: the host and its admins decide.
    pub knocking: Vec<JamMember>,
    /// Where guests stand with the host's music: told the host by the first guest that could not get it.
    pub guests: JamGuests,
    /// This guest waits for the host or an admin to let it in.
    pub waiting: bool,
    /// The host is gone (closed, offline, paused too long): the jam ends for everyone once it has been
    /// gone for 5 minutes.
    pub host_gone: bool,
    /// The songs of the host's queue this guest could not get, by id: they are skipped here.
    pub unplayable: Vec<String>,
    /// The name of the plugin the host plays from, which this guest's device would need to listen
    /// along away from the host's network and doesn't run: installed from the default repository or one
    /// the guest added, it stays installed after the jam.
    pub needs_plugin: Option<String>,
    /// The name of my other device that hosts the jam (`hosting`): it is shown here, and this one acts as
    /// the host through it. None for a jam hosted here, and a guest's.
    pub device: Option<String>,
    /// Who and what waits for this device to decide ([`JamView::calls`]) that was not listed on its screen yet
    /// ([`Remote::jam_seen`]): asked about over whatever it shows, the first of them first.
    pub asked: Vec<JamCall>,
}

impl JamView {
    /// The jam's host's name.
    pub fn host(&self) -> &str {
        self.members.iter().find(|m| m.role == Role::Host).map_or("", |m| m.name.as_str())
    }

    /// Everyone who joined, including guests who are only watching. The host is listed separately.
    pub fn listeners(&self) -> impl Iterator<Item = &JamMember> {
        self.members.iter().filter(|m| m.role != Role::Host)
    }

    /// The requests this device shows: every one waiting while hosting; a guest's own, which wait for the
    /// host.
    pub fn asks(&self) -> impl Iterator<Item = &Pending> {
        self.pending.iter().filter(|p| self.hosting || p.from == self.you)
    }
}

/// Whether a jam guest plays the host's music along with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Listening {
    /// Only the jam is shown here.
    Watching,
    /// This device plays what the host plays, in step.
    Playing,
    /// Asked for, but the host does not let its guests now.
    HostOff,
    /// Asked for, but the host's songs don't open on this device (it reaches their source from another
    /// network address than the host): only the jam is shown. Asking again tries again.
    Refused,
}

/// How guests can usually get music before trying a peer connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum JamRoute { Playlist, Track, Account, Dedicated, Device, Plugin, Unknown }

/// Where starting a jam on this device stands ([`Remote::jam_start`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum JamStart {
    /// It can be started.
    Offered,
    /// This device hosts one, or my device shown here does ([`JamView::device`]).
    Hosting,
    /// No guest could get anything from this profile's music: requests only ([`JamGuests`] says why).
    Unsupported,
    /// Jams are off, or this is a guest's profile.
    Unavailable,
}

/// The local audio button. Regular guests use the transport slot. Admins keep
/// the Jam transport and get a separate speaker (Muted or Listening).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum JamAudio {
    Muted,
    Listening,
    Paused,
    HostPaused,
}

/// A jam guest's player controls: what each reaches by its role, and what its play button shows.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct JamControls {
    pub controls: Controls,
    /// None when the host does not offer listening.
    pub audio: Option<JamAudio>,

    /// Song actions request approval from the host.
    pub asks: bool,
    /// The play button shows playing: the jam's playback where play and pause reach the jam, else this
    /// device's.
    pub playing: bool,
    /// This guest paused its own listening while the jam plays on; play joins it again where it is.
    pub paused_here: bool,
    /// Listening along, the network does not bring the jam's song here: tried again until it does.
    pub waiting: bool,
}

/// The host's playback as a guest listening along plays it: the host's queue around its song, the place
/// heard there (`ms` at `at_us`, this device's clock) moving at `rate`, its speed and pitch, and the
/// transition out of the song playing as the host planned it.
#[derive(Debug, Clone, PartialEq)]
pub struct Lead {
    pub songs: Vec<Song>,
    pub index: usize,
    pub ms: f64,
    pub at_us: i64,
    /// The same moment on the host's own clock: it moves only with the host's words, not as its clock
    /// is learned here, so a jump there is told apart from a better reading of its clock.
    pub there_us: i64,
    /// Host clock microseconds per local microsecond. Separate from song speed.
    pub clock_rate: f64,
    pub rate: f64,
    pub playing: bool,
    /// An explicit target the host is loading, before its clock starts.
    pub preparing: bool,
    pub fade_us: u32,
    pub speed: f32,
    pub pitch: f32,
    /// (outgoing song, its plan).
    pub mix: Option<(crate::ItemKey, Plan)>,
    pub mix_place: Option<(usize, f64, f64)>,
}

impl Lead {
    /// How long before now (this device's clock) `ms` was heard there.
    pub fn ago_us(&self) -> i64 {
        clock::now_us() - self.at_us
    }
}

/// What plays along with a jam's host on this device (the platform's player).
pub trait Follower: Send + Sync {
    /// The host's playback changed, or there is none to follow any more.
    fn lead(&self, lead: Option<Lead>);
}

/// What a guest's profile signs in with.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct JamPass {
    pub url: String,
    pub api_key: String,
    /// What the host plays from: a LAN jam's guest plays the same provider's songs, through the host.
    pub kind: crate::settings::ServerKind,
}

/// The temporary guest profile: a scoped room credential, over the connections of `joining`, the profile
/// the jam was joined from, as the join was: its proxy, and its server's headers and TLS exceptions when
/// the jam is on that server.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn jam_profile(pass: JamPass, joining: Option<crate::settings::SavedServer>, id: String, name: String) -> crate::settings::SavedServer {
    let mut guest = crate::settings::SavedServer { id, name, kind: pass.kind, url: pass.url, api_key: pass.api_key, ..Default::default() };
    let Some(joining) = joining else { return guest };
    if crate::transport::ServerHosts::new(Some(joining.url), Some(joining.alt_url), false).policy(&guest.url).server {
        (guest.headers, guest.allow_self_signed) = (joining.headers, joining.allow_self_signed);
        (guest.client_cert, guest.client_cert_password) = (joining.client_cert, joining.client_cert_password);
    }
    guest.proxy = joining.proxy;
    guest
}

/// The profile open before a jam was joined, opened again on leaving it (an app value).
const BEFORE_JAM: &str = "host.beforeJam";

/// A jam is being joined: the profile in use, an account's (not a jam's guest profile), is the one leaving
/// the jam returns to ([`jam_return`]).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn jam_joining(settings: &crate::settings_store::Settings) {
    let Some(prefs) = settings.current() else { return };
    if prefs.active_server().is_some_and(|s| !nori_remote::is_passing_key(&s.api_key)) {
        settings.keep_app_value(BEFORE_JAM, prefs.active_server_id.clone());
    }
}

/// `list` once the jam is left: its guest profiles gone, and the profile open before the jam active again,
/// else the first one saved, else none (the login).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn jam_return(settings: &crate::settings_store::Settings, list: crate::settings::ServerList) -> crate::settings::ServerList {
    after_jam(list.servers, settings.app_value(BEFORE_JAM))
}

/// Drop the guest, or the visitor, and switch back in one edit. Read the stored ID first so the
/// database lookup never holds the settings write lock.
pub fn leave_guest_profile(settings: &crate::settings_store::Settings) -> Option<crate::settings::SavedServer> {
    let before = settings.app_value(BEFORE_JAM);
    settings.update(|prefs| {
        let back = after_jam(std::mem::take(&mut prefs.servers), before);
        (prefs.servers, prefs.active_server_id) = (back.servers, back.active_server_id);
        prefs.active_server().cloned()
    }).flatten()
}

fn after_jam(servers: Vec<crate::settings::SavedServer>, before: Option<String>) -> crate::settings::ServerList {
    let servers: Vec<_> = servers.into_iter().filter(|s| !nori_remote::is_passing_key(&s.api_key)).collect();
    let before = before.filter(|id| servers.iter().any(|s| &s.id == id));
    let active_server_id = before.or_else(|| servers.first().map(|s| s.id.clone())).unwrap_or_default();
    crate::settings::ServerList { servers, active_server_id }
}

/// Where a command came from, and so how to answer it.
#[derive(Debug, Clone)]
enum Via {
    /// The group's room on the sync server, or this device itself.
    Group,
    /// The jam's room on the sync server, from the member the server numbered so.
    Jam(u32),
    /// This device's door.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "a browser opens no door"))]
    Door,
    /// A member authenticated with this door’s scoped jam credential.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "a browser opens no door"))]
    LanJam,
    /// The door of a nearby device this one watches.
    Peer(String),
}

/// What a device asking for a hand-over ([`Op::Transfer`]) says of itself.
#[derive(Default)]
struct Asks<'a> {
    listen_handoff: bool,
    sources: &'a [String],
    takes_jam: bool,
}

/// Whose clock the time keeper learns.
#[derive(Debug, Clone, PartialEq)]
enum Timed {
    /// A LAN jam's host's, reached through its door.
    Device { id: String },
    /// The sync server's, in the jam's room.
    Server,
}

/// Which of my devices a state goes to through the sync server.
enum Far {
    /// All of them: one message reaches every device in the room.
    All,
    /// These, each with a message of its own; none when every one is reached on the network.
    Some(Vec<String>),
}

/// Where a send goes: a LAN jam's host (its door), the group's room to a device (its group id), or a
/// nearby door's address, with the group device to try when the door does not take it.
#[derive(Debug, Clone)]
enum Link {
    Host,
    Group(String),
    Lan { base: String, then: Option<String> },
}

enum Out {
    Send(Link, Box<Outgoing>),
    /// Who this device is, to one device in the group's room (its group id), or every one with this
    /// profile open.
    Group { to: Option<String>, said: Box<GroupSaid> },
    /// A selected read may span several of the relay's one-minute windows.
    #[cfg(not(target_arch = "wasm32"))]
    Catalog { profile: Option<String>, to: String, id: u64, page: Box<wire::HostPage> },
    /// Said to device `to` as one of profile `profile`, which is not the one open here: of its library.
    Beside { profile: String, to: String, said: Box<GroupSaid> },
    /// A GET to a LAN jam's host (leaving it).
    Get(String),
    /// Said (sealed) in the jam's room, to the member the server numbered so or everyone.
    Jam { to: Option<u32>, payload: Vec<u8> },
    /// Leaves the jam's room, after what was said there before.
    JamLeave(Arc<dyn nori_sync::JamRoom>),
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

struct Peer {
    /// Group identity from the LAN greeting, independent of the route through the server.
    device: Option<String>,
    /// The profile's LAN tag when this door was discovered.
    tag: String,
    library_marks: bool,
    service: String,
    /// Where its door was seen (mDNS tells each of the device's addresses), the one answering first.
    bases: Vec<String>,
    /// Polls failed in a row, each at the next address.
    failed: usize,
    member: Member,
    /// When its state last changed, on this device's clock.
    received: i64,
    /// The door's clock from the polls themselves, also when the sync server is down.
    clock: ClockSync,
    since: Option<u64>,
    /// Its poller, by id: each runs while it is the one.
    poller: Option<u64>,
    /// mDNS said its door went, as it also says of a device still there: it stays while followed, and
    /// goes when its poller hears nothing.
    lost: bool,
}

fn credits_of<'a>(rows: impl Iterator<Item = &'a Entry>) -> HashMap<u32, String> {
    rows.enumerate().filter_map(|(i, e)| Some((i as u32, e.by.clone()?))).collect()
}

struct Hosted {
    jam: Jam,
    credits: Credits,
    link: String,
    /// Guests may listen along.
    along: bool,
    /// This host can offer WebRTC after both sides consent.
    peer: bool,
    /// Announced to people nearby while it runs.
    nearby: bool,
    /// The jam's Navidrome share, the queue entries (by the playlist's seq) it was asked to hold, and
    /// where each stands, while the profile shares; how guests fetch from it.
    share_request: Option<u64>,
    share: Option<Arc<crate::jam_share::JamShare>>,
    sharing: std::collections::HashSet<u64>,
    /// Those of `sharing` that are over, the last over last.
    behind: VecDeque<u64>,
    shared: HashMap<u64, crate::jam_share::SharedSong>,
    whole_from_start: bool,
    /// Why the share could not be made, for [`JamGuests`].
    unshared: Option<wire::Unreachable>,
    /// A sync-server jam's door on this device's network, where guests there stream through it.
    door: Option<wire::JamDoor>,
    /// The plugin the profile plays from, and how guests get its songs.
    plugin: Option<wire::JamPlugin>,
    /// The addresses this device resolved for guests of the songs in `sharing`, by the playlist's seq
    /// (a plugin's that declares [`wire::GuestStreams::HostAddress`]).
    addressed: HashMap<u64, wire::Shared>,
    /// The guests that joined `door`, by id: they listen through this device.
    at_door: HashSet<String>,
    /// As last kept for this device's app starting again.
    written: kept_jam::Written,
    /// Who waits for the host to decide, as last told.
    heard: jam_note::Heard,
    /// The jam goes to another of my devices, which has not taken it yet: this one hosts it, paused.
    offered: Option<Offer>,
    /// The highest generation it was offered as ([`kept_jam`]).
    offered_as: u64,
    /// The offer lapsed: the jam is kept as taken back, and is once that is written.
    withdrawing: bool,
    /// What shows the device that handed it to this one that it was taken ([`wire::JamDesk::taken`]).
    taken: Option<String>,
    /// Where `addressed` is resolved, once one is.
    #[cfg(not(target_arch = "wasm32"))]
    resolving: Option<Arc<nori_tasks::Native>>,
}

/// The hosted jam on its way to device `to`, with the queue, by command `command`.
struct Offer {
    /// Host actions made after the snapshot travel to whichever device keeps the jam.
    actions: Vec<Op>,
    to: String,
    command: u64,
    /// How long `to` has to take it, on this device's clock.
    until: i64,
    /// `to` is mirrored here: shown so until it is clear where the jam is.
    followed: bool,
    refused: bool,
    /// The handoff paused a playing queue. A subsequent Pause cancels its return.
    resume: bool,
    /// What `to` shows once it took it ([`wire::JamDesk::taken`]).
    receipt: String,
}

/// The player may enqueue a request asynchronously. Match only newly added entries, in
/// insertion order, then follow their sequence numbers across moves and removals.
#[derive(Default)]
struct Credits {
    pending: Vec<(u64, crate::ItemKey, String)>,
    by_seq: HashMap<u64, String>,
    revision: Option<u64>,
    bound: bool,
}

impl Hosted {
    fn requested(&mut self, songs: &[Song], after: u64) {
        for song in songs {
            if let Some(name) = self.jam.added_by(&song.id) {
                self.credits.pending.push((after, crate::Keyed::key(song), name));
            }
        }
    }

    fn place_requests(&mut self, p: &nori_player::playlist::Playlist) {
        let c = &mut self.credits;
        if c.revision == Some(p.list_rev()) || self.jam.added().is_empty() {
            return;
        }
        c.revision = Some(p.list_rev());
        if !c.bound {
            // Recover only positions still holding the saved song. Older hosts knew
            // only the song, so leave ambiguous copies unlabelled.
            if let Some(saved) = &self.jam.by_index {
                for (&at, (id, name)) in saved {
                    let i = at as usize;
                    if p.ids().get(i).is_some_and(|s| s.id == *id) {
                        c.by_seq.insert(p.seqs()[i], name.clone());
                    }
                }
            } else {
                for (id, name) in self.jam.added() {
                    let mut found = p.by_hand().filter(|&i| p.ids()[i].id == *id);
                    if let Some(i) = found.next().filter(|_| found.next().is_none()) {
                        c.by_seq.insert(p.seqs()[i], name.clone());
                    }
                }
            }
            c.bound = true;
        }
        if let Some((after, _, _)) = c.pending.first() {
            let mut fresh: Vec<_> = p.queued_by_user().filter(|&i| p.seqs()[i] > *after).collect();
            fresh.sort_unstable_by_key(|&i| p.seqs()[i]);
            for i in fresh {
                let seq = p.seqs()[i];
                if c.by_seq.contains_key(&seq) { continue }
                if let Some(at) = c.pending.iter().position(|(after, id, _)| seq > *after && *id == p.ids()[i]) {
                    c.by_seq.insert(seq, c.pending.remove(at).2);
                }
            }
        }
        let mut live = HashMap::new();
        let mut saved = std::collections::BTreeMap::new();
        for (i, &seq) in p.seqs().iter().enumerate() {
            if let Some(name) = c.by_seq.remove(&seq) {
                saved.insert(i as u32, (p.ids()[i].id.clone(), name.clone()));
                live.insert(seq, name);
            }
        }
        c.by_seq = live;
        self.jam.by_index = Some(saved);
    }

    fn new(jam: Jam, link: String) -> Hosted {
        Hosted { jam, credits: Credits::default(), link, along: true, peer: false, nearby: false, share_request: None, share: None, sharing: Default::default(), behind: VecDeque::new(), shared: HashMap::new(), whole_from_start: false, unshared: None, door: None, plugin: None, addressed: HashMap::new(), at_door: HashSet::new(), written: Default::default(), heard: Default::default(), offered: None, offered_as: 0, withdrawing: false, taken: None, #[cfg(not(target_arch = "wasm32"))] resolving: None }
    }

    /// Every guest let in listens through this device's door, on its network: none of them meets what
    /// keeps guests elsewhere from the songs.
    fn all_at_door(&self) -> bool {
        let guests: Vec<_> = self.jam.state().members.into_iter().filter(|m| m.role != wire::Role::Host).collect();
        !guests.is_empty() && guests.iter().all(|m| self.at_door.contains(&m.id))
    }

    /// Guests are sent the addresses of the songs of the queue's window, resolved here.
    fn addresses(&self) -> bool {
        self.plugin.as_ref().is_some_and(|p| p.streams == wire::GuestStreams::HostAddress)
    }
}

/// The lead last given to the audio follower.
#[derive(Default)]
struct Listen {
    given: Option<Lead>,
    /// The host's device it is of.
    from: String,
    /// Since when the host's music has been on its way to another of their devices ([`Inner::through_move`]).
    moving: Option<i64>,
}

/// How long a guest's music runs on by itself while the host's moves to another device, µs: a little past
/// the moment an offer lapses.
const MOVES_US: i64 = FORESEEN_US + 1_000_000;

/// A point shared by the two clocks, and player microseconds per local microsecond.
#[derive(Clone, Copy)]
struct PlayerClock {
    here: i64,
    there: i64,
    rate: f64,
}

impl PlayerClock {
    fn local(self, there: i64) -> i64 {
        self.here.saturating_add((there.saturating_sub(self.there) as f64 / self.rate).round() as i64)
    }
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
    clock: Option<PlayerClock>,
    /// The queue by turn, at revision and length `pages_of`, as its pages arrive.
    pages: Vec<Option<Entry>>,
    pages_of: Option<(u64, u32)>,
    /// Its queue from before it went, until it says what that is now.
    kept: Option<KeptQueue>,
    /// The revision of a queue known from before, which the next page asked for is to bring up to date: in
    /// `pages`, from before it went, if it is theirs; else in `kept`, or `before`.
    since: Option<u64>,
    /// Its queue's digest as it told then. Until all rows are in and come to it, they are not whole.
    digest: Option<u64>,
    /// Goes up with every change of `pages` or `before` that changes what shows.
    pages_rev: u64,
    /// The last whole queue known and its revision, shown while the pages of a newer one come.
    before: Option<(u64, Vec<Entry>)>,
    /// The rows last built for [`Mirrored::view`], and what they were built of.
    built: Option<Built>,
    /// The turn the page asked for and not answered yet starts at, until when it is waited for (this
    /// device's clock), and how many went without an answer before it.
    asking: Option<(u32, i64)>,
    lost: u8,
    /// Until when (this device's clock) no page is asked for: the relay's allowance is used up, here or there.
    resting: Option<i64>,
    /// The last song this device took out: by which command, the queue's revision then and its list index.
    removed: Option<(u64, u64, u32)>,
    /// Presses on rows of `before` whose songs the newer queue is not known to have yet, oldest first.
    held: Vec<Held>,
    /// Songs this device removed there, and the list index each had, for [`Remote::put_back`].
    taken: Vec<(Song, u32)>,
    /// This device cleared the queue there, for [`Remote::put_back_cleared`].
    cleared: bool,
    dismissed_queue: Option<i64>,
    /// This device's commands the device has not said it carried out yet, oldest first.
    foreseen: Vec<Foreseen>,
    /// Last press or edit in a run of skips that crossed a queue change. Do not
    /// predict a relative skip from what may still be an intermediate row.
    edited_skip_at: Option<i64>,
    /// Its state (instance, seq) when playback was handed to it: a hand-off said in that state or an
    /// older one came before, and is not followed.
    handed_at: Option<(Option<u64>, u64)>,
    /// Dropped with the mirror if the transfer is refused.
    pending_cast: Option<Box<PendingCast>>,
}

/// Keep the current cast through a refused move. A speaker reached through the new player
/// must also wait for that player to take the queue, even when a third device asked for it.
struct PendingCast {
    output: Option<CastOutput>,
    until: i64,
    from: String,
    command: u64,
    stop_here: bool,
    accepted: bool,
    wait: CastWait,
}

enum CastWait {
    Jam,
    Direct { previous: Option<u64>, rev: u64, index: u32 },
    Forwarded { previous: Option<u64> },
    Refused,
}

/// The queue of a mirrored device that went, by turn, as far as it was known.
struct KeptQueue {
    id: String,
    instance: u64,
    rev: u64,
    pages: Vec<Option<Entry>>,
}

impl KeptQueue {
    /// Whether `state` may be of the very same queue: the device still has to say so.
    fn is_of(&self, state: &DeviceState) -> bool {
        let same = state.rev == self.rev && state.len as usize == self.pages.len();
        let there = |e: &Entry| self.pages.get(e.turn as usize).is_some_and(|slot| slot.as_ref().is_none_or(|k| k.index == e.index && same_song(k, e)));
        same && state.entries.iter().all(there)
    }
}

/// A press on a row of a mirrored queue from before an edit, waiting for the queue after it.
struct Held {
    id: u64,
    op: Op,
    /// The rows it names, as they were then.
    row: Entry,
    to: Option<Entry>,
    /// The player may reuse entry sequences after a restart.
    instance: Option<u64>,
    /// Each named row was unambiguous before the edit.
    once: bool,
}

/// A mirrored queue's rows as built from `window` (the state's entries) and the pages as of `pages_rev`.
struct Built {
    rows: MirrorRows,
    rows_rev: u64,
    /// The queue's revision the rows' list indexes are of.
    rev: u64,
    pages_rev: u64,
    window: Vec<Entry>,
}

/// A queue handed to device `to`, which asked for it by command `asked`.
struct Handed {
    to: String,
    asked: u64,
    /// The command that brings it.
    command: u64,
    body: Body,
}

/// The door and the group's room can deliver the same press concurrently. A retry
/// waits for the first answer, including a refusal, even if the device changes state.
enum Outcome {
    Pending(Option<Via>),
    Done(Option<Refusal>),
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
    /// A skip or jump at `at`. An unknown target still supersedes earlier moves once accepted.
    /// For Previous, keep the current index and position in case the song restarts.
    Place { index: Option<u32>, at: i64, restart: Option<(u32, i64)> },
    /// A seek changes only the position. The phone can acknowledge it before its player moves.
    Seek { index: Option<u32>, ms: i64, at: i64 },
    Shuffle(bool),
    Repeat(u8),
    /// One of its [`QueueModes`]: AutoMix's, else autofill's.
    Mode { auto_mix: bool, value: String },
    Volume(u8),
    Star { key: crate::ItemKey, on: bool },
    /// A song of the queue at `rev` moved, or taken out ([`Mirrored::edited`]).
    Edited { rev: u64, edit: RowEdit },
    /// Playback handed to it as `state`, as of `at` (this device's clock).
    /// `by` is the player asked to move it, None when it came from here.
    Handed { state: Box<DeviceState>, at: i64, by: Option<String>, refused: bool },
}

/// The song at list index `from` moved to where the one at `to` stands in play order, or taken out (None).
#[derive(Debug, Clone, Copy, PartialEq)]
struct RowEdit {
    from: u32,
    to: Option<u32>,
}

impl RowEdit {
    /// What `op` does to the rows of a queue, and that queue's revision.
    fn of(op: &Op) -> Option<(u64, RowEdit)> {
        match *op {
            Op::Move { from, to, rev } => Some((rev, RowEdit { from, to: Some(to) })),
            Op::Remove { index, rev } => Some((rev, RowEdit { from: index, to: None })),
            _ => None,
        }
    }

    /// Does it to `rows`, each at the list index `index` says. A row out of sight leaves them as they are.
    fn apply<T>(self, rows: &mut Vec<T>, index: impl Fn(&T) -> u32) {
        let place = |rows: &[T], i: u32| rows.iter().position(|r| index(r) == i);
        let Some(at) = place(rows, self.from) else { return };
        match self.to.map(|to| place(rows, to)) {
            None => {
                rows.remove(at);
            }
            Some(Some(to)) if to < at => rows[to..=at].rotate_right(1),
            Some(Some(to)) => rows[at..=to].rotate_left(1),
            Some(None) => {}
        }
    }
}

/// A song of the jam host's queue this guest moved or took out: shown so until the host's queue is a newer one.
struct JamEdit {
    id: u64,
    /// The host's queue it is of.
    rev: u64,
    edit: RowEdit,
    /// The entries it names, to find them again in a newer queue.
    named: (Entry, Option<Entry>),
    /// Until when the host's answer is waited for; None while it waits for the edit before it.
    until: Option<i64>,
}

impl Change {
    /// Whether the device's `state` shows what this changed. A device says it carried a command out in
    /// the next state it publishes, which may be before its player has played or paused.
    fn shown_in(&self, state: &DeviceState, arrived: i64) -> bool {
        // Allow for decoder rounding and playback since the request.
        const ROUNDING_MS: i64 = 250;
        let ran = |at: i64| ((arrived - at).max(0) as f64 / 1000.0 * nori_remote::pace(state)) as i64;
        match *self {
            Change::Playing { playing, .. } => state.playing == playing,
            Change::Place { index, at, restart } => {
                // Previous can cross the restart threshold in transit. A restart loses at
                // least that much progress, while an early acknowledgment keeps it.
                index.is_none() || state.index == index || restart.is_some_and(|(from, ms)| {
                    let expected = ms.saturating_add(ran(at));
                    // A predicted restart may instead skip if the player overrides Previous.
                    (index == Some(from) && ms > PREVIOUS_RESTARTS_MS)
                        || (state.index == Some(from) && expected.saturating_sub(state.position_ms) >= PREVIOUS_RESTARTS_MS - ROUNDING_MS)
                })
            }
            Change::Seek { index, ms, at } => {
                let delta = state.position_ms.saturating_sub(ms);
                state.index == index && (-ROUNDING_MS..=ran(at).saturating_add(ROUNDING_MS)).contains(&delta)
            }
            Change::Handed { state: ref handed, .. } => {
                // The same song can occur more than once. Only a queue shortened
                // to fit the wire can move the handed entry to a different index.
                state.playing == handed.playing && (state.len < handed.len || state.index == handed.index) && song_key_at(state) == song_key_at(handed)
            }
            Change::Mode { auto_mix, ref value } => state.modes.as_ref().is_none_or(|m| value == if auto_mix { &m.auto_mix } else { &m.auto_fill }),
            _ => true,
        }
    }
}

/// The queue in this device's own player while it shows another's.
struct OwnQueue {
    /// In list order.
    songs: Vec<crate::ItemKey>,
    /// The order it plays in, while shuffled.
    order: Option<Vec<u32>>,
    marks: nori_model::QueueMarks,
}

/// The id of the song `state` is at.
fn song_at(state: &DeviceState) -> Option<&str> {
    song_key_at(state).map(|(_, id)| id)
}

fn song_key_at(state: &DeviceState) -> Option<(Option<&str>, &str)> {
    state.entries.iter().find(|e| Some(e.index) == state.index).map(|e| (e.source.as_deref(), e.id.as_str()))
}

impl Mirrored {
    fn new(id: String, now: i64) -> Mirrored {
        Mirrored { id, known: Known::Nothing, shown: None, at: now, device_at: None, clock: None, pages: Vec::new(), pages_of: None, kept: None, since: None, digest: None, pages_rev: 0, before: None, built: None, asking: None, lost: 0, resting: None, removed: None, held: Vec::new(), taken: Vec::new(), cleared: false, dismissed_queue: None, foreseen: Vec::new(), edited_skip_at: None, handed_at: None, pending_cast: None }
    }

    /// Its queue as it stands, for when the device is mirrored again. None when nothing of it had to be asked.
    fn let_go(self) -> Option<KeptQueue> {
        if self.kept.is_some() {
            return self.kept;
        }
        let Known::Heard { state, .. } = self.known else { return None };
        // It went while the pages after an edit came: what it was before says more.
        if let Some((rev, rows)) = self.before {
            return Some(KeptQueue { id: self.id, instance: state.instance?, rev, pages: rows.into_iter().map(Some).collect() });
        }
        if self.pages_of != Some((state.rev, state.len)) || self.pages.len() <= state.entries.len() {
            return None;
        }
        let mut kept = KeptQueue { id: self.id, instance: state.instance?, rev: state.rev, pages: self.pages };
        for e in state.entries {
            if let Some(slot) = kept.pages.get_mut(e.turn as usize) {
                *slot = Some(e);
            }
        }
        Some(kept)
    }

    /// Its queue as shown at `now`, for this device's player to hold paused once it is gone: the songs in
    /// list order, or the ones known around the song playing. None while it has no song, or has not said
    /// it plays what this device handed it: that queue is still in the player here.
    ///
    /// `own` is the queue in the player here. While the device's is only known in part and what is known
    /// is that one, as after it was handed over, that one goes on whole.
    fn left(&mut self, now: i64, own: impl FnOnce() -> OwnQueue) -> Option<Op> {
        if matches!(self.known, Known::Handed) || self.foreseen.iter().any(|f| matches!(f.change, Change::Handed { .. })) {
            return None;
        }
        let (view, rows) = self.view(String::new(), DeviceKind::default(), None)?;
        let playing = view.at?;
        if (rows.len() as u32) < view.len {
            let own = own();
            let at = rows[playing as usize].index;
            if own.songs.len() == view.len as usize && rows.iter().all(|r| own.songs.get(r.index as usize).is_some_and(|k| k.id == r.song.id && k.source == r.song.source)) {
                return Some(Op::Replace {
                    songs: own.songs.into_iter().map(Song::only_key).collect(),
                    index: at,
                    position_ms: view.position_at(now),
                    play: false,
                    order: own.order.filter(|_| view.shuffle),
                    shuffle: view.shuffle,
                    repeat: view.repeat,
                    transfer: None,
                    listen: None,
                    mix: None,
                    jam: None,
                    marks: Some(own.marks),
                });
            }
        }
        let mut listed: Vec<usize> = (0..rows.len()).collect();
        listed.sort_unstable_by_key(|&row| rows[row].index);
        let mut order = vec![0; rows.len()];
        for (index, &row) in listed.iter().enumerate() {
            order[row] = index as u32;
        }
        Some(Op::Replace {
            songs: listed.iter().map(|&row| rows[row].song.clone()).collect(),
            index: order[playing as usize],
            position_ms: view.position_at(now),
            play: false,
            order: view.shuffle.then_some(order),
            shuffle: view.shuffle,
            repeat: view.repeat,
            transfer: None,
            listen: None,
            mix: None,
            marks: view.page.map(|page| nori_model::QueueMarks { origin: Some(page), ..Default::default() }),
            jam: None,
        })
    }

    /// A state arrived from the device at `at` on this device's clock.
    /// Keep showing local commands until the player confirms them.
    /// Returns whether the state is new.
    fn heard(&mut self, state: &DeviceState, at: i64, me: &str, clock: Option<PlayerClock>) -> bool {
        // Shown what this device handed it (`handed`), its state from before the hand-off is old news.
        let handed_here = matches!(self.known, Known::Handed);
        if handed_here && self.handed_at.is_some_and(|h| (state.instance, state.seq) <= h) {
            return false;
        }
        if let Some(last) = self.last() {
            if state.instance == last.instance {
                if state == last {
                    // The clock can arrive after the song. Keep any local command shown over it.
                    self.clock = clock.or(self.clock);
                    return false;
                }
                if state.seq < last.seq {
                    return false;
                }
                if state.rev != last.rev || state.len != last.len {
                    // Stop projecting old indexes. Unanswered skips can still be retried
                    // on reconnect, so keep their command IDs and deadlines.
                    self.foreseen.retain_mut(|f| match &mut f.change {
                        Change::Place { index, .. } => {
                            self.edited_skip_at = Some(at);
                            *index = None;
                            f.until.is_some()
                        }
                        Change::Seek { .. } => false,
                        _ => true,
                    });
                }
            } else {
                if state.instance < last.instance {
                    return false;
                }
                self.foreseen.clear();
                self.edited_skip_at = None;
                self.pages.clear();
                self.pages_of = None;
                (self.since, self.digest) = (None, None);
                self.before = None;
                self.pages_rev += 1;
                self.asking = None;
                self.lost = 0;
                self.removed = None;
                self.shown = None;
            }
        }
        self.foreseen.retain(|f| !matches!(f.change, Change::Handed { .. }) || !f.change.shown_in(state, at));
        if let Some(done) = state.obeyed.iter().find(|o| o.from == me) {
            if self.edited_skip_at.is_some() && self.foreseen.iter().any(|f| f.id <= done.id && matches!(f.change, Change::Place { index: None, .. })) {
                self.edited_skip_at = Some(at);
            }
            let confirmed = self.foreseen.iter().filter(|f| f.id <= done.id && f.change.shown_in(state, at));
            let playing = confirmed.clone().filter(|f| matches!(f.change, Change::Playing { .. })).map(|f| f.id).max();
            let place = confirmed.filter(|f| matches!(f.change, Change::Place { .. } | Change::Seek { .. })).map(|f| f.id).max();
            self.foreseen.retain(|f| f.id > done.id || match f.change {
                Change::Playing { .. } => playing.is_none_or(|id| f.id > id),
                Change::Place { .. } | Change::Seek { .. } => place.is_none_or(|id| f.id > id),
                // Shown until the queue after it is known ([`Mirrored::drop_edits`]).
                Change::Edited { .. } => true,
                _ => !f.change.shown_in(state, at),
            });
            // Carried out: the rows from before it wait for the newer queue's pages, however long they take.
            for f in self.foreseen.iter_mut().filter(|f| f.id <= done.id && matches!(f.change, Change::Edited { rev, .. } if rev != state.rev)) {
                f.until = None;
            }
            for f in self.foreseen.iter_mut().filter(|f| f.id <= done.id && matches!(f.change, Change::Place { .. })) {
                f.until = None;
            }
        }
        let rev = self.pages_of.replace((state.rev, state.len));
        if rev != Some((state.rev, state.len)) {
            let whole = self.whole();
            let pages = std::mem::replace(&mut self.pages, vec![None; state.len as usize]);
            if let (true, Some((rev, _))) = (whole, rev) {
                let ours = self.removed.filter(|(_, of, _)| *of == rev);
                let mut rows: Vec<Entry> = pages.into_iter().flatten().collect();
                if let Some((_, _, index)) = ours {
                    rows.retain(|e| e.index != index);
                }
                let done = ours.is_some_and(|(id, _, _)| state.obeyed.iter().any(|o| o.from == me && o.id >= id));
                match ours.filter(|_| done && state.rev == rev + 1).and_then(|(_, _, index)| without(&rows, index, state)) {
                    // Nothing but this device's own removal happened there: the queue is known already.
                    Some(now) => self.pages = now,
                    None => self.before = Some((rev, rows)),
                }
            }
            (self.since, self.digest) = (None, None);
            if let Some(kept) = self.kept.take().filter(|k| Some(k.instance) == state.instance) {
                if kept.is_of(state) {
                    self.since = Some(kept.rev);
                    self.pages = kept.pages;
                } else if kept.rev != state.rev && kept.pages.iter().all(Option::is_some) {
                    self.since = Some(kept.rev);
                    self.kept = Some(kept);
                }
            }
            self.asking = None;
            self.lost = 0;
            self.pages_rev += 1;
        }
        for e in &state.entries {
            // Also over the row read before: its heart may have moved since.
            let slot = self.pages.get_mut(e.turn as usize).filter(|s| s.as_ref().is_none_or(|old| old.index == e.index && old != e));
            if let Some(slot) = slot {
                *slot = Some(e.clone());
                self.pages_rev += 1;
            }
        }
        // An empty queue has no page to request or wait for. Release stale presses against it now.
        if state.len == 0 {
            self.before = None;
            self.since = None;
            self.kept = None;
        } else if rev != Some((state.rev, state.len)) && self.since.is_none() && !self.whole() {
            self.since = self.before.as_ref().map(|(rev, _)| *rev);
        }
        let other = self.settle_pages(&state.entries);
        if let (Some((rev, rows)), Some(instance), Some(_)) = (other, state.instance, self.since) {
            // Not shown any more, and yet it may be the same with many songs added here.
            self.kept = Some(KeptQueue { id: self.id.clone(), instance, rev, pages: rows.into_iter().map(Some).collect() });
        }
        self.clock = clock;
        self.known = Known::Heard { state: state.clone(), arrived: at };
        self.show();
        self.drop_edits();
        // The songs around the one playing may be the last rows missing, with no page left to come.
        if self.digest.is_some() {
            self.check_digest();
            self.pages_rev += 1;
            self.settle_pages(&[]);
        }
        true
    }

    /// Rows of a mirrored queue are displayed in play order, including a partial window.
    fn added(&self) -> HashMap<u32, String> {
        match &self.before {
            Some((_, rows)) => credits_of(rows.iter()),
            None => credits_of(self.rows().into_iter()),
        }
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
    fn handed(&mut self, id: u64, state: Box<DeviceState>, at: i64, by: Option<String>) {
        let change = Change::Handed { state, at, by, refused: false };
        // The source may have reported its position minutes ago. The deadline
        // runs from when we started mirroring the destination, not that report.
        self.foreseen.push(Foreseen { id, until: Some(self.at + FORESEEN_US), change });
        if let Known::Nothing = self.known {
            self.known = Known::Handed;
        }
        self.show();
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
        if id.is_some() && self.removed.map(|(id, _, _)| id) == id {
            self.removed = None;
        }
        let over = |f: &Foreseen| Some(f.id) == id || f.until.is_some_and(|until| until <= now);
        // An edit is laid over the rows from before a newer queue too: it goes from both.
        let edits: Vec<u64> = self.foreseen.iter().filter(|f| matches!(f.change, Change::Edited { .. }) && over(f)).map(|f| f.id).collect();
        if !edits.is_empty() {
            self.pages_rev += 1;
        }
        // A page that did not come: the songs around the one playing show meanwhile, which are the queue's now.
        let lost = self.asking.is_some_and(|(_, until)| until <= now);
        if lost {
            self.asking = None;
            self.lost = self.lost.saturating_add(1);
            self.before = None;
            self.pages_rev += 1;
            self.drop_edits();
        }
        let rested = self.resting.take_if(|until| *until <= now).is_some();
        let before = self.foreseen.len();
        self.foreseen.retain(|f| !over(f) && !edits.contains(&f.id));
        let changed = self.foreseen.len() != before;
        if changed {
            self.show();
        }
        changed || lost || rested
    }

    /// When the oldest unanswered command or page expires, or pages may be asked for again.
    fn foreseen_until(&self) -> Option<i64> {
        self.foreseen.iter().filter_map(|f| f.until).chain(self.asking.map(|(_, until)| until)).chain(self.resting).min()
    }

    /// Command `id`'s edit of the queue at `rev` shows over its rows until `until` (None: until that queue
    /// is no longer the one shown, or the command is sent).
    fn lay_edit(&mut self, id: u64, op: &Op, until: Option<i64>) {
        let Some((rev, edit)) = RowEdit::of(op) else { return };
        match self.foreseen.iter_mut().find(|f| f.id == id && matches!(f.change, Change::Edited { rev: of, .. } if of == rev)) {
            Some(f) => f.until = until,
            None => {
                self.foreseen.push(Foreseen { id, until, change: Change::Edited { rev, edit } });
                self.pages_rev += 1;
            }
        }
    }

    /// This device's edits of the queue at `rev`, oldest first.
    fn edits_of(&self, rev: u64) -> impl Iterator<Item = RowEdit> + '_ {
        self.foreseen.iter().filter_map(move |f| match f.change {
            Change::Edited { rev: of, edit } if of == rev => Some(edit),
            _ => None,
        })
    }

    /// Whether an edit of the queue there is now was sent and not answered yet: the device then numbers its
    /// rows anew, and refuses a press on them by the numbers known here.
    fn edit_on_way(&self) -> bool {
        let Some(now) = self.shown.as_ref().map(|s| s.rev) else { return false };
        self.foreseen.iter().any(|f| f.until.is_some() && matches!(f.change, Change::Edited { rev, .. } if rev == now))
    }

    /// Lets go of the edits of queues no longer shown.
    fn drop_edits(&mut self) {
        let now = self.last().map(|s| s.rev);
        let before = self.before.as_ref().map(|(rev, _)| *rev);
        self.foreseen.retain(|f| !matches!(f.change, Change::Edited { rev, .. } if Some(rev) != now && Some(rev) != before));
    }

    /// The new index of the pressed entry if the rows received identify it uniquely.
    fn row_now(&self, row: &Entry) -> Option<u32> {
        let mut matches = self.pages.iter().flatten().filter(|e| same_entry(e, row));
        let index = matches.next()?.index;
        matches.next().is_none().then_some(index)
    }

    /// Press `h` with the row it names, one of a queue from before an edit, as it is now. None while that may
    /// still be on a page to come, or once it is not there.
    fn renamed(&self, h: &Held) -> Option<Op> {
        // Wait for all pages before mutating. On older players another copy may be out of view.
        if !h.once || (!matches!(h.op, Op::Jump { .. }) && !self.whole()) {
            return None;
        }
        let rev = self.shown.as_ref()?.rev;
        let index = self.row_now(&h.row)?;
        Some(match h.op {
            Op::Jump { .. } => Op::Jump { index, rev },
            Op::Remove { .. } => Op::Remove { index, rev },
            Op::Move { .. } => Op::Move { from: index, to: self.row_now(h.to.as_ref()?)?, rev },
            _ => return None,
        })
    }

    /// Press `id`, `op`, for the queue there is now: the rows shown may be the ones from before an edit
    /// there, whose numbers the device refuses. None when it waits for that queue's pages, or for an edit of
    /// this device's on its way there. A song moved or taken out shows so at once.
    fn placed(&mut self, id: u64, op: Op) -> Option<Op> {
        let (Op::Jump { index: from, rev } | Op::Remove { index: from, rev } | Op::Move { from, rev, .. }) = op else { return Some(op) };
        let rows: Vec<&Entry> = match &self.before {
            Some((of, rows)) if *of == rev => rows.iter().collect(),
            None if self.edit_on_way() && self.shown.as_ref().is_some_and(|s| s.rev == rev) => self.rows(),
            _ => return Some(op),
        };
        let row = |index: u32| rows.iter().find(|e| e.index == index).map(|&e| e.clone());
        let to = match op { Op::Move { to, .. } => row(to), _ => None };
        let Some(row) = row(from) else { return Some(op) };
        // An earlier held Remove already hid its row. That cannot make its twin unambiguous.
        let once = [Some(&row), to.as_ref()].into_iter().flatten().all(|named| {
            rows.iter().filter(|e| same_entry(e, named)).count() == 1
                && !self.held.iter().any(|h| matches!(h.op, Op::Remove { .. }) && same_entry(&h.row, named))
        });
        let instance = self.last().and_then(|state| state.instance);
        self.lay_edit(id, &op, None);
        let held = Held { id, op, row, to, instance, once };
        let now = if self.edit_on_way() { None } else { self.renamed(&held) };
        if now.is_none() {
            self.held.push(held);
        }
        now
    }

    /// Song `key`'s removal taken back while it is still held: its row stands where it was. False when none is.
    fn keeps(&mut self, key: &crate::ItemKey) -> bool {
        let Some(at) = self.held.iter().rposition(|h| matches!(h.op, Op::Remove { .. }) && h.row.id == key.id && h.row.source == key.source) else { return false };
        let id = self.held.remove(at).id;
        self.foreseen.retain(|f| f.id != id);
        self.pages_rev += 1;
        true
    }

    /// The presses held whose rows are known now, and those whose never will be (None): the queue is whole
    /// without them, or no more of it comes. One edit goes at a time: the device numbers its rows anew after
    /// each, and those still waiting show over the queue there is now.
    fn released(&mut self) -> Vec<(u64, Option<Op>)> {
        let mut on_way = self.edit_on_way();
        let over = self.before.is_none() && (self.whole() || self.asking.is_none() && self.wanted().is_none());
        let mut out = Vec::new();
        let instance = self.last().and_then(|state| state.instance);
        for h in std::mem::take(&mut self.held) {
            if h.instance != instance {
                out.push((h.id, None));
                continue;
            }
            match self.renamed(&h) {
                None if on_way || !over => self.held.push(h),
                Some(op) => {
                    self.lay_edit(h.id, &op, None);
                    if on_way {
                        self.held.push(h);
                    } else {
                        on_way = RowEdit::of(&op).is_some();
                        out.push((h.id, Some(op)));
                    }
                }
                None => {
                    self.foreseen.retain(|f| f.id != h.id);
                    self.pages_rev += 1;
                    out.push((h.id, None));
                }
            }
        }
        out
    }

    fn put(&mut self, change: &Change) {
        let st = match change {
            Change::Handed { state, at, .. } => {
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
            Change::Place { index: None, .. } => return,
            Change::Place { index, at, .. } => {
                if index != st.index {
                    (st.mix_in_ms, st.mix_out) = (None, None);
                }
                (index, 0, at)
            }
            Change::Seek { index, ms, at } => {
                if index != st.index {
                    return;
                }
                (index, ms, at)
            }
            Change::Shuffle(on) => return st.shuffle = on,
            Change::Repeat(mode) => return st.repeat = mode,
            Change::Mode { auto_mix, ref value } => {
                if let Some(modes) = &mut st.modes {
                    *(if auto_mix { &mut modes.auto_mix } else { &mut modes.auto_fill }) = value.clone();
                }
                return;
            }
            Change::Volume(percent) => return st.volume = Some(percent),
            Change::Star { ref key, on } => {
                self.pages_rev += 1;
                let before = self.before.iter_mut().flat_map(|(_, rows)| rows);
                for e in st.entries.iter_mut().chain(self.pages.iter_mut().flatten()).chain(before).filter(|e| e.id == key.id && e.source == key.source) {
                    e.starred = on;
                }
                return;
            }
            Change::Edited { .. } | Change::Handed { .. } => return,
        };
        st.index = index;
        st.fade_us = 0;
        st.position_ms = ms;
        self.at = at;
        self.device_at = None;
    }

    /// Whether the device plays as shown here: its playhead runs on, so its clock matters.
    fn playing(&self) -> bool {
        self.shown.as_ref().is_some_and(|s| s.playing)
    }

    /// When `shown`'s position was right, on this device's clock.
    fn shown_at(&self) -> i64 {
        match (self.device_at, self.clock) {
            (Some(there), Some(clock)) => clock.local(there),
            _ => self.at,
        }
    }

    fn clock_rate(&self) -> f64 {
        self.clock.filter(|_| self.device_at.is_some()).map_or(1.0, |c| c.rate)
    }

    fn age_ms(&self, now: i64) -> i64 {
        ((now - self.shown_at()).max(0) as f64 * self.clock_rate() / 1000.0) as i64
    }

    /// A page of the queue arrived at `now`; an empty one says the device may send no more for a while.
    /// `digest` and `edit`: its whole queue's, and what changed, asked with [`Mirrored::since`].
    fn page(&mut self, rev: u64, from: u32, entries: Vec<Entry>, digest: Option<u64>, edit: Option<&Edited>, now: i64) {
        if self.shown.as_ref().map(|s| s.rev) != Some(rev) {
            return;
        }
        self.asking = None;
        self.lost = 0;
        if entries.is_empty() {
            self.resting = Some(now + PAGES_REST_US);
            return;
        }
        match self.since.take() {
            Some(since) if since == rev => {
                self.digest = digest;
                if digest.is_none() {
                    // An older device, or its queue was edited: no telling whether the rows still hold.
                    self.read_anew();
                }
            }
            Some(since) => {
                let kept = self.kept.take().map(|k| k.pages.into_iter().flatten().collect());
                let was: Option<Vec<Entry>> = kept.or_else(|| self.before.as_ref().filter(|(of, _)| *of == since).map(|(_, rows)| rows.clone()));
                let now = was.zip(edit).zip(digest).and_then(|((was, edit), digest)| edits::followed(was, edit, self.last()?, digest));
                if let Some(now) = now {
                    self.pages = now.into_iter().map(Some).collect();
                    self.pages_rev += 1;
                    self.settle_pages(&[]);
                    return;
                }
            }
            None => {}
        }
        for (k, e) in entries.into_iter().enumerate() {
            if let Some(slot) = self.pages.get_mut(from as usize + k) {
                *slot = Some(e);
            }
        }
        self.check_digest();
        // What shows until they are whole, the queue from before or the songs around the one playing, is
        // not of these: a long queue would be built anew with each.
        if self.before.is_none() && self.whole() {
            self.pages_rev += 1;
        }
        self.settle_pages(&[]);
    }

    /// Once every row is in, tells by the queue's digest whether those from before the device went still hold.
    fn check_digest(&mut self) {
        if let Some(digest) = self.digest.filter(|_| self.pages.iter().all(Option::is_some)) {
            self.digest = None;
            if nori_remote::digest::digest(self.rows()) != digest {
                self.read_anew();
            }
        }
    }

    /// Lets go of the rows from before the device went: its queue is read as if never known.
    fn read_anew(&mut self) {
        self.pages.fill(None);
        for e in self.last().map(|s| s.entries.clone()).unwrap_or_default() {
            if let Some(slot) = self.pages.get_mut(e.turn as usize) {
                *slot = Some(e);
            }
        }
    }

    /// Whether every song of the queue is known at `shown`'s revision.
    fn whole(&self) -> bool {
        self.since.is_none() && self.digest.is_none() && !self.pages.is_empty() && self.pages.iter().all(Option::is_some)
    }

    /// Older players can acknowledge a replacement while still showing their previous queue.
    /// Compare every turn with the list we sent, including duplicate songs and their sources.
    fn has_queue(&self, session: &crate::queue::Session, rev: u64) -> bool {
        self.whole() && session.playlist(|p| {
            p.rev() == rev && p.len() == self.pages.len() && p.play_order().zip(self.pages.iter().flatten()).all(|(index, entry)| {
                let key = &p.ids()[index];
                entry.index as usize == index && entry.id == key.id && entry.source == key.source
            })
        })
    }

    /// Lets go of the queue from before an edit once the newer one is whole, or when it is no longer the
    /// queue `window` shows part of (another one was started): that one is returned.
    fn settle_pages(&mut self, window: &[Entry]) -> Option<(u64, Vec<Entry>)> {
        let (_, before) = self.before.as_ref()?;
        let there = || {
            let known: HashSet<(&str, Option<&str>)> = before.iter().map(|e| (e.id.as_str(), e.source.as_deref())).collect();
            window.iter().filter(|e| known.contains(&(e.id.as_str(), e.source.as_deref()))).count()
        };
        let whole = self.whole();
        if whole || (!window.is_empty() && there() * 2 < window.len()) {
            self.pages_rev += 1;
            let before = self.before.take();
            self.drop_edits();
            return before.filter(|_| !whole);
        }
        None
    }

    /// The page to ask for next, from which turn and how long: where the first song not known yet is, unless
    /// one is being asked for, or [`PAGES_LOST`] in a row did not come. One row will do where only the
    /// queue's digest is missing; an empty queue has none to ask for.
    fn wanted(&self) -> Option<(u32, u32)> {
        if self.asking.is_some() || self.resting.is_some() || self.lost >= PAGES_LOST {
            return None;
        }
        self.pages.iter().position(Option::is_none).map(|p| (p as u32, PAGE)).or(self.since.filter(|_| !self.pages.is_empty()).map(|_| (0, 1)))
    }

    /// The queue in play order: every page once all are in, the published window (newer) over them.
    fn rows(&self) -> Vec<&Entry> {
        let Some(st) = &self.shown else { return Vec::new() };
        if !self.whole() {
            return st.entries.iter().collect();
        }
        let mut all: Vec<&Entry> = self.pages.iter().flatten().collect();
        for e in &st.entries {
            if let Some(slot) = all.get_mut(e.turn as usize).filter(|slot| slot.index == e.index) {
                *slot = e;
            }
        }
        all
    }

    /// The rows the player shows, their number and the revision their indexes are of: [`Mirrored::rows`],
    /// or while those are not whole the ones from before the edit. Built again only when they changed.
    fn rows_shown(&mut self) -> (MirrorRows, u64, u64) {
        let Some(st) = &self.shown else { return (Vec::new().into(), 0, 0) };
        if let Some(b) = self.built.as_ref().filter(|b| b.pages_rev == self.pages_rev && (self.before.is_some() || (b.window == st.entries && b.rev == st.rev))) {
            return (b.rows.clone(), b.rows_rev, b.rev);
        }
        let (rev, mut rows) = match &self.before {
            Some((rev, rows)) => (*rev, rows.iter().collect()),
            None => (st.rev, self.rows()),
        };
        self.edits_of(rev).for_each(|edit| edit.apply(&mut rows, |e| e.index));
        let (rows, rows_rev) = MirrorRows::made(rows.into_iter());
        self.built = Some(Built { rows: rows.clone(), rows_rev, rev, pages_rev: self.pages_rev, window: st.entries.clone() });
        (rows, rows_rev, rev)
    }

    /// Song `key`'s star as [`Mirrored::rows`] has it, without copying them; None when it is not there.
    fn starred(&self, key: &crate::ItemKey) -> Option<bool> {
        let st = self.shown.as_ref()?;
        let is = |e: &&Entry| e.id == key.id && e.source == key.source;
        if !self.whole() {
            return st.entries.iter().find(is).map(|e| e.starred);
        }
        let newer = |turn: usize, page: &Entry| st.entries.iter().find(|e| e.turn as usize == turn && e.index == page.index);
        self.pages.iter().flatten().enumerate().map(|(turn, e)| newer(turn, e).unwrap_or(e)).find(is).map(|e| e.starred)
    }

    /// Command `id`, `op`, as expected: until the player reports it, it is refused, or an unanswered
    /// command expires.
    fn foresee(&mut self, id: u64, op: &Op, here: i64) {
        let Some(st) = &self.shown else { return };
        if let (Op::Next | Op::Previous, Some(since)) = (op, self.edited_skip_at) {
            // Several skips can land in one fade. Resume predictions only after a quiet
            // command window and a fresh report. Check on a press, without a timer.
            let reported = matches!(self.known, Known::Heard { arrived, .. } if arrived > since);
            self.edited_skip_at = (!reported || self.skip_uncertain() || here.saturating_sub(since) < FORESEEN_US).then_some(here);
        }
        let now = nori_remote::position_now(st, self.age_ms(here));
        let restart = st.index.zip(matches!(op, Op::Previous).then_some(now));
        let place = |index| Change::Place { index, at: here, restart };
        let change = match *op {
            Op::Play => Change::Playing { playing: true, ms: now, at: here },
            Op::Pause => Change::Playing { playing: false, ms: now, at: here },
            Op::Seek { ms } => Change::Seek { index: st.index, ms, at: here },
            // The previous skip may have gone outside our window or restarted instead.
            // Wait for the player before using that row to predict another relative move.
            Op::Next | Op::Previous if self.edited_skip_at.is_some() || self.skip_uncertain() => place(None),
            Op::Previous if now > PREVIOUS_RESTARTS_MS => place(st.index),
            // On repeat-one the engine can resume the same song when skipping from pause.
            Op::Next | Op::Previous if !st.playing && st.repeat == nori_player::playlist::REPEAT_ONE => place(None),
            Op::Next | Op::Previous => {
                // An accepted skip waits for this index. Never wrap within a partial window.
                let whole = self.whole();
                // In the order shown, with the songs this device moved or took out.
                let edited = self.edits_of(st.rev).next().is_some().then(|| {
                    let mut order: Vec<u32> = if whole { self.pages.iter().flatten().map(|e| e.index).collect() } else { st.entries.iter().map(|e| e.index).collect() };
                    self.edits_of(st.rev).for_each(|edit| edit.apply(&mut order, |&i| i));
                    order
                });
                let index_at = |k: usize| match &edited {
                    Some(order) => order.get(k).copied(),
                    None if whole => self.pages.get(k)?.as_ref().map(|e| e.index),
                    None => st.entries.get(k).map(|e| e.index),
                };
                let len = edited.as_ref().map_or(if whole { self.pages.len() } else { st.entries.len() }, Vec::len);
                let at = (0..len).find(|&k| index_at(k) == st.index && st.index.is_some()).map(|k| k as u32);
                let (next, previous) = skips(at, len as u32, self.len_shown(st), st.repeat);
                let current = at.map(|k| if whole { k } else { st.entries[k as usize].turn });
                // A no-op at either end must not cancel an earlier move still in flight.
                if st.repeat == nori_player::playlist::REPEAT_OFF {
                    let boundary = if matches!(op, Op::Next) { self.len_shown(st).checked_sub(1) } else { Some(0) };
                    if current.is_some() && current == boundary {
                        return;
                    }
                }
                let turn = if matches!(op, Op::Next) { next } else { previous };
                place(turn.and_then(|k| index_at(k as usize)))
            }
            Op::Jump { index, .. } => place(Some(index)),
            Op::Shuffle { on } => Change::Shuffle(on),
            Op::Repeat { mode } => Change::Repeat(mode),
            Op::QueueMode { ref name, ref value } => Change::Mode { auto_mix: name == "autoMix", value: value.clone() },
            Op::Volume { percent } => Change::Volume(percent),
            Op::Star { ref id, on, ref source } => Change::Star { key: crate::ItemKey { source: source.clone(), id: id.clone() }, on },
            Op::Move { .. } | Op::Remove { .. } => return self.lay_edit(id, op, Some(here + FORESEEN_US)),
            _ => return,
        };
        self.put(&change);
        self.foreseen.push(Foreseen { id, until: Some(here + FORESEEN_US), change });
    }

    /// How long the queue of `st` is without the songs this device took out.
    fn len_shown(&self, st: &DeviceState) -> u32 {
        st.len.saturating_sub(self.edits_of(st.rev).filter(|edit| edit.to.is_none()).count() as u32)
    }

    fn skip_uncertain(&self) -> bool {
        self.foreseen.iter().rev().find_map(|f| match f.change {
            Change::Place { index, restart, .. } => Some(index.is_none() || restart.is_some()),
            _ => None,
        }).unwrap_or(false)
    }

    fn view(&mut self, name: String, kind: DeviceKind, refused: Option<Refusal>) -> Option<(Mirror, MirrorRows)> {
        let (rows, rows_rev, rev) = self.rows_shown();
        let st = self.shown.as_ref()?;
        let at = if rev == st.rev {
            rows.iter().position(|r| Some(r.index) == st.index)
        } else {
            // A held move can put another copy at the reported turn. Prefer the entry heard,
            // keeping the nearest copy as a fallback for older players and replaced entries.
            st.entries.iter().chain(self.pages.iter().flatten()).find(|e| Some(e.index) == st.index).and_then(|now| {
                rows.iter().enumerate()
                    .filter(|(_, r)| r.song.id == now.id && r.song.source == now.source)
                    .min_by_key(|(k, r)| (r.sequence != now.sequence, k.abs_diff(now.turn as usize)))
                    .map(|(k, _)| k)
            })
        };
        let at = at.map(|p| p as u32);
        let len = self.len_shown(st);
        let (next, previous) = skips(at, rows.len() as u32, len, st.repeat);
        let duration = at.and_then(|a| rows.get(a as usize)).map_or(0, |r| r.song.duration);
        let mirror = Mirror {
            id: self.id.clone(),
            name,
            kind,
            at,
            next,
            previous,
            rows: Vec::new(),
            rows_rev,
            page: st.page.clone(),
            len,
            rev,
            playing: st.playing,
            buffering: st.buffering,

            mixing: st.mixing,
            mix_in_ms: st.mix_in_ms,
            mix_out: st.mix_out,
            position_ms: st.position_ms,
            duration,
            rate: nori_remote::display_rate(st) * self.clock_rate(),
            fade_us: (f64::from(st.fade_us) / self.clock_rate()).round() as u32,
            at_us: self.shown_at(),
            shuffle: st.shuffle,
            repeat: st.repeat,
            modes: st.modes.clone(),
            previous_queue: st.previous.clone(),
            volume: st.volume,
            refused,
        };
        Some((mirror, rows))
    }
}

/// Whether `a` and `b` are the same song.
fn same_song(a: &Entry, b: &Entry) -> bool {
    a.id == b.id && a.source == b.source
}

/// Within one player instance, only two unnumbered rows can match by song alone.
fn same_entry(a: &Entry, b: &Entry) -> bool {
    a.sequence == b.sequence && same_song(a, b)
}

/// A queue's pages after this device alone took out the song at list index `index`: `rows` are the others as
/// they were before. None when `state`'s part of the queue says something else happened there too.
fn without(rows: &[Entry], index: u32, state: &DeviceState) -> Option<Vec<Option<Entry>>> {
    if rows.len() != state.len as usize {
        return None;
    }
    let shifted = |(turn, e): (usize, &Entry)| Some(Entry { index: e.index - u32::from(e.index > index), turn: turn as u32, ..e.clone() });
    let now: Vec<Option<Entry>> = rows.iter().enumerate().map(shifted).collect();
    let same = |e: &Entry| now.get(e.turn as usize).and_then(Option::as_ref).is_some_and(|n| n.index == e.index && n.id == e.id && n.source == e.source);
    state.entries.iter().all(same).then_some(now)
}

/// How a device becomes the active one.
enum Becomes {
    /// It is followed as it is.
    Followed,
    /// Playback was handed to it.
    Handed,
    /// Playback was handed to it by command `id` as `state`, as of `at` (this device's clock): shown so
    /// until it plays that.
    HandedAs { id: u64, state: Box<DeviceState>, at: i64, by: HandedBy },
}

enum HandedBy {
    Here { rev: u64, index: u32, whole: bool },
    Device(String),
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
    /// Whether the profile's server offers providers' songs, once asked ([`Remote::jam_remote_songs_offered`]).
    providers: providers::Providers,
    /// The app asked to look for the account's playing device ([`Remote::discover_active`]).
    looks_for_active: bool,
    /// What plugins here can cast to.
    outputs: Vec<CastOutput>,
    serving: bool,
    watching: bool,
    /// The poller of a LAN jam's host's door this guest runs, by its id: each runs while it is the one.
    door_poller: Option<u64>,
    since: Option<u64>,
    you: String,
    /// The jam this guest is in: its host, as one room with the host's state.
    rooms: Vec<Room>,
    /// The jam on the sync server this device hosts or is a guest in.
    room_jam: Option<RoomJam>,
    /// The jam this device hosted when its app last went, until its room says whether it still runs.
    returning: Option<kept_jam::Returning>,
    /// The songs of the host's queue this guest could not get, by id.
    unplayable: std::collections::HashSet<String>,
    /// My devices that serve, as the group's room told them.
    group: Vec<Member>,
    /// The group id of each device heard in the group's room, by its remote's id: where to say what
    /// is for it.
    routes: HashMap<String, String>,
    /// Playback sequence sent at introduction, until this peer says which remote is open.
    introduced: HashMap<String, u64>,
    /// The devices of `group` out of reach for the moment, each with when it stops being listed, on
    /// this device's clock ([`AWAY_US`]).
    away: HashMap<String, i64>,
    /// A task lets the devices away go as their time ends, and finds the silent ([`Remote::end_away`]).
    ending_away: bool,
    /// This device's commands through the group's room that no answer came for yet. One is said again
    /// when its device is heard in the room again, until its foresight would end: the device takes a
    /// command it already has only once ([`Inner::taken`]).
    unanswered: Vec<Unanswered>,
    /// The latest instance of each device's remote heard in the group's room.
    instances: HashMap<String, u64>,
    /// When each other member's state last changed here, on this device's clock.
    received: HashMap<String, i64>,
    /// When each other device was last heard playing, on this device's clock.
    heard_playing: HashMap<String, i64>,
    /// When music last played here, on this device's clock.
    played_last: Option<i64>,
    peers: Vec<Peer>,
    host: HostJam,
    playing: Playing,
    /// When `playing` was said, on this device's clock: its position runs on from then.
    playing_at: Option<i64>,
    /// The device this one last handed its playback to, until it plays again or a queue is sent here.
    handed_to: Option<String>,
    /// The queue a device asked for, as it was sent, until it says it came.
    handed: Option<Handed>,
    /// The device that last handed its playback here, with its state (instance, seq) then: in that state
    /// or an older one it played before the hand-off, and is not found as the active device.
    handed_by: Option<(String, (Option<u64>, u64))>,
    /// A queue handed here went to the player, which had the session's queue at this rev: the device it
    /// came from shows until the player has it.
    handed_at_rev: Option<u64>,
    /// The replacement command and the queue revision before the player took it.
    received_queue: Option<(Obeyed, u64)>,
    /// The last command carried out from each controller, as published states say it.
    obeyed: Vec<Obeyed>,
    /// When a command was last heard through a sync server, and the last one after a silence, Unix ms
    /// ([`Remote::outlived`]).
    commanded: i64,
    woken: i64,
    /// How far behind this one each controller's wall clock stood at its last command, in ms: the way
    /// here is in it, and so is a clock that is wrong.
    behind: HashMap<String, i64>,
    /// The latest commands taken, by sender and id: one sent again (its door's answer lost, then sent
    /// through the group's room) is answered without being carried out twice.
    taken: VecDeque<(Obeyed, Outcome)>,
    active: Active,
    /// The devices disconnected from this one.
    apart: apart::Aparts,
    /// The queue of the device last mirrored, which went without the playback coming here.
    kept: Option<KeptQueue>,
    /// A task lets the mirrored device's foresights go as they end ([`Remote::end_foresight`]).
    ending_foresight: bool,
    /// This device's queue as devices mirroring it last read it, oldest first.
    orders: VecDeque<edits::Order>,
    /// Bumped to end the running time keeper (each runs while its generation is current).
    timing: u64,
    /// This device's state as last published, and when.
    published: Option<(DeviceState, i64)>,
    /// A jam's room has not heard this device's state: the next one goes out though only
    /// time moved.
    unsaid: bool,
    /// The player changed with nobody to read this device's state: it is made again before it is next said
    /// ([`Remote::freshen`]).
    stale: bool,
    /// The last published state's [`DeviceState::seq`].
    seq: u64,
    /// Starts at the process's instance above 32 bits, so a restarted sender's ids are new to devices
    /// that took its earlier commands ([`Inner::taken`]).
    next_id: u64,
    refused: HashMap<String, Refusal>,
    #[cfg(not(target_arch = "wasm32"))]
    door: Option<Door>,
    /// What the platform is to announce of `door`: nothing while this device does not serve.
    announced: Option<Announcement>,
    library: Vec<String>,
    catalogs: files::Catalogs,
    file_routes: HashMap<(String, Option<String>), i64>,
    /// What shows the mirrored device here ([`Remote::sight`]).
    sight: Sight,
    /// [`Remote::stop`] ran: nothing starts again.
    stopped: bool,
    /// How the sync server's clock stands to this one's, as learned in the jam's room.
    server_clock: ClockSync,
    /// The LAN host's clock, shared by the visible playhead and the audio follower.
    host_clock: ClockSync,
    guest: GuestJam,
    /// The host's device whose music is on its way to another of theirs, and since when: paused on the one and
    /// not yet playing on the other, which is no pause of the jam's.
    passing: Option<(String, i64)>,
    /// The name of the host of the jam this guest is in, as last seen.
    jam_host: Option<String>,
    /// Who waits for this guest to decide while it is an admin, as last told.
    heard: jam_note::Heard,
    /// Of who and what waits for this device to decide, those its screen listed ([`Remote::jam_seen`]).
    listed: Vec<JamCall>,
    /// The first of [`JamView::asked`] and since when: it keeps its place until it is answered or gone.
    asking: Option<(JamCall, i64)>,
    /// A device asked to open this profile, and what waits for it to be here.
    switching: Option<Switching>,
    /// What this jam guest changed in the host's queue, until that says so, oldest first.
    jam_edits: Vec<JamEdit>,
}

/// A command waiting for its answer.
struct Unanswered {
    /// The device it is for, by its remote's id.
    to: String,
    id: u64,
    outgoing: Outgoing,
    /// When it is given up with its device in reach, on this device's clock. A device away keeps it
    /// until it is back or goes ([`Inner::away`]).
    until: i64,
}

/// A device of the group asked to open this profile first ([`Remote::pick`], [`Remote::hand_over`]).
struct Switching {
    /// Its remote's id.
    id: String,
    then: AfterSwitch,
    /// When it was asked, on this device's clock.
    at: i64,
}

/// What waits for a device to open this profile.
enum AfterSwitch {
    Pick { cast: bool },
    Hand,
}

/// The jam this device hosts.
#[derive(Default)]
enum HostJam {
    #[default]
    None,
    Hosting(Box<Hosted>),
}

/// Where this guest stands in the jam it is in.
#[derive(Default)]
enum GuestJam {
    /// It shows the jam.
    #[default]
    Watching,
    /// Watching after a local pause. No follower or clock until the guest rejoins.
    Paused,
    /// It plays the host's music too; `refused`: the host's songs were refused here, fresh too
    /// ([`Listening::Refused`]), until listening is asked for again.
    Listening { listen: Box<Listen>, refused: bool },
    /// Its jam ended or was left: its host is asked nothing more.
    Over,
}

impl GuestJam {
    fn listen(&self) -> Option<&Listen> {
        match self {
            GuestJam::Listening { listen, .. } => Some(&**listen),
            _ => None,
        }
    }

    fn listen_mut(&mut self) -> Option<&mut Listen> {
        match self {
            GuestJam::Listening { listen, .. } => Some(&mut **listen),
            _ => None,
        }
    }

    /// Listens along no more; a jam over stays over.
    fn watch(&mut self) {
        if let GuestJam::Listening { .. } = self {
            *self = GuestJam::Watching;
        }
    }
}

impl Peer {
    fn base(&self) -> String {
        self.bases[0].clone()
    }
}

fn playback_version(m: &Member) -> Option<(Option<u64>, u64)> {
    m.state.as_ref().map(|s| (s.instance, s.seq))
}

impl Inner {
    fn hosted(&self) -> Option<&Hosted> {
        match &self.host {
            HostJam::Hosting(h) => Some(&**h),
            _ => None,
        }
    }

    fn hosted_mut(&mut self) -> Option<&mut Hosted> {
        match &mut self.host {
            HostJam::Hosting(h) => Some(&mut **h),
            _ => None,
        }
    }

    /// Whether `s`, device `id`'s state, was said before it handed its playback to `me`, or since without
    /// playing again.
    fn before_handing_here(&self, me: &str, id: &str, s: &DeviceState) -> bool {
        s.handed_to.as_deref() == Some(me) || self.handed_by.as_ref().is_some_and(|(by, at)| by == id && (s.instance, s.seq) <= *at)
    }

    fn mirroring(&self) -> bool {
        self.active.mirror().is_some_and(|m| m.shown.is_some() && self.member(&m.id).is_some())
    }

    fn browsing(&self) -> bool {
        self.watching || self.active.discovering() || (self.serving && self.sight == Sight::Screen && !self.stopped)
    }

    /// Whether this LAN jam guest polls its host's door: until its jam is over.
    fn wants_door(&self, lan_guest: bool) -> bool {
        lan_guest && !matches!(self.guest, GuestJam::Over)
    }

    /// Whether the mirrored device is followed: while something here shows it, or it plays and this
    /// device serves (its media session may show it again at any moment; on a phone, its playback service).
    fn follows_mirror(&self) -> bool {
        self.active.mirror().is_some_and(|m| self.sight != Sight::Nothing || (m.playing() && self.serving))
    }

    /// Whether the door of nearby device `id` is followed: every one while a picker is open, else only
    /// the one mirrored. A search passes over a device disconnected from this one: each held poll would wake
    /// a phone that plays with its screen off.
    fn follows_peer(&self, id: &str) -> bool {
        self.watching || self.active.discovering() && !self.apart.has(id) || self.active.taking().is_some_and(|t| t.from == id) || (self.follows_mirror() && self.active.mirror().is_some_and(|m| m.id == id))
    }

    /// Ends the door poller; its held poll is given up once [`Remote::cancel`] is notified.
    fn end_door_poll(&mut self) {
        self.door_poller = None;
    }

    /// Ends the nearby doors' pollers as their polls end.
    fn end_peer_polls(&mut self) {
        for p in &mut self.peers {
            p.poller = None;
        }
    }

    /// Device `id` as it is mirrored from now on, with its queue from before if it went by itself.
    fn mirror_of(&mut self, id: String, now: i64) -> Mirrored {
        let kept = self.kept.take().filter(|k| k.id == id);
        Mirrored { kept, ..Mirrored::new(id, now) }
    }

    /// An explicit refusal leaves the queue at its source. A missing reply
    /// alone doesn't tell us that: the other player could already be running.
    /// Returns whether our own player needs to resume.
    fn refused_transfer(&mut self, now: i64, session: &crate::queue::Session) -> Option<bool> {
        let m = self.active.mirror()?;
        let first = m.foreseen.first()?;
        let Change::Handed { by, refused: true, state, .. } = &first.change else { return None };
        let previous = by.clone();
        let here = previous.is_none() && self.handed_to.as_ref() == Some(&m.id);
        let resume = here && !self.stopped && state.playing && m.playing();
        if here {
            session.reclaim_listen(first.id);
            self.handed_to = None;
        }
        let mirror = previous.map(|id| self.mirror_of(id, now));
        self.active.set_mirror(mirror);
        Some(resume)
    }

    /// The mirrored device went by itself: its queue is kept.
    fn mirror_went(&mut self) {
        self.kept = match std::mem::take(&mut self.active) {
            Active::There(m) => m.let_go(),
            Active::Taking(m, t) => {
                self.active = Active::Awaiting(t);
                m.let_go()
            }
            other => {
                self.active = other;
                return;
            }
        };
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Device `id`'s last state and when it arrived; a nearby device's door says it first.
    fn state_of(&self, id: &str) -> Option<(&DeviceState, Option<i64>)> {
        let (m, received) = self.heard_of(id)?;
        m.state.as_ref().map(|s| (s, received))
    }

    /// Device `id` as last heard, with when its state last changed here: at its door or in the group's
    /// room, whichever said the newer state (the door when they say the same).
    fn heard_of(&self, id: &str) -> Option<(&Member, Option<i64>)> {
        let at_door = self.peers.iter().find(|p| p.member.id == id).map(|p| (&p.member, Some(p.received)));
        let in_group = self.group.iter().find(|m| m.id == id).map(|m| (m, self.received.get(id).copied()));
        match (at_door, in_group) {
            (Some(door), Some(group)) if playback_version(group.0) > playback_version(door.0) => Some(group),
            (door @ Some(_), _) => door,
            (None, group) => group,
        }
    }

    /// How far ahead the player is: by quick direct exchanges with its door, whose error is a few
    /// milliseconds, else by the shared clock, each of whose two readings crossed the internet.
    fn player_clock(&self, id: &str, state: &DeviceState, clock: Option<i64>, now: i64) -> Option<PlayerClock> {
        let door = self.peers.iter().find(|p| p.member.id == id).map(|p| &p.clock);
        let (ahead, rate) = door.filter(|d| d.quick()).and_then(|d| d.offset_and_rate_at(now))
            .or_else(|| state.sync_us.zip(clock).map(|(there, here)| (here - there, 1.0)))
            .or_else(|| door?.offset_and_rate_at(now))?;
        Some(PlayerClock { here: now, there: now.saturating_add(ahead), rate })
    }

    /// The group devices with this profile open that do not hear this device on the network: its state
    /// goes to them through the sync server. A device that polls its door hears it there; one whose door
    /// this device reaches may not reach this one's.
    fn out_of_reach(&self) -> Far {
        #[cfg(not(target_arch = "wasm32"))]
        let polling = self.door.as_ref().map(Door::polling).unwrap_or_default();
        #[cfg(target_arch = "wasm32")]
        let polling: Vec<String> = Vec::new();
        let near = |id: &String| polling.contains(id);
        let all: std::collections::BTreeSet<&String> = self.routes.values().collect();
        let far: std::collections::BTreeSet<&String> = self.routes.iter().filter(|(id, _)| !near(id)).map(|(_, device)| device).collect();
        if !far.is_empty() && far.len() == all.len() {
            Far::All
        } else {
            Far::Some(far.into_iter().cloned().collect())
        }
    }

    /// Whether what device `id`'s remote `instance` said in the group's room is older than what a
    /// later remote of the device said; it then counts as the latest heard.
    fn older(&mut self, id: &str, instance: Option<u64>) -> bool {
        let Some(instance) = instance else { return false };
        let latest = self.instances.entry(id.to_string()).or_insert(instance);
        if instance < *latest {
            return true;
        }
        *latest = instance;
        false
    }

    /// Where to reach device `id` through the sync server: its group id.
    fn route(&self, id: &str) -> Option<String> {
        self.routes.get(id).cloned()
    }

    /// Keeps the devices of `gone` listed as last heard until [`AWAY_US`] from `now`, unreachable.
    fn set_away(&mut self, gone: impl IntoIterator<Item = String>, now: i64) {
        for id in gone {
            self.away.entry(id).or_insert(now + AWAY_US);
        }
        self.hold_foreseen();
    }

    /// Forgets device `id` for good, as when it said it is gone.
    fn forget_far(&mut self, id: &str) {
        self.group.retain(|m| m.id != id);
        self.away.remove(id);
        self.unanswered.retain(|u| u.to != id);
    }

    fn expire_switch(&mut self, now: i64) -> bool {
        let Some(s) = self.switching.take_if(|s| now - s.at >= SWITCH_WAIT_US) else { return false };
        self.refused.insert(s.id, Refusal::Unknown);
        true
    }

    /// Keeps command `id` for device `to`, which goes by `link`, to say again if it goes through the
    /// group's room, where no answer means it may never have arrived, or waits for a device away.
    /// A door answers or fails by itself. Whether it was kept: the user waits for that connection.
    fn keep_unanswered(&mut self, to: &str, id: u64, link: Option<&Link>, op: &Op, jam: Option<&str>, now: i64) -> bool {
        let far = matches!(link, Some(Link::Group(_))) || link.is_none() && self.away.contains_key(to);
        if far {
            self.give_up(now);
            if self.unanswered.len() == UNANSWERED_KEPT {
                self.unanswered.remove(0);
            }
            let outgoing = Outgoing { to: Some(to.to_string()), body: Some(Body::Command { id, jam: jam.map(str::to_owned), op: Box::new(op.clone()) }), ..Default::default() };
            self.unanswered.push(Unanswered { to: to.to_string(), id, outgoing, until: now + FORESEEN_US });
            self.hold_foreseen();
        }
        far
    }

    fn answered(&mut self, from: &str, id: u64) {
        self.unanswered.retain(|u| u.id != id || u.to != from);
        self.handed.take_if(|h| h.command == id && h.to == from);
    }

    /// When the next device away goes, or the next command is given up.
    fn next_away(&self) -> Option<i64> {
        let asked = self.unanswered.iter().filter(|u| !self.away.contains_key(&u.to)).map(|u| u.until);
        self.away.values().copied().chain(asked).min()
    }

    /// The devices in reach (group ids) that answered no command in time, which is given up. They may
    /// sleep with their connection open, which a sync server need not notice. A door they had did not
    /// take the command either, and is let go.
    fn silent(&mut self, now: i64) -> Vec<String> {
        let ids: HashSet<String> = self.unanswered.iter().filter(|u| u.until <= now && !self.away.contains_key(&u.to)).map(|u| u.to.clone()).collect();
        self.give_up(now);
        if !ids.is_empty() {
            self.retain_peers(|p| !ids.contains(&p.member.id));
        }
        ids.iter().filter_map(|id| self.routes.get(id).cloned()).collect()
    }

    /// Drops the commands given up at `now`: unanswered in time by a device in reach.
    fn give_up(&mut self, now: i64) {
        let away = &self.away;
        self.unanswered.retain(|u| u.until > now || away.contains_key(&u.to));
    }

    /// While the mirrored device is away, the commands waiting for it show as foreseen for as long as
    /// it stays listed: what they come to is known once it is back, or gone.
    fn hold_foreseen(&mut self) {
        let Some(m) = self.active.mirror_mut() else { return };
        let Some(listed) = self.away.get(&m.id).copied() else { return };
        for f in m.foreseen.iter_mut().filter(|f| self.unanswered.iter().any(|u| u.id == f.id && u.to == m.id)) {
            f.until = f.until.map(|until| until.max(listed));
        }
    }

    /// The commands for device `id` still waiting for an answer at `now`, to say again now that it is
    /// heard: each shows as foreseen until its answer has had the time to come.
    fn again(&mut self, id: &str, now: i64) -> Vec<Outgoing> {
        self.give_up(now);
        let again: Vec<&mut Unanswered> = self.unanswered.iter_mut().filter(|u| u.to == id).collect();
        if let Some(m) = self.active.mirror_mut().filter(|m| m.id == id) {
            for f in m.foreseen.iter_mut().filter(|f| again.iter().any(|u| u.id == f.id)) {
                f.until = f.until.map(|_| now + BACK_US);
            }
        }
        again.into_iter().map(|u| {
            u.until = now + BACK_US;
            u.outgoing.clone()
        }).collect()
    }

    /// How a send to device `id` goes: through its door when it is near, the group's room otherwise;
    /// None when neither reaches it. A door is sent to once it answered a poll: its answer to a command
    /// waits there for the next poll, and the first poll takes none, it only learns where the door's
    /// events stand. A queue asked for before that would be handed over and never arrive.
    fn link_to(&self, id: &str) -> Option<Link> {
        match self.peers.iter().find(|p| p.member.id == id && p.since.is_some()) {
            Some(p) => Some(Link::Lan { base: p.base(), then: self.route(id) }),
            None => self.route(id).map(Link::Group),
        }
    }

    /// A device with a held poll gets updates through the door alone. Keep the latest one
    /// if the door goes away while the device is still in the group.
    fn retain_peers(&mut self, keep: impl Fn(&Peer) -> bool) {
        self.peers.retain_mut(|p| {
            if keep(p) {
                return true;
            }
            if let Some(m) = self.group.iter_mut().find(|m| m.id == p.member.id) {
                if playback_version(&p.member) > playback_version(m) {
                    m.state = p.member.state.take();
                    self.received.insert(m.id.clone(), p.received);
                }
            }
            false
        });
    }

    /// Lets go of the doors mDNS said went that nothing follows.
    fn forget_lost(&mut self) {
        let gone: Vec<String> = self.peers.iter().filter(|p| p.lost && !self.follows_peer(&p.member.id)).map(|p| p.service.clone()).collect();
        self.retain_peers(|p| !gone.contains(&p.service));
    }

    /// Whether device `id` is still there to be followed, as [`Remote::devices`] lists it: heard from nearby,
    /// or in the group's room.
    fn listed(&self, id: &str) -> bool {
        self.peers.iter().map(|p| &p.member).chain(&self.group).any(|m| m.id == id && m.state.is_some())
    }

    /// What device `id` last said of being disconnected from this one, `me`.
    fn said_apart(&self, id: &str, me: &str) -> Option<Apart> {
        self.state_of(id)?.0.apart.iter().find(|a| a.id == me).cloned()
    }

    /// Whether device `id`, mirrored here, can be left playing: not while a jam or a queue is on its way
    /// between the two.
    fn can_leave(&self, id: &str, now: i64) -> bool {
        let handing = self.active.mirror().and_then(|m| m.pending_cast.as_ref()).is_some_and(|p| now < p.until);
        !handing && !self.jams() && !self.hosts_jam(id) && self.active.taking().is_none() && self.handed_at_rev.is_none()
    }

    /// What device `id`'s page offers.
    fn page_of(&self, id: &str, now: i64) -> Option<DevicePage> {
        match self.active.mirror().is_some_and(|m| m.id == id) {
            true => self.can_leave(id, now).then_some(DevicePage::Disconnect),
            false => (self.plays(id) && !self.jams() && !self.hosts_jam(id)).then_some(DevicePage::Connect),
        }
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
        self.heard_of(id).map(|(m, _)| m)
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

    /// The id of the host of the jam this guest is in, once its state was heard.
    fn jam_host_id(&self) -> Option<String> {
        Some(self.joined()?.1?.id.clone())
    }

    fn jam_room(&self) -> Option<&str> {
        self.hosted().map(|h| h.jam.room.as_str())
    }

    /// The jam this device is a guest in, and its host.
    /// The device whose playback this one shows, and its state: the account's active device mirrored here,
    /// else the host of the jam joined.
    fn followed(&self) -> Option<(&str, &DeviceState)> {
        if let Some(m) = self.active.mirror() {
            return self.state_of(&m.id).map(|(st, _)| (m.id.as_str(), st));
        }
        let host = self.hosted().is_none().then(|| self.joined()).flatten()?.1?;
        Some((host.id.as_str(), host.state.as_ref()?))
    }

    fn joined(&self) -> Option<(&Room, Option<&Member>)> {
        let room = self.rooms.iter().find(|r| r.jam && Some(r.room.as_str()) != self.jam_room())?;
        Some((room, room.members.iter().find(|m| m.state.as_ref().is_some_and(|s| s.jam.is_some()))))
    }

    /// Whether the music of the jam this guest is in goes on: it plays, or is on its way to another of the
    /// host's devices.
    fn jam_plays(&self, now: i64) -> bool {
        let plays = || Some(self.joined()?.1?.state.as_ref()?.playing);
        self.passing.as_ref().is_some_and(|(_, at)| now - at < MOVES_US) || plays().unwrap_or(false)
    }

    /// Takes in where the jam's music is, which went on (or not) on device `was` until now. True when it
    /// has just left.
    fn passes(&mut self, was: Option<(String, bool)>, now: i64) -> bool {
        let passing = self.passing.take();
        let begins = passing.is_none();
        let host = self.joined().and_then(|(_, h)| h).and_then(|h| Some((h.id.as_str(), h.state.as_ref()?)));
        let (Some((id, st)), Some((was, true))) = (host, was) else { return false };
        let (from, at) = passing.unwrap_or((was, now));
        if !st.playing && (*id != from || st.jam.as_ref().is_some_and(|j| j.moves)) {
            self.passing = Some((from, at));
        }
        begins && self.passing.is_some()
    }

    /// The jam this guest is in, as its host last told it.
    fn joined_jam(&self) -> Option<&wire::JamState> {
        self.joined()?.1?.state.as_ref()?.jam.as_ref()
    }

    /// This jam guest waits for the host or an admin to let it in.
    fn outside(&self) -> bool {
        self.joined_jam().is_some_and(|j| j.knocking.iter().any(|m| m.id == self.you))
    }

    /// This jam guest heard its host, and is in.
    fn let_in(&self) -> bool {
        self.joined_jam().is_some() && !self.outside()
    }

    /// Whose clock is learned now: the sync server's while in a jam's room there, hosting one whose
    /// guests listen along or listening along; else a LAN jam's host's, through its door.
    fn timed(&self) -> Option<Timed> {
        if let Some(room) = &self.room_jam {
            return room.inside.then_some(Timed::Server);
        }
        let host = self.joined()?.1?;
        Some(Timed::Device { id: host.id.clone() })
    }

    /// A guest following the words needs the same time as one playing the audio.
    /// Only listening keeps the guest's clock running with the screen off.
    fn times_guest(&self) -> bool {
        self.guest.listen().is_some() || (self.sight == Sight::Screen && !matches!(self.guest, GuestJam::Over) && self.joined_jam().is_some())
    }

    fn wants_time(&self) -> bool {
        self.times_guest() || (self.hosted().is_some() && self.room_jam.as_ref().is_some_and(|r| r.has_guests))
    }

    /// A jam is hosted here or being started: it plays on this device only.
    fn jams(&self) -> bool {
        !matches!(self.host, HostJam::None)
    }

    /// Where the hosted jam is on its way to.
    fn offer(&self) -> Option<&Offer> {
        self.hosted()?.offered.as_ref()
    }

    /// Whether device `id` says it hosts a jam.
    fn hosts_jam(&self, id: &str) -> bool {
        self.state_of(id).is_some_and(|(s, _)| s.jam.is_some())
    }

    /// Whether the device the hosted jam was offered to shows that it took it. That it hosts a jam says
    /// nothing: it may be another, and anyone on the network can write a state a door answers with.
    fn offer_taken(&self) -> bool {
        let shown = |o: &Offer| self.state_of(&o.to)?.0.jam.as_ref()?.desk.as_ref()?.taken.as_ref().map(|t| *t == o.receipt);
        self.offer().and_then(shown).unwrap_or(false)
    }

    /// When the hosted jam's offer lapses: at once when the other device refused it or is not shown here any
    /// more. None once that one took the jam: then only its word in the jam's room is waited for.
    fn offer_until(&self) -> Option<i64> {
        let o = self.offer()?;
        if o.refused || (o.followed && self.active.mirror().is_none_or(|m| m.id != o.to)) {
            return Some(i64::MIN);
        }
        (!self.offer_taken()).then_some(o.until)
    }

    fn offer_lapsed(&self, now: i64) -> bool {
        self.offer_until().is_some_and(|until| until <= now)
    }

    /// Why the jam hosted here cannot go to device `to`; `asks`: `to` asked for it and said it takes it.
    fn jam_stays(&self, to: &str, asks: bool) -> Option<Refusal> {
        let state = self.state_of(to).map(|(s, _)| s);
        if self.jam_room() == Some(LAN_JAM) {
            Some(Refusal::JamStaysHere)
        } else if !asks && !state.is_some_and(|s| s.takes_jam) {
            Some(Refusal::JamNeedsUpdate)
        } else if self.hosts_jam(to) {
            Some(Refusal::HostsAJam)
        } else {
            None
        }
    }

    /// Why the jam device `from` hosts, if it hosts one, cannot go to device `to` (None: this one).
    fn jam_stays_at(&self, from: &str, to: Option<&str>) -> Option<Refusal> {
        let host = self.state_of(from).map(|(s, _)| s)?;
        let jam = host.jam.as_ref()?;
        let takes = |id: &str| self.state_of(id).is_some_and(|(s, _)| s.takes_jam);
        if !host.takes_jam || to.is_some_and(|to| !takes(to)) {
            Some(Refusal::JamNeedsUpdate)
        } else if jam.desk.as_ref().is_some_and(|d| d.stays) {
            Some(Refusal::JamStaysHere)
        } else if to.is_some_and(|to| self.hosts_jam(to)) {
            Some(Refusal::HostsAJam)
        } else {
            None
        }
    }

    /// My other device whose jam this one acts as the host of: the one shown and controlled here, while it
    /// hosts one.
    fn hosted_there(&self) -> Option<(&str, &DeviceState, &JamState)> {
        if self.hosted().is_some() {
            return None;
        }
        let id = self.active.mirror()?.id.as_str();
        let (state, _) = self.state_of(id)?;
        Some((id, state, state.jam.as_ref()?))
    }

    /// The sender has the offer's receipt. Another controller sees the new host in its mirror.
    fn jam_arrived(&self) -> bool {
        self.offer_taken() || self.hosted_there().is_some()
    }

    fn take_cast(&mut self, now: i64, session: &crate::queue::Session) -> Option<Box<PendingCast>> {
        let mirror = self.active.mirror()?;
        let pending = mirror.pending_cast.as_ref()?;
        if now >= pending.until || self.active.taking().is_some() || self.handed_at_rev.is_some() {
            self.active.mirror_mut()?.pending_cast = None;
            return None;
        }
        let ready = match pending.wait {
            CastWait::Refused => false,
            CastWait::Jam => self.jam_arrived(),
            CastWait::Direct { previous, rev, index } => {
                let state = self.state_of(&mirror.id)?.0;
                let ours = |o: &Obeyed| o.from == pending.from && o.id == pending.command;
                match &state.received_queue {
                    Some(receipt) => ours(receipt),
                    None => pending.accepted && state.obeyed.iter().any(ours)
                        && mirror.handed_at.is_some_and(|(instance, seq)| instance == state.instance && state.seq > seq)
                        && previous.is_some_and(|before| state.rev > before)
                        && state.jam.is_none() && state.handed_to.is_none()
                        && mirror.pages_of == Some((state.rev, state.len))
                        && state.index == Some(index) && mirror.has_queue(session, rev),
                }
            }
            // The sender assigns its own command ID. Both its acceptance of this request and a
            // fresh queue from that sender must arrive, in either order.
            CastWait::Forwarded { previous } => pending.accepted && self.state_of(&mirror.id)?.0.received_queue.as_ref()
                .is_some_and(|o| o.from == pending.from && Some(o.id) != previous),
        };
        if !ready { return None }
        self.active.mirror_mut()?.pending_cast.take()
    }

    /// This device hosts a jam whose guests may listen along.
    #[cfg(not(target_arch = "wasm32"))]
    fn hosts_along(&self) -> bool {
        self.hosted().is_some_and(|h| h.along)
    }

    /// Where this guest's listening along stands.
    fn listening(&self) -> Listening {
        let host_lets = self.joined().and_then(|(_, h)| h?.state.as_ref()?.jam.as_ref()?.along.as_ref()).is_some();
        match self.guest {
            GuestJam::Watching | GuestJam::Paused | GuestJam::Over => Listening::Watching,
            GuestJam::Listening { refused: true, .. } => Listening::Refused,
            GuestJam::Listening { .. } if !host_lets => Listening::HostOff,
            GuestJam::Listening { .. } => Listening::Playing,
        }
    }

    /// This guest's player controls by its role in the jam it is in; None while hosting or in no jam.
    fn jam_controls(&self, now: i64) -> Option<JamControls> {
        if self.hosted().is_some() {
            return None;
        }
        let st = self.joined()?.1?.state.as_ref()?;
        let role = st.jam.as_ref()?.members.iter().find(|m| m.id == self.you).map_or(Role::Guest, |m| m.role);
        let listening = self.listening() == Listening::Playing;
        let controls = Controls::of(role, listening);
        let there = self.jam_plays(now) || self.guest.listen().is_some_and(|l| l.moving.is_some());
        let here = self.playing.playing;
        // Its own pause, not music still on its way or that would not come.
        let paused_here = listening && there && self.playing.held;
        // Its music on its way plays too: the button pauses it.
        let playing = !paused_here
            && match controls.play_pause {
                Reach::Jam => there,
                _ => here || listening && there,
            };
        let audio = st.jam.as_ref()?.along.as_ref().map(|_| match role {
            // Only of one listening: another can turn listening on now, and hears the host's play.
            Role::Guest if listening && !there && !st.buffering && st.index.is_some() => JamAudio::HostPaused,
            Role::Guest if paused_here => JamAudio::Paused,
            Role::Guest if matches!(self.guest, GuestJam::Paused) => JamAudio::Paused,
            _ if listening => JamAudio::Listening,
            _ => JamAudio::Muted,
        });
        Some(JamControls { controls, audio,
            asks: role == Role::Guest,
            playing, paused_here,
            waiting: listening && there && self.playing.waiting })
    }

    /// Through the server, the host's offset belongs to the reported position.
    /// Our latest exchanges tell how quickly the server's clock runs here.
    fn jam_clock(&self, st: &DeviceState, now: i64) -> Option<PlayerClock> {
        let server = st.server_us.and_then(|host| {
            let (here, rate) = self.server_clock.settled_offset_and_rate_at(now)?;
            Some((here.saturating_sub(host), rate))
        });
        let (ahead, rate) = server.or_else(|| self.host_clock.settled_offset_and_rate_at(now))?;
        Some(PlayerClock { here: now, there: now.saturating_add(ahead), rate })
    }

    /// The host's playback as this guest plays along with it; None while it should not, or the host's
    /// clock is not known yet.
    fn lead(&self, now: i64) -> Option<Lead> {
        self.guest.listen().filter(|_| self.listening() == Listening::Playing)?;
        let (_, host) = self.joined()?;
        let st = host?.state.as_ref()?;
        // A song this guest could not get is skipped here: silent until the host's next one.
        if song_at(st).is_some_and(|id| self.unplayable.contains(id)) {
            return None;
        }
        let along = st.jam.as_ref()?.along.as_ref()?;
        let clock = self.jam_clock(st, now)?;
        let at = clock.local(st.at_us?);
        let index = st.entries.iter().position(|e| Some(e.index) == st.index)?;
        let mix = along.mix.as_ref().and_then(|m| plan_of(m, &st.entries));

        let mix_place = mix.as_ref().and(along.mix.as_ref()).and_then(|m| {
            Some((
                st.entries.iter().position(|e| e.index == m.from)?,
                m.position_ms? as f64,
                m.rate? as f64,
            ))
        });
        Some(Lead {
            songs: st.entries.iter().map(Entry::song).collect(),
            index,
            ms: st.position_ms as f64,
            at_us: at,
            there_us: st.at_us?,
            clock_rate: clock.rate,
            rate: nori_remote::rate(st),
            playing: st.playing && !st.buffering,
            preparing: st.playing && st.buffering && st.rate == Some(0.0),
            fade_us: (f64::from(st.fade_us) / clock.rate).round() as u32,
            speed: along.speed,
            pitch: along.pitch,
            mix,
            mix_place,
        })
    }

    /// What to follow while the host's music moves to another of their devices: it pauses on one before the
    /// other plays, whose clock is not known at once either. What was followed runs on until that one says where
    /// it plays, for [`MOVES_US`] at most. True when such a move has just begun.
    fn through_move(&mut self, lead: Option<Lead>, now: i64) -> (Option<Lead>, bool) {
        let host = self.joined().and_then(|(_, h)| h).map(|h| (h.id.clone(), h.state.as_ref().and_then(|s| s.jam.as_ref()).is_some_and(|j| j.moves)));
        let Some(l) = self.guest.listen_mut() else { return (lead, false) };
        // Back on that one, its clock is learned anew.
        let stays = host.as_ref().is_some_and(|(id, going)| *id == l.from && !going) && (l.moving.is_none() || lead.is_some());
        let runs = l.given.as_ref().is_some_and(|g| g.playing);
        let begins = l.moving.is_none();
        if stays || !runs || lead.as_ref().is_some_and(|n| n.playing) || l.moving.is_some_and(|at| now - at >= MOVES_US) {
            l.from = host.map(|(id, _)| id).unwrap_or_default();
            l.moving = None;
            return (lead, false);
        }
        l.moving.get_or_insert(now);
        (l.given.clone(), begins)
    }

    /// The host's position on the guest's clock and its pace until the next update.
    fn jam_timing(&self, host: &Member, now: i64) -> (i64, f64) {
        host.state.as_ref().and_then(|st| {
            let at = st.at_us?;
            let clock = self.jam_clock(st, now)?;
            Some((clock.local(at), clock.rate))
        }).unwrap_or_else(|| (self.received.get(&host.id).copied().unwrap_or(now), 1.0))
    }

    fn since_played_ms(&self, now_us: i64) -> f64 {
        self.playing_at.map_or(0.0, |t| (now_us - t).max(0) as f64 / 1000.0)
    }
}

/// Remote control and jams for one client. See the module.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct Remote {
    client: Arc<Client>,
    id: String,
    /// A jam guest's key, whose public half is `id`.
    guest: Option<nori_sync::JamGuest>,
    /// Keeps `id` this remote's until it stops.
    id_lock: Mutex<IdLock>,
    instance: Option<u64>,
    me: RemoteMe,
    player: Arc<dyn RemotePlayer>,
    shown: Arc<dyn RemoteShown>,
    discovery: Option<Arc<dyn Discovery>>,
    /// The device's sync, whose group room reaches my devices; None where the client has none.
    group: Option<Arc<Syncing>>,
    /// The profile this remote is for, by its id on this device.
    profile: String,
    /// What the group's room tells this remote, while attached.
    room: Mutex<Option<Arc<dyn RemoteRoom>>>,
    inner: Mutex<Inner>,
    /// This device's other profiles' files, opened for paired devices. Never locked while `inner` is.
    shelves: Mutex<shelves::Shelves>,
    /// Held through [`Remote::tell_readers`].
    telling: Mutex<()>,
    /// Held through [`Remote::announce_door`].
    announcing: Mutex<()>,
    /// Whether the platform was last told to look for doors; held through [`Remote::browse_doors`].
    browses: Mutex<bool>,
    /// Where the pollers, the time keeper and the sender run.
    tasks: Arc<dyn Tasks>,
    /// Wakes a door poller waiting to try again.
    retry: Notify,
    library_ready: Notify,
    /// Wakes the time keeper and the foresights' end when what they wait for may have changed.
    timing: Notify,
    /// Wakes the requests waiting for an answer to check they are still wanted.
    cancel: Notify,
    /// None once stopped: the sender ends with what was queued.
    out: Mutex<Option<Outbox>>,
    /// What `out` queues, kept to wait for the sender to end ([`Remote::sent`]).
    #[cfg(not(target_arch = "wasm32"))]
    sends: Arc<Sends>,
    /// The tasks [`Remote::stop`] ends; `out` closes once they have.
    running: Arc<Running>,
    /// What plays along with a jam's host here.
    follower: Mutex<Option<Arc<dyn Follower>>>,
}

/// What the group's room tells a remote.
struct GroupRoom(std::sync::Weak<Remote>);

impl RemoteRoom for GroupRoom {
    fn in_room(&self, now: InRoom) {
        if let Some(r) = self.0.upgrade() {
            r.group_room(now);
        }
    }

    fn keyed(&self) {
        if let Some(r) = self.0.upgrade() {
            r.group_keyed();
        }
    }

    fn clock_changed(&self) {
        if let Some(r) = self.0.upgrade() {
            if r.inner.lock().serving {
                r.publish();
            }
            if r.mirroring() {
                r.follow_active();
                r.shown.changed();
            }
        }
    }

    fn changed(&self, targets: LanTargets) {
        if let Some(r) = self.0.upgrade() {
            let peers = {
                let i = r.inner.lock();
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(door) = &i.door {
                    door.rename(r.my_name());
                }
                i.peers.iter().filter(|p| p.since.is_some())
                    .filter(|p| targets == LanTargets::Everyone || !i.routes.contains_key(&p.member.id))
                    .map(|p| (p.member.id.clone(), p.base())).collect::<Vec<_>>()
            };
            peers.into_iter().for_each(|(id, base)| r.sync_through(id, base));
        }
    }

    fn ready(&self, device: String) {
        if let Some(r) = self.0.upgrade() {
            r.say_here(Some(device), false);
        }
    }

    fn heard(&self, device: String, message: serde_json::Value) {
        // What a newer nori says that this one cannot read is passed over.
        if let (Some(r), Ok(said)) = (self.0.upgrade(), serde_json::from_value(message)) {
            r.group_heard(device, said);
        }
    }

    fn asked(&self, profile: String, device: String, message: serde_json::Value) {
        // Playback of other profiles passes here too: only what is asked of a library is read.
        let asks = message.get("t").and_then(|t| t.as_str()).is_some_and(|t| matches!(t, "catalogRead" | "catalogWrite"));
        if let (true, Some(r)) = (asks, self.0.upgrade()) {
            if let Ok(said) = serde_json::from_value(message) {
                r.asked(profile, device, said);
            }
        }
    }

    fn left(&self, device: String) {
        if let Some(r) = self.0.upgrade() {
            r.group_left(&device, false);
        }
    }

    fn gone(&self, device: String) {
        if let Some(r) = self.0.upgrade() {
            r.group_left(&device, true);
        }
    }

    fn elsewhere(&self) {
        if let Some(r) = self.0.upgrade() {
            r.tell_readers();
            r.shown.changed();
        }
    }
}

/// The app's key for the one id every client over an app database had before each kind of client had
/// its own: the first account client to claim an id takes it over.
const SHARED_DEVICE_ID: &str = "remoteDeviceId";

/// The lock file a remote holds for its device id while it runs (none in a browser).
#[cfg(not(target_arch = "wasm32"))]
type IdLock = Option<nori_model::locked::Locked>;
#[cfg(target_arch = "wasm32")]
type IdLock = Option<()>;

/// `kind` as the wire names it ("desktop").
fn kind_name(kind: DeviceKind) -> String {
    serde_json::to_value(kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

/// Device ids are kept in the app database, one for each copy of a kind of client running at once.
/// The id of the first copy of `kind` over `settings`' app database that no running remote holds
/// (`remoteDeviceId.desktop.0`, `.1`, ...), made the first time, and its lock. A fresh id while the
/// database is not open; the first copy's when no lock file can be made. A jam guest's id is its key's
/// public half, its private key kept beside the id's place.
fn claim_device_id(settings: &Settings, kind: DeviceKind) -> (String, IdLock, Option<nori_sync::JamGuest>) {
    let guest = |kept: Option<String>| kept.as_deref().and_then(nori_sync::JamGuest::from_text).unwrap_or_default();
    let Some(db) = settings.app_db() else {
        return match kind {
            DeviceKind::Guest => {
                let guest = guest(None);
                (guest.id(), None, Some(guest))
            }
            _ => (nori_remote::new_id(), None, None),
        };
    };
    // A browser's id was kept as a computer's before it was a kind of its own.
    let name = kind_name(if kind == DeviceKind::Browser { DeviceKind::Desktop } else { kind });
    let path = db.lock().path().filter(|p| !p.is_empty()).map(str::to_string);
    let (key, lock) = (0..)
        .map(|copy| format!("{SHARED_DEVICE_ID}.{name}.{copy}"))
        .find_map(|key| id_lock(path.as_deref(), &key).map(|lock| (key, lock)))
        .expect("a copy no remote holds");
    let kept = |key: &str, shared: bool, make: fn() -> String| {
        kept_device_id(&db.lock(), key, shared, make).inspect_err(|e| crate::alog::info(&format!("remote: could not keep the device id: {e}"))).ok()
    };
    match kind {
        DeviceKind::Guest => {
            let guest = guest(kept(&format!("{key}.key"), false, || nori_sync::JamGuest::default().text()));
            (guest.id(), lock, Some(guest))
        }
        _ => (kept(&key, true, nori_remote::new_id).unwrap_or_else(nori_remote::new_id), lock, None),
    }
}

/// The lock of id `key` next to the app database at `db`; None while another remote holds it.
#[cfg(not(target_arch = "wasm32"))]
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

/// A browser runs one copy of a client over its database.
#[cfg(target_arch = "wasm32")]
fn id_lock(_: Option<&str>, _: &str) -> Option<IdLock> {
    Some(None)
}

/// The id kept at `key`: made by `make` the first time, or the shared one taken over when `shared`
/// allows.
fn kept_device_id(c: &rusqlite::Connection, key: &str, shared: bool, make: fn() -> String) -> rusqlite::Result<String> {
    use rusqlite::OptionalExtension;
    let tx = c.unchecked_transaction()?;
    if let Some(id) = tx.query_row("SELECT value FROM app_kv WHERE key=?1 AND value<>''", [key], |r| r.get::<_, String>(0)).optional()? {
        return Ok(id);
    }
    let taken = if shared { tx.query_row("DELETE FROM app_kv WHERE key=?1 AND value<>'' RETURNING value", [SHARED_DEVICE_ID], |r| r.get::<_, String>(0)).optional()? } else { None };
    let id = taken.unwrap_or_else(make);
    tx.execute("INSERT OR REPLACE INTO app_kv(key, value) VALUES(?1, ?2)", [key, id.as_str()])?;
    tx.commit()?;
    Ok(id)
}

impl Remote {
    /// This jam guest's `press` as the control [`Remote::jam_press`] carries out. A toggle goes by what its
    /// play button shows, not by the host's playback: paused here while the jam plays on, it plays.
    pub fn jam_op(&self, press: Press) -> Option<Op> {
        let mirror = self.jam_playing()?;
        match press {
            Press::Toggle => Some(if self.jam_controls()?.playing { Op::Pause } else { Op::Play }),
            press => mirror.op(press),
        }
    }

    /// What [`crate::destination`] needs of the remote control, without building the mirror: whether this
    /// is a jam guest's profile, the mirrored device's name, and whether this device hosts a jam.
    pub(crate) fn whereabouts(&self) -> (bool, Option<String>, bool) {
        let i = self.inner.lock();
        let mirrored = i.active.mirror().filter(|m| m.shown.is_some()).and_then(|m| Some(self.listed_name(&i, &m.id, i.who(&m.id)?.0)));
        (self.me.kind == DeviceKind::Guest, mirrored, i.hosted().is_some())
    }

    /// [`Self::pick`]; `cast`: to carry a cast through it.
    fn pick_for(self: Arc<Self>, device: Option<String>, cast: bool) {
        // Repeated clicks while the other profile is opening are one choice.
        // Choosing somewhere else cancels it, including choosing this device.
        {
            let mut i = self.inner.lock();
            if i.switching.as_ref().is_some_and(|s| Some(&s.id) == device.as_ref() && self.now() - s.at < SWITCH_WAIT_US) {
                return;
            }
            i.switching = None;
        }
        if let Some(d) = device.as_deref() {
            // A jam that stays does not make the other device open this profile first.
            let stays = self.inner.lock().jam_room() == Some(LAN_JAM);
            if stays {
                return self.refused_by(d, Refusal::JamStaysHere);
            }
            // A jam hosted here moves with its queue, even to a device left playing.
            let connects = !cast && { let i = self.inner.lock(); !i.jams() && i.apart.has(d) && i.plays(d) };
            // First, for the profile it has open to find it when that opens here.
            self.choose_apart(d, false);
            if self.switch_first(d, AfterSwitch::Pick { cast }) {
                return;
            }
            // Disconnected, it plays its own: picked, that is not to be replaced.
            if connects {
                return self.connect(d.to_string());
            }
        }
        self.clone().set_discovering(false);
        // Picked here again while the queue asked for is on its way: asked anew, the device would hand
        // it over twice and its first answer be refused; cancelled, the queue left here would play.
        if device.is_none() && self.inner.lock().active.taking().is_some() {
            return;
        }
        let cancelled = self.inner.lock().active.cancel_taking();
        let (active, idle, plays, leads, hosts) = {
            let i = self.inner.lock();
            // The jam is on its way: where it plays is known in a moment.
            if i.jams() && (i.offer().is_some() || device.is_some() && i.active.mirror().is_some()) {
                return;
            }
            let m = i.active.mirror();
            let (plays, leads) = device.as_deref().map_or((false, false), |d| (i.plays(d), if cast { i.casts_its_own(d) } else { i.leads(d) }));
            (m.map(|m| m.id.clone()), m.and_then(|m| m.shown.as_ref()).is_some_and(|s| s.index.is_none()), plays, leads, i.jams())
        };
        let here = self.client.core.session.playlist(|p| p.current().is_some());
        match (active, device) {
            (None, None) => {}
            (Some(a), None) if idle && !self.inner.lock().hosts_jam(&a) => self.set_active(None, Becomes::Followed),
            (Some(a), None) => self.pull(a),
            // The jam goes with the playback, whatever plays there.
            (None, Some(d)) if hosts || here && !leads => self.clone().hand_over(d),
            (None, Some(d)) => {
                self.set_active(Some(d), Becomes::Followed);
                if self.mirroring() { self.player.stop_cast(); }
            }
            (Some(a), Some(d)) if a == d => {}
            (Some(_), Some(d)) if plays => self.set_active(Some(d), Becomes::Followed),
            (Some(a), Some(d)) => {
                let stays = self.inner.lock().jam_stays_at(&a, Some(&d));
                if let Some(why) = stays {
                    return self.refused_by(&d, why);
                }
                let id = self.next_id();
                let shown = self.inner.lock().active.mirror().and_then(|m| Some((m.shown.clone()?, m.shown_at())));
                let how = match shown {
                    Some((state, at)) => Becomes::HandedAs { id, state: Box::new(DeviceState { handed_to: None, obeyed: Vec::new(), ..state }), at, by: HandedBy::Device(a.clone()) },
                    None if cast => return self.refused_by(&d, Refusal::Stale),
                    None => Becomes::Handed,
                };
                self.set_active(Some(d.clone()), how);
                self.clone().command(id, a, Op::Transfer { to: d, listen_handoff: false, sources: Vec::new(), takes_jam: true });
                self.end_foresight();
            }
        }
        if cancelled {
            self.keep_polling();
        }
    }

    /// Keeps whether device `id` is disconnected from this one, and tells it.
    fn choose_apart(self: &Arc<Self>, id: &str, on: bool) {
        let tells = {
            let mut i = self.inner.lock();
            let theirs = i.said_apart(id, &self.id);
            let changed = i.apart.choose(id, on, theirs.as_ref());
            if changed {
                i.apart.save(&self.client.core.session.settings);
            }
            changed && (i.serving || i.hosted().is_some())
        };
        if tells {
            self.publish();
        }
    }

    /// Takes what the other devices say of being disconnected from this one.
    fn hear_apart(self: &Arc<Self>) {
        let (changed, tells, leaves) = {
            let mut i = self.inner.lock();
            // Every state heard comes through here, and nearly always none names this device.
            let names_me = |m: &&Member| m.state.as_ref().is_some_and(|s| s.apart.iter().any(|a| a.id == self.id));
            let ids: Vec<String> = i.peers.iter().map(|p| &p.member).chain(&i.group).filter(names_me).map(|m| m.id.clone()).collect();
            let mut changed = false;
            for id in ids {
                let theirs = i.said_apart(&id, &self.id);
                changed |= i.apart.heard(&id, theirs.as_ref());
            }
            if changed {
                i.apart.save(&self.client.core.session.settings);
            }
            let leaves = changed && i.active.mirror().is_some_and(|m| i.apart.has(&m.id) && i.can_leave(&m.id, self.now()));
            (changed, changed && (i.serving || i.hosted().is_some()), leaves)
        };
        if leaves {
            self.set_active(None, Becomes::Followed);
        }
        if tells {
            self.publish();
        }
        if changed {
            self.shown.changed();
        }
    }

    /// What was asked of device `id` is not done, for `why`: its row says so.
    fn refused_by(&self, id: &str, why: Refusal) {
        self.inner.lock().refused.insert(id.to_string(), why);
        self.shown.changed();
    }

    /// [`Self::played`], with the playback `read` under the remote's lock: reports from several threads
    /// apply in the order they were read, so an older one never overwrites a newer one.
    /// Platforms that report volume separately can carry the last level into the new sample.
    pub fn played_read(self: Arc<Self>, read: impl FnOnce(Option<u8>) -> Playing) {
        self.report_playback(None, read);
    }

    fn report_playback(self: Arc<Self>, sampled_at: Option<i64>, read: impl FnOnce(Option<u8>) -> Playing) {
        let (publish, started, shown, cancelled, playing, stopped, changed) = {
            let mut i = self.inner.lock();
            // The engine projects its position after acquiring its own lock.
            // Counting that wait as playback again would put every mirror ahead.
            let playing = read(i.playing.volume);
            let now = sampled_at.unwrap_or_else(|| self.now());
            let started = playing.playing && !i.playing.playing;
            let stopped = !playing.playing && i.playing.playing;
            // A guest listening along paused, played or waits for its music here: its controls say so.
            let says = |p: &Playing| (p.playing, p.held, p.waiting);
            let shown = i.guest.listen().is_some() && says(&playing) != says(&i.playing);
            if started {
                i.handed_to = None;
            }

            if playing.playing || i.playing.playing {
                i.played_last = Some(now);
            }
            let moved_here = started || (!i.playing.playing && (playing.index != i.playing.index || (playing.position_ms - i.playing.position_ms).abs() > POSITION_SLACK_MS));
            let cancelled = moved_here && i.active.cancel_taking();
            i.playing = playing;
            i.playing_at = Some(now);
            (i.serving || i.hosted().is_some(), started && i.active.mirror().is_some(), shown, cancelled, playing.playing, stopped, started || stopped)
        };
        if changed { self.tell_playing(); }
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
        if cancelled {
            self.keep_polling();
        }
        if shown {
            self.shown.changed();
        }
    }

    fn set_serving(self: &Arc<Self>, on: bool) -> bool {
        {
            let mut i = self.inner.lock();
            if i.serving == on {
                return false;
            }
            i.serving = on;
            i.unsaid = true;
            self.reopen_door(&mut i, on);
        }
        self.announce_door();
        self.browse_doors();
        true
    }

    /// Has the platform announce this device's door as it is now, or withdraw it. Read only once it is this
    /// thread's turn: read before, a change made meanwhile could reach the platform first and be undone.
    fn announce_door(&self) {
        let Some(d) = &self.discovery else { return };
        let _turn = self.announcing.lock();
        let door = self.inner.lock().announced.clone();
        d.announce(door);
    }

    /// Has the platform look for other doors, or stop, if it does not already; read in turn as
    /// [`Self::announce_door`] does.
    fn browse_doors(&self) {
        let Some(d) = &self.discovery else { return };
        let mut browses = self.browses.lock();
        // Only a door announced by the key my devices share is taken ([`Remote::lan_found`]).
        let on = self.inner.lock().browsing() && self.shared_key().is_some();
        if std::mem::replace(&mut *browses, on) != on {
            d.browse(on);
        }
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Remote {
    /// A remote whose work runs on a thread of its own (in a browser, on the page's event loop).
    /// `group`: the device's sync, through whose group room my devices are reached.
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new(client: Arc<Client>, me: RemoteMe, player: Arc<dyn RemotePlayer>, shown: Arc<dyn RemoteShown>, discovery: Option<Arc<dyn Discovery>>, group: Option<Arc<Syncing>>) -> Arc<Remote> {
        #[cfg(not(target_arch = "wasm32"))]
        let tasks = Arc::new(nori_tasks::Native::lasting("nori-remote"));
        #[cfg(target_arch = "wasm32")]
        let tasks = Arc::new(nori_tasks::Local);
        Remote::with_tasks(client, me, player, shown, discovery, group, tasks)
    }

    /// This device's id, as other devices know it.
    pub fn id(&self) -> String {
        self.id.clone()
    }

    /// This device as others list it.
    pub fn me(&self) -> RemoteMe {
        RemoteMe { name: self.my_name(), kind: self.me.kind }
    }

    /// Makes this device controllable (its playback service is up) or not.
    pub fn serve(self: Arc<Self>, on: bool) {
        if !self.set_serving(on) {
            return;
        }
        self.tell_playing();
        if on {
            self.publish();
        } else {
            self.say_here(None, false);
        }
        self.tell_readers();
        self.keep_polling();
    }

    /// A device picker or jam screen is open: other devices' states, and nearby jams, are followed while
    /// on.
    pub fn watch(self: Arc<Self>, on: bool) {
        {
            let mut i = self.inner.lock();
            if i.watching == on {
                return;
            }
            i.watching = on;
            if !i.watching && !i.active.discovering() {
                i.end_peer_polls();
            }
        }
        self.browse_doors();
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
        {
            let mut i = self.inner.lock();
            if i.sight == sight {
                return;
            }
            i.sight = sight;
        }
        if sight != Sight::Screen {
            self.clone().set_discovering(false);
        }
        self.browse_doors();
        if self.me.kind == DeviceKind::Guest && self.inner.lock().guest.listen().is_none() {
            self.retime();
        } else {
            self.timing.notify();
        }
        self.keep_polling();
    }

    /// The platform's playback changed (play, pause, seek, another song, the queue, the volume). Music
    /// starting here makes this the active device again.
    pub fn played(self: Arc<Self>, playing: Playing) {
        let now = self.now();
        self.report_playback(Some(now), |_| playing);
    }

    /// The device is on a network again: a poll that failed is asked again now, not after its wait.
    pub fn network_back(self: Arc<Self>) {
        self.inner.lock().file_routes.clear();
        if let Some(group) = &self.group {
            group.network_back();
        }
        self.retry.notify();
        if self.inner.lock().retry_jam_streams() {
            self.follow_lead();
            self.shown.changed();
        }
    }

    /// The device's volume moved by itself (its own keys), 0 to 100; None when it cannot be set.
    pub fn volume_changed(self: Arc<Self>, volume: Option<u8>) {
        let publish = {
            let mut i = self.inner.lock();
            if i.playing.volume == volume {
                return;
            }
            i.playing.volume = volume;
            i.serving || i.hosted().is_some()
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
            i.serving || i.hosted().is_some()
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

    /// Moves playback to the speaker once the device reaching it owns the music.
    pub fn cast_on(self: Arc<Self>, output: ReachedOutput) {
        self.clone().pick_for(Some(output.device.clone()), true);
        {
            let mut i = self.inner.lock();
            let Some(mirror) = i.active.mirror_mut().filter(|m| m.id == output.device) else { return };
            mirror.pending_cast.take_if(|p| self.now() >= p.until);
            if let Some(pending) = &mut mirror.pending_cast {
                pending.output = Some(output.output);
                return;
            }
        }
        self.send(output.device, Op::CastTo { output: output.output });
    }

    /// The account's active device while it is another one, as this device mirrors it; None while this
    /// one is the active device.
    pub fn active(&self) -> Option<Mirror> {
        self.mirrored().map(|(m, rows)| m.with(&rows))
    }

    /// [`Remote::active`] for a reader that holds the rows numbered `rows_rev`: without them while they are
    /// the same ones.
    pub fn active_since(&self, rows_rev: u64) -> Option<Mirror> {
        self.mirrored().map(|(m, rows)| if m.rows_rev == rows_rev { m } else { m.with(&rows) })
    }

    /// Whether [`Remote::active`] has a device, without building its mirror.
    pub fn mirroring(&self) -> bool {
        self.inner.lock().mirroring()
    }

    /// Whether a mirror may stop local output. During a handoff the previous owner remains
    /// on screen until the player reports the incoming queue, even after it starts loading.
    pub fn output_elsewhere(&self) -> bool {
        self.with_output_elsewhere(|elsewhere| elsewhere)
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

    /// My other devices with this profile open, nearby ones first, then those with another open.
    pub fn devices(&self) -> Vec<RemoteDevice> {
        let elsewhere = self.elsewhere();
        let clock = self.sync_clock();
        let now = self.now();
        let i = self.inner.lock();
        let active = i.active.mirror().map(|m| m.id.as_str());
        let song = |m: &Member| m.state.as_ref().filter(|s| s.playing || active == Some(m.id.as_str())).and_then(|s| s.entries.iter().find(|e| Some(e.index) == s.index).cloned());
        let seen = |m: &Member, age_ms: i64, nearby: bool| RemoteDevice { id: m.id.clone(), name: self.listed_name(&i, &m.id, m.name.clone()), kind: m.kind, state: m.state.clone(), now: song(m), age_ms, nearby, refused: i.refused.get(&m.id).copied(), elsewhere: false, page: i.page_of(&m.id, now) };
        let mut out: Vec<RemoteDevice> = Vec::new();
        for id in i.peers.iter().map(|p| p.member.id.as_str()).chain(i.group.iter().map(|m| m.id.as_str())) {
            let Some((m, received)) = i.heard_of(id).filter(|(m, _)| m.state.is_some() && !out.iter().any(|d| d.id == m.id)) else { continue };
            let age = m.state.as_ref().and_then(|st| Some(i.player_clock(id, st, clock, now)?.there - st.at_us?));
            out.push(seen(m, age.or_else(|| received.map(|at| now - at)).unwrap_or(0).max(0) / 1000, i.peers.iter().any(|p| p.member.id == id)));
        }
        for (device, m, _) in elsewhere {
            if !i.routes.contains_key(&m.id) && !out.iter().any(|d| d.id == m.id) {
                out.push(RemoteDevice { refused: i.refused.get(&m.id).copied(), id: m.id, name: self.group.as_ref().and_then(|g| g.name_given(&device)).unwrap_or(m.name), kind: m.kind, state: None, now: None, age_ms: 0, nearby: false, elsewhere: true, page: None });
            }
        }
        out
    }

    /// Leaves device `device`, controlled here, playing: this one has its own player again, with the queue it had
    /// before. Nothing happens when another one is controlled by now. Neither follows the other anymore, until either is connected to the other ([`Remote::connect`],
    /// [`Remote::pick`]) or takes its music. A jam goes on where it is hosted: nothing happens while there is one.
    pub fn disconnect(self: Arc<Self>, device: String) {
        let Some(id) = ({ let i = self.inner.lock(); i.active.mirror().map(|m| m.id.clone()).filter(|id| *id == device && i.can_leave(id, self.now())) }) else { return };
        self.choose_apart(&id, true);
        self.set_active(None, Becomes::Followed);
        self.end_foresight();
        self.shown.changed();
    }

    /// Controls device `device`, which goes on with what it plays; music playing here pauses. One that stopped
    /// meanwhile is left alone: picking it ([`Remote::pick`]) would send it the queue here.
    pub fn connect(self: Arc<Self>, device: String) {
        {
            let mut i = self.inner.lock();
            if i.page_of(&device, self.now()) != Some(DevicePage::Connect) || i.active.taking().is_some() {
                return;
            }
            // Another device picked before is not to take over once its profile is open.
            i.switching = None;
        }
        self.choose_apart(&device, false);
        self.clone().set_discovering(false);
        // As handing it a queue does: mirrored before the pause here can be told.
        self.set_active(Some(device), Becomes::Followed);
        self.player.apply(Op::Pause);
        self.player.stop_cast();
        self.shown.changed();
    }

    /// Sends `op` to device `device`; its answer shows in [`Remote::devices`]. Sent to the mirrored
    /// device, it shows in [`Remote::active`] at once, as it is expected to come out.
    pub fn send(self: Arc<Self>, device: String, op: Op) {
        if matches!(&op, Op::Transfer { to, .. } if to == &self.id) {
            self.pull(device);
            return;
        }
        if let Op::RestoreQueue { id } | Op::DismissQueue { id, .. } = &op {
            let mut inner = self.inner.lock();
            let Some(m) = inner.active.mirror_mut().filter(|m| m.id == device) else { return };
            // Only a device which advertised this queue understands the command. An Undo belongs
            // to the same mirror, even after the dismissed offer has disappeared from its state.
            if matches!(op, Op::DismissQueue { back: true, .. }) {
                if m.dismissed_queue != Some(*id) {
                    return;
                }
                m.dismissed_queue = None;
            } else if m.shown.as_ref().and_then(|s| s.previous.as_ref()).map(|p| p.id) != Some(*id) {
                return;
            } else if matches!(op, Op::RestoreQueue { .. }) {
                m.taken.clear();
                m.cleared = false;
                m.dismissed_queue = None;
            } else {
                m.dismissed_queue = Some(*id);
            }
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
            if m.keeps(&key) {
                drop(i);
                self.shown.changed();
                return true;
            }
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
        let device = self.inner.lock().active.mirror().filter(|m| m.starred(&key).is_some()).map(|m| m.id.clone());
        let Some(device) = device else { return false };
        self.clone().send(device, Op::Star { id: key.id.clone(), on, source: key.source.clone() });
        self.marked(vec![wire::LibraryMark { kind: crate::client::Starrable::Song, id: key.id, on, source: key.source }], MarkOrigin::LocalPress);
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
        let tag = get("tag");
        if id.is_empty() || id == self.id || self.door_tag().as_ref() != Some(&tag) {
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
            // The profile can change while the network addresses are being resolved.
            if self.door_tag().as_ref() != Some(&tag) {
                return;
            }
            // Seen again, maybe at other addresses: its poller goes on, and tries those too.
            if let Some(p) = i.peers.iter_mut().find(|p| p.tag == tag && p.service == service && p.member.id == id) {
                p.library_marks = get("marks") == "1";
                p.lost = false;
                for base in bases {
                    if !p.bases.contains(&base) {
                        p.bases.push(base);
                    }
                }
                return;
            }
            i.retain_peers(|p| p.service != service && p.member.id != id);
            let member = Member { id, name: get("name"), kind, state: None };
            i.peers.push(Peer { device: None, tag, library_marks: get("marks") == "1", service, bases, failed: 0, member, received: self.now(), clock: ClockSync::default(), since: None, poller: None, lost: false });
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

    /// Starts hosting a jam; its invite link: on the sync server, or on this device's door for a profile
    /// without a server. None when a jam is hosted already, here or on the device shown here, or this is a guest's profile.
    pub async fn jam_open(self: Arc<Self>) -> Result<Option<String>, JamError> {
        // Preserve the eager share for callers that predate on-demand sharing.
        let opened = self.clone().jam_open_with(true, false).await?;
        if opened.is_some() {
            self.start_legacy_share();
        }
        Ok(opened)
    }

    /// Commit the host's choices before the first guest can join or ask for music.
    pub async fn jam_open_with(self: Arc<Self>, along: bool, ask_first: bool) -> Result<Option<String>, JamError> {
        if self.inner.lock().hosted_there().is_some() {
            return Ok(None);
        }
        let lan_only = self.client.core.lan_only();
        match self.clone().open_room_jam(along, ask_first).await {
            #[cfg(not(target_arch = "wasm32"))]
            Err(JamError::NoSyncServer) if lan_only => self.open_lan_jam(along, ask_first),
            #[cfg(target_arch = "wasm32")]
            Err(JamError::NoSyncServer) if lan_only => Err(JamError::BrowserLan),
            opened => opened,
        }
    }

    /// Lets the jam's guests listen along (play its music on their own devices, in step with this one), or not.
    pub fn jam_along(self: Arc<Self>, on: bool) {
        self.jam_set(JamChange::Along { on });
    }

    /// Allows members to request external provider songs in the hosted room.
    pub fn jam_remote_songs(self: Arc<Self>, on: bool) {
        self.jam_set(JamChange::RemoteSongs { on });
    }

    /// Whether a jam here offers "Allow remote songs": the profile's server is octo-fiesta. Asked of the
    /// server the first time; false until it answers, then the screens are told.
    pub fn jam_remote_songs_offered(self: Arc<Self>) -> bool {
        let mut i = self.inner.lock();
        if let Some((_, _, jam)) = i.hosted_there() {
            return jam.desk.as_ref().is_some_and(|d| d.remote_songs_offered);
        }
        match i.providers {
            providers::Providers::Known(yes) => return yes,
            providers::Providers::Asking => return false,
            providers::Providers::Unasked => i.providers = providers::Providers::Asking,
        }
        drop(i);
        let r = self.clone();
        self.spawn(async move {
            let yes = r.client.runs_octo_fiesta().await;
            {
                let mut i = r.inner.lock();
                if matches!(i.providers, providers::Providers::Asking) {
                    i.providers = providers::Providers::Known(yes);
                }
            }
            // My devices showing the hosted jam are told too.
            if yes && r.inner.lock().hosted().is_some() {
                r.publish();
            }
            r.shown.changed();
        });
        false
    }

    /// Shows the hosted jam to people nearby (`on`), or stops: while shown, it is announced on the local
    /// network by this device's name and its invite, and Join a Jam lists it there.
    pub fn jam_nearby(self: Arc<Self>, on: bool) {
        self.jam_set(JamChange::Nearby { on });
    }

    /// Makes who joins the hosted jam wait until the host or an admin lets them in ("Ask me first"), or
    /// not: turned off, everyone waiting is in.
    pub fn jam_ask_first(self: Arc<Self>, on: bool) {
        self.jam_set(JamChange::AskFirst { on });
    }

    /// Changes how this host handles new requests. Guests keep sending the same request.
    pub fn jam_auto_accept(self: Arc<Self>, on: bool) {
        self.jam_set(JamChange::AutoAccept { on });
    }

    /// Whether other devices play in step with this one, or this one with another.
    pub fn in_step(&self) -> bool {
        let i = self.inner.lock();
        i.hosted().is_some_and(|h| h.along) || i.guest.listen().is_some()
    }

    /// Listens along with the jam this guest is in (plays its host's music here, in step), or only shows it.
    pub fn listen(self: Arc<Self>, on: bool) {
        {
            let mut i = self.inner.lock();
            // A media key can pause the player without disconnecting the follower.
            // Resume locally only while the button still controls this device.
            if on && i.guest.listen().is_some() && i.jam_controls(self.now()).is_some_and(|c| c.audio == Some(JamAudio::Paused)) {
                drop(i);
                self.player.apply(Op::Play);
                return;
            }
            if !on {
                if let Some(r) = &mut i.room_jam {
                    self.cancel_peer_request(r);
                    r.cancel_audio();
                    r.peers.clear();
                }
            }
            i.guest = match (&i.guest, on) {
                (GuestJam::Watching | GuestJam::Paused | GuestJam::Listening { refused: true, .. }, true) => {
                    i.retry_jam_streams();
                    GuestJam::Listening { listen: Box::default(), refused: false }
                }
                (GuestJam::Listening { refused: false, .. }, false) => GuestJam::Paused,
                (GuestJam::Listening { refused: true, .. }, false) => GuestJam::Watching,
                _ => return,
            };
        }
        self.retime();
        self.keep_polling();
        self.follow_lead();
        self.shown.changed();
    }

    /// Ends the jam this device hosts, or the one on my device shown here.
    pub fn jam_close(self: Arc<Self>) {
        self.jam_act(Op::JamEnd);
    }

    /// The host acts here or through a paired device. A guest sends the command to the host.
    pub fn jam_act(self: Arc<Self>, op: Op) {
        let session = {
            let mut i = self.inner.lock();
            if let Some((id, state, jam)) = i.hosted_there() {
                let (host, takes) = (id.to_string(), state.takes_jam);
                let session = jam.desk.as_ref().and_then(|d| d.session.clone());
                let id = i.next_id();
                drop(i);
                if !takes && matches!(op, Op::JamSet { .. } | Op::JamEnd) {
                    self.refused_by(&host, Refusal::JamNeedsUpdate);
                } else {
                    self.command_for(id, host, op, session);
                }
                return;
            }
            if let Some(host) = i.joined().and_then(|(_, host)| Some(host?.id.clone())).filter(|_| i.hosted().is_none()) {
                i.refused.remove(&host);
                drop(i);
                let id = self.next_id();
                self.to_host(host, id, op);
                return;
            }
            i.hosted().map(|h| h.jam.session.clone())
        };
        let _ = self.carry_out(&Via::Group, &self.id, self.next_id(), op, session.as_deref());
        self.shown.changed();
    }

    /// The jam this device hosts or is a guest in.
    pub fn jam_view(&self) -> Option<JamView> {
        let mut i = self.inner.lock();
        let mut view = self.jam_now(&i);
        let calls = view.as_ref().map(JamView::calls).unwrap_or_default();
        // Answered, or of a jam that is over: whoever comes again is asked about again.
        i.listed.retain(|c| calls.contains(c));
        let mut asked: Vec<JamCall> = calls.into_iter().filter(|c| !i.listed.contains(c)).collect();
        // Whoever knocks meanwhile must not come under the finger that accepts a song.
        match i.asking.as_ref().and_then(|(call, _)| asked.iter().position(|c| c == call)) {
            Some(at) => asked[..=at].rotate_right(1),
            None => i.asking = asked.first().map(|c| (c.clone(), self.now())),
        }
        if let Some(v) = &mut view {
            v.asked = asked;
        }
        view
    }

    /// Answers the first of [`JamView::asked`] where it is asked about over the screen, with the [`Op::Admit`] or
    /// [`Op::Decide`] for it. One that came up a moment ago is left: the press was for what was there before.
    pub fn jam_answer(self: Arc<Self>, op: Op) {
        let new = self.inner.lock().asking.as_ref().is_some_and(|(call, since)| call.answered_by(&op) && self.now() - since < CALL_NEW_US);
        if !new {
            self.jam_act(op);
        }
    }

    /// Everyone and everything that waits in the jam is listed on this device's screen: it is no longer
    /// asked about over it ([`JamView::asked`]).
    pub fn jam_seen(&self) {
        {
            let mut i = self.inner.lock();
            let calls = self.jam_now(&i).map(|v| v.calls()).unwrap_or_default();
            if calls.iter().all(|c| i.listed.contains(c)) {
                return;
            }
            i.listed = calls;
        }
        self.shown.changed();
    }

    /// The answer applies only to the current Jam on this device.
    pub fn jam_peer_answer(self: Arc<Self>, allow: bool) {
        self.answer_peer_prompt(allow);
    }

    /// What a start sheet can promise without making a public link or changing the library.
    pub fn jam_route(&self) -> JamRoute {
        use crate::settings::ServerKind;
        let core = &self.client.core;
        if self.guest_login().is_some() { return JamRoute::Dedicated }
        match core.kind() {
            ServerKind::Jellyfin => JamRoute::Account,
            ServerKind::Subsonic => match core.server_said.lock().server_type.to_ascii_lowercase().as_str() {
                "navidrome" => JamRoute::Playlist,
                "airsonic" | "airsonic-advanced" => JamRoute::Track,
                "" => JamRoute::Unknown,
                _ => JamRoute::Account,
            },
            ServerKind::Plugin { .. } => JamRoute::Plugin,
            _ => JamRoute::Device,
        }
    }

    /// Where starting a jam here stands, as every screen that offers it shows it.
    pub fn jam_start(&self) -> JamStart {
        let i = self.inner.lock();
        let on = self.client.core.session.settings.with_effective(|p| p.remote_control).unwrap_or(false);
        if i.jams() || i.hosted_there().is_some() {
            JamStart::Hosting
        } else if !on || self.me.kind == DeviceKind::Guest {
            JamStart::Unavailable
        } else if self.guests(None) == JamGuests::RequestsOnly && !self.can_offer_peer() {
            JamStart::Unsupported
        } else {
            JamStart::Offered
        }
    }

    /// This jam guest's player controls by its role (Spotify's Jam): what each reaches, and what the play
    /// button shows. None while hosting or in no jam.
    pub fn jam_controls(&self) -> Option<JamControls> {
        self.inner.lock().jam_controls(self.now())
    }

    /// Carries out this jam guest's player control `op` by its role: sent to the host when it reaches the
    /// jam. [`Reach::Here`]: the platform's player carries it out (a guest's pause holds its own listening,
    /// and play joins the jam again where it is). [`Reach::Nowhere`]: nothing is done.
    pub fn jam_press(self: Arc<Self>, op: Op) -> Reach {
        let (reach, to) = {
            let mut i = self.inner.lock();
            let Some(c) = i.jam_controls(self.now()) else { return Reach::Nowhere };
            let reach = match op {
                // Paused here while the jam plays on: play joins it again, whoever presses it.
                Op::Play if c.paused_here => Reach::Here,
                _ => c.controls.reach(&op),
            };
            let to = i.joined().and_then(|(_, host)| Some(host?.id.clone()));
            if let Some(host) = &to {
                i.refused.remove(host);
            }
            (reach, to)
        };
        if reach != Reach::Jam {
            return reach;
        }
        let Some(host) = to else { return Reach::Nowhere };
        self.jam_edit(host, op);
        reach
    }

    /// Ends remote control here for good: leaves the group's room, withdraws the door, ends a hosted jam, stops
    /// mirroring, and ends every task this remote started, a held poll at once. It returns at once, its
    /// device id free for the next remote; what was queued still goes ([`Remote::sent`] waits for it).
    pub fn stop(self: Arc<Self>) {
        // Gone and remote_close below withdraw the device and the open profile.
        // Telling peers it will stay as a controller first would be obsolete on arrival.
        self.set_serving(false);
        self.clone().discover_active(false);
        self.clone().watch(false);
        // On its way to another device, the jam may be hosted there already.
        let offered = self.inner.lock().offer().is_some();
        self.end_hosted(!offered);
        {
            let mut i = self.inner.lock();
            i.stopped = true;
            i.switching = None;
            i.catalogs.disconnected();
            i.active.here();
            i.kept = None;
            i.orders.clear();
            i.guest.watch();
            i.end_door_poll();
            i.end_peer_polls();
            i.timing += 1;
        }
        *self.shelves.lock() = Default::default();
        self.unfollow();
        self.leave_room(false);
        self.out(Out::Group { to: None, said: Box::new(GroupSaid::Gone { id: self.id.clone(), instance: self.instance }) });
        if let (Some(group), Some(room)) = (&self.group, self.room.lock().take()) {
            group.remote_close(&room);
        }
        self.library_ready.notify();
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
    /// next leaves the device lists at once. A browser cannot wait; its sends go on their own.
    pub fn sent(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let sent = async {
                self.running.ended().await;
                self.sends.ended().await;
            };
            self.tasks.block_on(std::pin::pin!(async {
                select(std::pin::pin!(sent), self.tasks.sleep(Duration::from_millis(SENT_WAIT_MS))).await;
            }));
        }
    }

    /// Who added each entry, keyed by its index in the displayed list.
    pub fn jam_added(&self) -> HashMap<u32, String> {
        let mut i = self.inner.lock();
        if let Some(h) = i.hosted_mut() {
            self.client.core.session.playlist(|p| h.place_requests(p));
            return h.jam.by_index.iter().flatten().map(|(&at, (_, name))| (at, name.clone())).collect();
        }
        if i.hosted_there().is_some() {
            return i.active.mirror().map(Mirrored::added).unwrap_or_default();
        }
        let listed = i.joined().and_then(|(_, host)| host?.state.as_ref());
        listed.map(|s| credits_of(s.entries.iter())).unwrap_or_default()
    }

    /// The jam this device is a guest in, as its player shows it: the host's song, its queue around it and
    /// the playhead on the host's clock when known. None while hosting or in no jam.
    pub fn jam_playing(&self) -> Option<Mirror> {
        let i = self.inner.lock();
        if i.hosted().is_some() {
            return None;
        }
        let host = i.joined()?.1?;
        let st = host.state.as_ref()?;
        let mut entries: Vec<&Entry> = st.entries.iter().collect();
        let edits = || i.jam_edits.iter().filter(|e| e.rev == st.rev).map(|e| e.edit);
        edits().for_each(|edit| edit.apply(&mut entries, |e| e.index));
        let len = st.len.saturating_sub(edits().filter(|edit| edit.to.is_none()).count() as u32);
        let at = entries.iter().position(|e| Some(e.index) == st.index).map(|p| p as u32);
        let now = self.now();
        let skip = i.jam_controls(now).is_none_or(|c| c.controls.skip != Reach::Nowhere);
        let (next, previous) = if skip { skips(at, entries.len() as u32, len, st.repeat) } else { (None, None) };
        let (at_us, clock_rate) = i.jam_timing(host, now);
        Some(Mirror {
            id: host.id.clone(),
            name: host.name.clone(),
            kind: host.kind,
            rows: entries.iter().map(|e| MirrorRow { index: e.index, sequence: e.sequence, song: e.song() }).collect(),
            rows_rev: 0,
            page: None,
            at,
            next,
            previous,
            len,
            rev: st.rev,
            playing: i.jam_plays(now),
            buffering: st.buffering,

            mixing: st.mixing,
            mix_in_ms: st.mix_in_ms,
            mix_out: st.mix_out,
            position_ms: st.position_ms,
            duration: at.and_then(|a| entries.get(a as usize)).map_or(0, |e| e.duration),
            rate: nori_remote::display_rate(st) * clock_rate,
            fade_us: (f64::from(st.fade_us) / clock_rate).round() as u32,
            at_us,
            shuffle: st.shuffle,
            repeat: st.repeat,
            modes: None,
            previous_queue: None,
            volume: None,
            refused: None,
        })
    }

    /// Leaves the jam this guest profile is in, its music stopping here at once; the app then drops the
    /// profile at once too. The host is told on the way, as far as it can be before [`Remote::stop`]
    /// gives up waiting.
    pub fn jam_leave(self: Arc<Self>) {
        if matches!(std::mem::replace(&mut self.inner.lock().guest, GuestJam::Over), GuestJam::Over) {
            return;
        }
        self.unfollow();
        if self.client.core.lan_jam.read().is_some() {
            self.out(Out::Get(self.host_url("noriRemote.leave", &[])));
        }
        self.leave_room(true);
    }
}

impl Remote {
    /// The jam as it is now, but for who was not listed on screen yet.
    fn jam_now(&self, i: &Inner) -> Option<JamView> {
        if let Some(h) = i.hosted() {
            let st = h.jam.state();
            let queue = i.published.as_ref().map(|(s, _)| DeviceState { jam: None, ..s.clone() });
            let age_ms = i.published.as_ref().map_or(0, |(_, at)| (self.now() - at) / 1000);
            let guests = if i.room_jam.as_ref().is_some_and(|r| r.relays_audio()) { JamGuests::Listen } else { self.guests(Some(h)) };
            return Some(JamView { peer_prompt: h.along && i.room_jam.as_ref().is_some_and(|r| r.peer_prompt), hosting: true, remote_songs_offered: matches!(i.providers, providers::Providers::Known(true)), auto_accept: h.jam.auto_accept, remote_songs: st.remote_songs, link: Some(h.link.clone()), you: self.id.clone(), members: st.members, pending: st.pending, queue, age_ms, refused: None, along: h.along, nearby: h.nearby, listening: Listening::Watching, ask_first: st.ask_first, knocking: st.knocking, guests, waiting: false, host_gone: false, unplayable: Vec::new(), needs_plugin: None, device: None, asked: Vec::new() });
        }
        if let Some(view) = self.jam_view_there(i) {
            return Some(view);
        }
        // A returning host has a room before it knows whether the jam still runs.
        let guest_room = i.room_jam.as_ref().is_some_and(|r| !r.hosts());
        if i.joined().is_none() && !guest_room {
            return None;
        }
        let host = i.joined().and_then(|(_, h)| h);
        let state = host.and_then(|h| h.state.clone());
        let jam = state.as_ref().and_then(|s| s.jam.clone()).unwrap_or_default();
        let now = self.now();
        Some(JamView {
            peer_prompt: i.room_jam.as_ref().is_some_and(|r| r.peer_prompt),
            device: None,
            asked: Vec::new(),
            along: jam.along.is_some(),
            remote_songs_offered: false,
            remote_songs: jam.remote_songs,
            auto_accept: false,
            listening: i.listening(),
            hosting: false,
            link: None,
            you: i.you.clone(),
            age_ms: host.map_or(0, |h| {
                let (at, rate) = i.jam_timing(h, now);
                (now.saturating_sub(at).max(0) as f64 * rate / 1000.0) as i64
            }),
            refused: host.and_then(|h| i.refused.get(&h.id).copied()),
            ask_first: jam.ask_first,
            nearby: false,
            guests: JamGuests::Listen,
            waiting: i.outside(),
            host_gone: i.room_jam.as_ref().is_some_and(|r| r.host_gone(now)),
            unplayable: i.unplayable.iter().cloned().collect(),
            needs_plugin: jam.music.as_ref().and_then(|m| m.plugin.as_ref()).filter(|p| p.streams != wire::GuestStreams::SameNetwork && !self.plugin_runs(&p.id)).map(|p| if p.name.is_empty() { p.id.clone() } else { p.name.clone() }),
            knocking: jam.knocking,
            members: jam.members,
            pending: jam.pending,
            queue: state.map(|s| DeviceState { jam: None, playing: i.jam_plays(now), ..s }),
        })
    }
}

/// What joining a jam's invite came to.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum JamJoin {
    /// A guest now: what its profile signs in with.
    Joined { pass: JamPass },
    /// The invite is to the jam this device hosts: joining would make it a guest of itself.
    Own,
    /// The jam has ended: nothing changes.
    Ended,
}

/// The app's key for the invites of the jams this device opened, newest last, one a line.
const HOSTED_INVITES: &str = "remoteHostedInvites";

/// Invites [`HOSTED_INVITES`] keeps.
const HOSTED_KEPT: usize = 16;

/// The room of a jam on its host's own door.
const LAN_JAM: &str = "lan-jam";

fn hosted_invites(settings: &Settings) -> Vec<String> {
    settings.app_value(HOSTED_INVITES).map(|v| v.lines().map(str::to_string).collect()).unwrap_or_default()
}

/// The jam `invite` is to is another device's now: opened here, it is joined.
fn forget_hosted(settings: &Settings, invite: &str) {
    let mut kept = hosted_invites(settings);
    kept.retain(|k| k != invite);
    settings.keep_app_value(HOSTED_INVITES, kept.join("\n"));
}

/// Keeps `invite` among the jams this device opened, so it is known as its own once the jam ended too.
fn remember_hosted(settings: &Settings, invite: &str) {
    let mut kept = hosted_invites(settings);
    kept.push(invite.to_string());
    let from = kept.len().saturating_sub(HOSTED_KEPT);
    let Some(db) = settings.app_db() else { return };
    // Written here rather than on the settings' writer: an invite opened at once is to read it.
    let written = db.lock().execute("INSERT OR REPLACE INTO app_kv(key, value) VALUES(?1, ?2)", rusqlite::params![HOSTED_INVITES, kept[from..].join("\n")]);
    if let Err(e) = written {
        crate::alog::info(&format!("{HOSTED_INVITES}: could not write: {e}"));
    }
}

/// What joining `link` comes to without asking the server: [`JamJoin::Own`] for the jam this device
/// (`remote`) hosts, [`JamJoin::Ended`] for another it opened; None for anyone else's.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn own_invite(settings: Arc<Settings>, remote: Option<Arc<Remote>>, link: String) -> Option<JamJoin> {
    let invite = match nori_remote::parse_invite(&link)? {
        Invite::Sync { key, .. } => key,
        Invite::Lan { invite, .. } => invite,
        Invite::Relay => return None,
    };
    if remote.is_some_and(|r| r.inner.lock().hosted().is_some_and(|h| h.jam.invite == invite)) {
        return Some(JamJoin::Own);
    }
    hosted_invites(&settings).contains(&invite).then_some(JamJoin::Ended)
}

/// Why a jam could not be opened or joined.
#[derive(Debug)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error), uniffi::export(Display))]
pub enum JamError {
    /// Sync is off in the settings: a jam meets on the sync server.
    NoSyncServer,
    InvalidInvite,
    BrowserLan,
    Local { reason: String },
    Request { error: NetError },
}

impl std::fmt::Display for JamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSyncServer => f.write_str("Jams meet on the sync server, which is off"),
            Self::InvalidInvite => f.write_str("Invalid jam invitation link"),
            Self::BrowserLan => f.write_str("Local network jams require a native client"),
            Self::Local { reason } => f.write_str(reason),
            Self::Request { error } => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for JamError {}

/// Joins the jam `link` invites to as `name`, unless it is this device's own ([`own_invite`]) or the
/// server no longer knows the invite.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub async fn jam_join(transport: Arc<dyn Transport>, settings: Arc<Settings>, remote: Option<Arc<Remote>>, link: String, name: String) -> Result<JamJoin, JamError> {
    if let Some(own) = own_invite(settings, remote.clone(), link.clone()) {
        return Ok(own);
    }
    let (servers, invite) = match nori_remote::parse_invite(&link).ok_or(JamError::InvalidInvite)? {
        // The guest's profile names the jam; its remote enters the jam's room.
        Invite::Sync { server, key, host } => {
            let server = nori_sync::sync_server(true, Some(server)).ok_or(JamError::InvalidInvite)?;
            nori_sync::JamSeal::joining(&key, &host).ok_or(JamError::InvalidInvite)?;
            let pass = JamPass { url: nori_remote::app_invite(&server, &key, &host), api_key: nori_remote::guest_key(room::GUEST), kind: crate::settings::ServerKind::Subsonic };
            return Ok(JamJoin::Joined { pass });
        }
        Invite::Lan { doors, invite } => (doors, invite),
        // octo-fiesta's relay is no longer joined.
        Invite::Relay => return Ok(JamJoin::Ended),
    };
    join_lan(transport, remote, servers, &invite, name).await
}

/// Joins the LAN jam `invite` invites to at the host's doors `servers`, as `name`.
#[cfg(not(target_arch = "wasm32"))]
async fn join_lan(transport: Arc<dyn Transport>, remote: Option<Arc<Remote>>, servers: Vec<String>, invite: &str, name: String) -> Result<JamJoin, JamError> {
    let local = invite.strip_prefix("lan-").ok_or(JamError::InvalidInvite)?;
    if !servers.iter().all(|s| nori_remote::is_home_only(s)) {
        return Err(JamError::InvalidInvite);
    }
    let nonce = lan::new_secret().map_err(|e| JamError::Local { reason: format!("Could not create the jam secret: {e}") })?;
    // The host's kind rides after the secret ([`Remote::open_lan_jam`]); the door knows the secret alone.
    let (secret, kind) = local.split_once('~').map_or((local, None), |(s, k)| (s, crate::settings::ServerKind::from_id(k)));
    let join = lan::target("noriRemote.join", &[("name".into(), name), ("nonce".into(), nonce.clone())]);
    // The host's door at each of its addresses, those on this device's networks first, until one answers.
    let doors = lan::door_order(servers.iter().filter_map(|s| s.strip_prefix("http://")?.trim_end_matches('/').parse().ok()), &own_nets());
    let mut failed = None;
    for door in doors {
        // The door checks the signature against its own clock: signed with this device's remote's, as
        // its other LAN requests are, as it is sent, so a door that failed slowly before ages nothing.
        let wall_ms = remote.as_ref().map_or_else(db::now_ms, |r| r.tasks.unix_ms());
        let target = lan::signed(secret, "GET", &join, b"", wall_ms);
        let server = format!("http://{door}");
        // A door refuses with 401 and a JSON body, which `transport::get` would take for an answer.
        match transport.get(format!("{server}{target}"), 0).await.map(|r| r.status) {
            Ok(401) => return Ok(JamJoin::Ended),
            Ok(200..=299) => {
                let key = format!("lan-{}", lan::member_secret(secret, &nonce));
                return Ok(JamJoin::Joined { pass: JamPass { url: server, api_key: nori_remote::guest_key(&key), kind: kind.unwrap_or_default() } });
            }
            Ok(status) => _ = failed.get_or_insert(NetError::Http { status }),
            Err(e) => _ = failed.get_or_insert(e.into()),
        }
    }
    Err(failed.map_or(JamError::InvalidInvite, |error| JamError::Request { error }))
}

/// A browser joins no LAN jam.
#[cfg(target_arch = "wasm32")]
async fn join_lan(_: Arc<dyn Transport>, _: Option<Arc<Remote>>, _: Vec<String>, _: &str, _: String) -> Result<JamJoin, JamError> {
    Err(JamError::BrowserLan)
}

/// What a browser is called to the other devices and in a jam, by its user agent: "Chrome (Mac)", or
/// "Browser" when it says nothing known.
pub fn browser_name(user_agent: &str) -> String {
    let named = |known: &[(&str, &'static str)]| known.iter().find(|(part, _)| user_agent.contains(part)).map(|&(_, name)| name);
    // The others name Chrome and Safari too, and Chrome names Safari.
    let browser = named(&[("Edg", "Edge"), ("OPR/", "Opera"), ("SamsungBrowser/", "Samsung Internet"), ("Firefox/", "Firefox"), ("FxiOS/", "Firefox"), ("Chrome/", "Chrome"), ("CriOS/", "Chrome"), ("Safari/", "Safari")]).unwrap_or("Browser");
    // An iPhone says "like Mac OS X", and Android says Linux.
    let system = named(&[("iPhone", "iPhone"), ("iPad", "iPad"), ("Android", "Android"), ("CrOS", "ChromeOS"), ("Macintosh", "Mac"), ("Windows", "Windows"), ("Linux", "Linux")]);
    system.map_or_else(|| browser.to_string(), |system| format!("{browser} ({system})"))
}

/// What a client calls each kind of device, for [`device_names`].
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct KindWords {
    pub phone: String,
    pub desktop: String,
    pub terminal: String,
    pub guest: String,
    pub tv: String,
    pub browser: String,
}

impl KindWords {
    fn of(&self, kind: DeviceKind) -> &str {
        match kind {
            DeviceKind::Phone => &self.phone,
            DeviceKind::Desktop => &self.desktop,
            DeviceKind::Terminal => &self.terminal,
            DeviceKind::Guest => &self.guest,
            DeviceKind::Tv => &self.tv,
            DeviceKind::Browser => &self.browser,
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
    told_apart(&devices.iter().map(|d| (d.name.as_str(), d.kind, d.id.as_str())).collect::<Vec<_>>(), &me, &words)
}

/// The group's other devices for Your devices, their names told apart as [`device_names`] does.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn group_devices(devices: Vec<nori_sync::Seen>, me: RemoteMe, words: KindWords) -> Vec<nori_sync::Seen> {
    let names = told_apart(&devices.iter().map(|d| (d.name.as_str(), d.kind, d.device.as_str())).collect::<Vec<_>>(), &me, &words);
    devices.into_iter().zip(names).map(|(d, name)| nori_sync::Seen { name, ..d }).collect()
}

/// [`device_names`] of `devices`, each a name, a kind and an id.
fn told_apart(devices: &[(&str, DeviceKind, &str)], me: &RemoteMe, words: &KindWords) -> Vec<String> {
    let all: Vec<(&str, DeviceKind)> = std::iter::once((me.name.as_str(), me.kind)).chain(devices.iter().map(|d| (d.0, d.1))).collect();
    devices
        .iter()
        .enumerate()
        .map(|(k, &(name, kind, id))| {
            let others: Vec<DeviceKind> = all.iter().enumerate().filter(|&(j, &(other, _))| j != k + 1 && other == name).map(|(_, &(_, kind))| kind).collect();
            if others.is_empty() {
                name.to_string()
            } else if !others.contains(&kind) {
                format!("{name} ({})", words.of(kind))
            } else {
                format!("{name} ({})", id.chars().take(SHORT_ID).collect::<String>())
            }
        })
        .collect()
}

/// A LAN jam's host's door's answer; None for a Subsonic error.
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
    /// Until the sender ended.
    #[cfg(not(target_arch = "wasm32"))]
    async fn ended(&self) {
        self.changed.until(|| self.queue.lock().sender == Sending::Ended).await;
    }
}

/// Queues sends; dropped, it closes the queue.
struct Outbox(Arc<Sends>);

impl Outbox {
    fn send(&self, o: Out) {
        self.0.queue.lock().waiting.push_back(o);
        self.0.changed.notify();
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        self.0.queue.lock().sender = Sending::Closed;
        self.0.changed.notify();
    }
}

/// Sends what `sends` queues one at a time, in order, until it closes. It holds no [`Remote`], so it
/// ends once the remote stops or goes.
async fn send_all(sends: Arc<Sends>, to: Outward) {
    loop {
        let changed = sends.changed.notified();
        let (next, closed) = {
            let mut q = sends.queue.lock();
            (q.waiting.pop_front(), q.sender == Sending::Closed)
        };
        match next {
            Some(o) => to.deliver(o).await,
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
#[cfg(not(target_arch = "wasm32"))]
fn route_ip() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// This device's IPv4 networks, from its interfaces that are up.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn own_nets() -> Vec<lan::Net> {
    let interfaces = if_addrs::get_if_addrs().unwrap_or_default();
    interfaces.into_iter().filter(|i| i.is_oper_up()).filter_map(|i| match i.addr {
        if_addrs::IfAddr::V4(a) => Some(lan::Net { ip: a.ip, prefix: a.prefixlen }),
        if_addrs::IfAddr::V6(_) => None,
    }).collect()
}

/// A browser sees no interfaces.
#[cfg(target_arch = "wasm32")]
pub(crate) fn own_nets() -> Vec<lan::Net> {
    Vec::new()
}

/// Each address another device may reach this one's door at ([`lan::door_addresses`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn door_ips() -> Vec<std::net::IpAddr> {
    lan::door_addresses(&own_nets(), route_ip())
}

/// `endpoint` with `params` at the door of the LAN jam this guest profile is in, signed with its member
/// key; None for any other profile.
pub(crate) fn lan_jam_url(core: &crate::Core, endpoint: &str, params: &[(String, String)], method: &str, body: &[u8]) -> Option<String> {
    let jam = core.lan_jam.read();
    let (base, secret) = jam.as_ref()?;
    Some(format!("{}{}", base.trim_end_matches('/'), lan::signed(secret, method, &lan::target(endpoint, params), body, core.lan_wall_ms())))
}

impl crate::Core {
    /// The wall clock this profile's LAN requests are signed by: its remote's ([`Tasks::unix_ms`], a
    /// test's simulated one), the system's while it has none.
    pub(crate) fn lan_wall_ms(&self) -> i64 {
        self.remote.lock().upgrade().map_or_else(db::now_ms, |r| r.tasks.unix_ms())
    }
}

fn remote_url(client: &Arc<Client>, endpoint: &str, params: &[(String, String)], method: &str, body: &[u8]) -> String {
    lan_jam_url(&client.core, endpoint, params, method, body).unwrap_or_else(|| speaker(client).core.server.read().url(endpoint, params))
}

/// The client `client`'s remote control speaks as to the account's other devices: its group's member
/// whose account it is ([`Core::remote_member`]), else itself. A jam it hosts is still its own.
fn speaker(client: &Arc<Client>) -> Arc<Client> {
    client.core.remote_member().map_or_else(|| client.clone(), |(_, member)| member)
}

/// What the sender sends with: the client, the device's sync, this device as others list it, and the
/// profile's id here.
struct Outward {
    client: Arc<Client>,
    group: Option<Arc<Syncing>>,
    me: Member,
    profile: String,
    tasks: Arc<dyn Tasks>,
}

impl Outward {
    /// Says `said` in the group's room, to `to` (a group id) or every device with this profile open;
    /// false when it cannot go.
    fn say(&self, to: Option<String>, said: &GroupSaid) -> bool {
        let Some(group) = &self.group else { return false };
        group.remote_say(&self.profile, to, said.message().expect("what is said serializes"))
    }

    /// `outgoing`'s event, said in the group's room to device `device`.
    fn say_event(&self, device: String, outgoing: &Outgoing) -> bool {
        let (Some(to), Some(body)) = (outgoing.to.clone(), outgoing.body.clone()) else { return false };
        let at = matches!(body, Body::Command { .. }).then(|| self.tasks.unix_ms());
        self.say(Some(device), &GroupSaid::Event { from: self.me.id.clone(), to, body, at })
    }

    /// Sends `o`.
    async fn deliver(&self, o: Out) {
        let client = &self.client;
        let who = who(&self.me);
        let (url, json, timeout_ms, then) = match o {
            Out::Group { to, said } => {
                self.say(to, &said);
                return;
            }
            #[cfg(not(target_arch = "wasm32"))]
            Out::Catalog { profile, to, id, page } => {
                if let Some(group) = &self.group {
                    let profile = profile.as_ref().unwrap_or(&self.profile);
                    let answer = |page| GroupSaid::CatalogPage { id, page: Some(page) }.message().expect("a catalog page serializes");
                    group.remote_page(profile, to, answer(page), |ms| answer(Box::new(wire::HostPage::Wait { ms })));
                }
                return;
            }
            Out::Beside { profile, to, said } => {
                if let Some(group) = &self.group {
                    group.remote_say(&profile, Some(to), said.message().expect("what is said serializes"));
                }
                return;
            }
            Out::Get(url) => (url, None, SEND_TIMEOUT_MS, None),
            Out::Send(Link::Group(device), outgoing) => {
                let paged = |entries: Vec<Entry>, digest: Option<u64>, edit: Option<Edited>| match (&outgoing.to, &outgoing.body) {
                    (Some(to), Some(Body::Page { id, rev, from, .. })) => {
                        Some(GroupSaid::Event { from: self.me.id.clone(), to: to.clone(), body: Body::Page { id: *id, rev: *rev, from: *from, entries, digest, edit, waits: true }, at: None })
                    }
                    _ => None,
                };
                // A page past the relay's allowance goes empty: asked for again later.
                if let (Some(group), Some(Body::Page { entries, digest, edit, waits: true, .. })) = (&self.group, &outgoing.body) {
                    if let Some(page) = paged(entries.clone(), *digest, edit.clone()) {
                        let message = |said: GroupSaid| said.message().expect("what is said serializes");
                        group.remote_page(&self.profile, device, message(page), |_| message(paged(Vec::new(), None, None).expect("a page")));
                    }
                    return;
                }
                self.say_event(device, &outgoing);
                return;
            }
            Out::Jam { to, payload } => {
                if let Some(group) = &self.group {
                    group.jam_say(to, payload);
                }
                return;
            }
            Out::JamLeave(room) => {
                if let Some(group) = &self.group {
                    group.jam_close(&room);
                }
                return;
            }
            Out::Send(Link::Host, outgoing) => {
                let json = serde_json::to_string(&outgoing).unwrap_or_default();
                (remote_url(client, "noriRemote.send", &who, "POST", json.as_bytes()), Some(json), SEND_TIMEOUT_MS, None)
            }
            Out::Send(Link::Lan { base, then }, outgoing) => {
                let Some(secret) = shared_key(client, self.group.as_ref().and_then(|g| g.lan_secret(&self.profile))) else { return };
                let json = serde_json::to_string(&outgoing).unwrap_or_default();
                let url = format!("{base}{}", lan::signed(&secret, "POST", &format!("/rest/noriRemote.send?dev={}", self.me.id), json.as_bytes(), client.core.lan_wall_ms()));
                let timeout = if then.is_some() { PAIRED_DOOR_TIMEOUT_MS } else { DOOR_TIMEOUT_MS };
                (url, Some(json), timeout, then.map(|device| (device, outgoing)))
            }
        };
        let sent = client.transport.send(Exchange { url, json, timeout_ms, ..Default::default() }).await;
        let failed = match sent {
            Ok(answer) if (200..300).contains(&answer.status) => return,
            Ok(answer) => format!("HTTP {}", answer.status),
            Err(e) => e.to_string(),
        };
        crate::alog::info(&format!("remote: not sent: {failed}"));
        // A door seen on this network that does not take it (the device asleep, its address stale): the
        // group's room reaches the device where it is connected.
        if let Some((device, outgoing)) = then {
            let remote = client.core.remote.lock().upgrade();
            if let Some(remote) = remote {
                remote.door_shut(&outgoing);
            }
            if !self.say_event(device, &outgoing) {
                crate::alog::info("remote: not sent through the sync server either");
            }
        }
    }
}

/// `me`'s id, name and kind, as a LAN jam's host's door is told them (the device id first).
fn who(me: &Member) -> Vec<(String, String)> {
    vec![("dev".into(), me.id.clone()), ("name".into(), me.name.clone()), ("kind".into(), kind_name(me.kind))]
}

impl Remote {
    /// Ends the jam hosted here, telling its guests so when `say`.
    fn end_hosted(self: &Arc<Self>, say: bool) {
        let hosted = self.drop_hosted(&mut self.inner.lock(), say);
        if let Some(hosted) = hosted {
            self.hosted_dropped(hosted);
        }
    }

    /// Hosts no jam from now on, telling its guests so when `say`; the one it was, for
    /// [`Self::hosted_dropped`] once `i` is let go.
    fn drop_hosted(&self, i: &mut Inner, say: bool) -> Option<Hosted> {
        let HostJam::Hosting(h) = std::mem::take(&mut i.host) else { return None };
        kept_jam::forget(&self.client.core.session.settings);
        if h.jam.room != LAN_JAM { self.leave_room_in(i, say); }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some(door) = &i.door { door.close_jam(); }
            if !i.serving { i.door = None; }
        }
        Some(*h)
    }

    fn end_share(&self, share: Option<Arc<crate::jam_share::JamShare>>) {
        // Spawned unlocked: spawning reads the remote's state.
        if let Some(share) = share {
            self.spawn(async move {
                if let Err(e) = share.end().await {
                    crate::alog::info(&format!("remote: the jam's share stays until the profile opens again: {e}"));
                }
            });
        }
    }

    fn hosted_dropped(self: &Arc<Self>, Hosted { share, .. }: Hosted) {
        self.end_share(share);
        self.show_hosted();
        self.retime();
        self.hear_plans();
        self.discover_again();
        self.keep_polling();
        self.shown.changed();
    }

    /// Changes a setting of the jam hosted here, or on my device shown here.
    fn jam_set(self: Arc<Self>, change: JamChange) {
        self.jam_act(Op::JamSet { change });
    }

    fn change_jam(self: &Arc<Self>, mut i: parking_lot::MutexGuard<'_, Inner>, change: JamChange) {
        let mut ended = None;
        {
            let provides = matches!(i.providers, providers::Providers::Known(true));
            if matches!(change, JamChange::Along { on: false }) {
                if let Some(r) = &mut i.room_jam { r.stop_peer_wait(); }
            }
            let Some(h) = i.hosted_mut() else { return };
            match change {
                JamChange::Along { on } => {
                    h.along = on;
                    if !on {
                        // Retain a known lack of server support when listening is turned back on.
                        if h.unshared != Some(wire::Unreachable::SharingOff) {
                            h.share_request = None;
                            h.unshared = None;
                        }
                        ended = h.share.take();
                        h.shared.clear();
                        h.sharing.clear();
                        h.behind.clear();
                        h.addressed.clear();
                        h.whole_from_start = false;
                    }
                }
                JamChange::RemoteSongs { on } if on && !provides => return,
                JamChange::RemoteSongs { on } => h.jam.remote_songs(on),
                JamChange::Nearby { on } => h.nearby = on,
                JamChange::AskFirst { on } => h.jam.ask_first(on),
                JamChange::AutoAccept { on } => h.jam.auto_accept = on,
            }
            self.keep_jam(&mut i);
        }
        drop(i);
        self.end_share(ended);
        match change {
            JamChange::Along { .. } => {
                self.retime();
                self.hear_plans();
            }
            JamChange::Nearby { .. } => self.show_hosted(),
            _ => {}
        }
        self.publish();
    }

    /// What my devices showing this one know of its jam to act as its host.
    fn jam_desk(&self, i: &Inner, h: &Hosted) -> wire::JamDesk {
        let guests = if i.room_jam.as_ref().is_some_and(|r| r.relays_audio()) { JamGuests::Listen } else { self.guests(Some(h)) };
        wire::JamDesk {
            session: Some(h.jam.session.clone()),
            nearby: h.nearby,
            auto_accept: h.jam.auto_accept,
            remote_songs_offered: matches!(i.providers, providers::Providers::Known(true)),
            requests_only: guests == JamGuests::RequestsOnly,
            unreachable: match guests {
                JamGuests::Unreachable { why } => Some(why),
                _ => None,
            },
            stays: h.jam.room == LAN_JAM,
            taken: h.taken.clone(),
        }
    }

    /// The jam on my device shown here, as its host sees it.
    fn jam_view_there(&self, i: &Inner) -> Option<JamView> {
        let (id, state, jam) = i.hosted_there()?;
        let desk = jam.desk.clone().unwrap_or_default();
        let now = self.now();
        // The paired host's queue follows the same seek and clock as the player
        // and lyrics, including a seek still waiting for its acknowledgement.
        let mirror = i.active.mirror()?;
        let (queue, age_ms) = match &mirror.shown {
            Some(queue) => (queue, mirror.age_ms(now)),
            None => {
                let received = i.state_of(id).and_then(|(_, at)| at).unwrap_or(now);
                (state, (now - received).max(0) / 1000)
            }
        };
        Some(JamView {
            peer_prompt: false,
            hosting: true,
            asked: Vec::new(),
            device: i.who(id).map(|(name, _)| self.listed_name(i, id, name)),
            remote_songs_offered: desk.remote_songs_offered,
            remote_songs: jam.remote_songs,
            auto_accept: desk.auto_accept,
            link: i.route(id).and_then(|device| self.group.as_ref()?.jam_of(&device)),
            you: id.to_string(),
            members: jam.members.clone(),
            pending: jam.pending.clone(),
            queue: Some(DeviceState { jam: None, ..queue.clone() }),
            age_ms,
            refused: i.refused.get(id).copied(),
            along: jam.along.is_some(),
            listening: Listening::Watching,
            ask_first: jam.ask_first,
            nearby: desk.nearby,
            knocking: jam.knocking.clone(),
            guests: match desk.unreachable {
                Some(why) => JamGuests::Unreachable { why },
                None if desk.requests_only => JamGuests::RequestsOnly,
                None => JamGuests::Listen,
            },
            waiting: false,
            host_gone: false,
            unplayable: Vec::new(),
            needs_plugin: None,
        })
    }

    /// The jam's new host shows that it took it, while this device is out of the jam's room and cannot hear it
    /// there: it lets go now. In the room it waits for the new host's word, so guests are never without one.
    fn jam_taken_unheard(self: &Arc<Self>) {
        let went = {
            let mut i = self.inner.lock();
            let taken = i.offer_taken() && i.room_jam.as_ref().is_none_or(|r| !r.inside);
            taken.then(|| self.let_go(&mut i)).flatten()
        };
        self.jam_went(went);
    }

    /// Learn from real guest results on either transport without requesting a provider stream.
    fn observe_providers(&self, page: &wire::HostPage) {
        if crate::providers::hosted::has_provider_songs(page) {
            let mut i = self.inner.lock();
            if !matches!(i.providers, providers::Providers::Known(true)) {
                i.providers = providers::Providers::Known(true);
                drop(i);
                self.shown.changed();
            }
        }
    }

    /// Song `key`'s star in the queue of the device [`Remote::active`] shows, without copying that queue;
    /// None while nothing is mirrored or the song is not in it.
    pub fn mirrored_starred(&self, key: &crate::ItemKey) -> Option<bool> {
        let i = self.inner.lock();
        let m = i.active.mirror()?;
        i.who(&m.id)?;
        m.starred(key)
    }

    /// Hands this device's queue and position to device `to`, which plays on; this one pauses. A device
    /// with another profile open opens this one first.
    pub fn hand_over(self: Arc<Self>, to: String) {
        if self.switch_first(&to, AfterSwitch::Hand) {
            return;
        }
        let me = self.id.clone();
        if let Err(why) = self.transfer(&Via::Group, &me, to.clone(), None, Asks::default()) {
            self.refused_by(&to, why);
        }
    }

    fn tell_playing(&self) {
        let (Some(group), Some(room)) = (&self.group, self.room.lock().clone()) else { return };
        let playing = {
            let i = self.inner.lock();
            i.serving && i.playing.playing && !i.stopped
        };
        group.remote_playing(&room, playing);
    }

    /// What the user calls device `id`, which calls itself `own`.
    fn listed_name(&self, i: &Inner, id: &str, own: String) -> String {
        let device = i.routes.get(id).or_else(|| i.peers.iter().find(|p| p.member.id == id)?.device.as_ref());
        device.and_then(|device| self.group.as_ref()?.name_given(device)).unwrap_or(own)
    }

    /// The group's devices with this profile but another open, by group id, as their remotes say they
    /// are.
    fn elsewhere(&self) -> Vec<(String, Member, bool)> {
        let Some(group) = &self.group else { return Vec::new() };
        group.remote_elsewhere(&self.profile).into_iter().filter_map(|e| Some((e.device, serde_json::from_value::<Member>(e.remote).ok()?, e.playing))).filter(|(_, m, _)| m.id != self.id).collect()
    }

    /// Device `id`, if it has another profile open, is asked to open this one: `then` waits for it to
    /// say it is here. False for a device with this profile open.
    fn switch_first(self: &Arc<Self>, id: &str, then: AfterSwitch) -> bool {
        if self.inner.lock().routes.contains_key(id) {
            return false;
        }
        let Some((device, _, playing)) = self.elsewhere().into_iter().find(|(_, m, _)| m.id == id) else { return false };
        // A jam hosted here goes there with its queue, whatever plays there.
        if playing && matches!(then, AfterSwitch::Pick { cast: false }) && !self.inner.lock().jams() {
            // Following the device already playing must not replace its music with our parked queue.
            if let Some(group) = &self.group { group.remote_follow(&self.profile, &device); }
            return true;
        }
        // Register before sending. A fast peer can answer while remote_switch is returning.
        let at = self.now();
        {
            let mut i = self.inner.lock();
            if i.routes.contains_key(id) {
                return false;
            }
            i.refused.remove(id);
            i.switching = Some(Switching { id: id.to_string(), then, at });
        }
        if !self.group.as_ref().is_some_and(|g| g.remote_switch(&self.profile, &device)) {
            if self.inner.lock().switching.take_if(|s| s.id == id && s.at == at).is_some() {
                self.refused_by(id, Refusal::Unknown);
            }
            return true;
        }
        self.timing.notify();
        self.end_foresight();
        self.shown.changed();
        true
    }

    /// A remote whose work runs on `tasks`.
    pub fn with_tasks(client: Arc<Client>, me: RemoteMe, player: Arc<dyn RemotePlayer>, shown: Arc<dyn RemoteShown>, discovery: Option<Arc<dyn Discovery>>, group: Option<Arc<Syncing>>, tasks: Arc<dyn Tasks>) -> Arc<Remote> {
        let settings = &client.core.session.settings;
        let (id, id_lock, guest) = claim_device_id(settings, me.kind);
        // Persist once per process so delayed states stay ordered across restarts.
        let instance = settings.app_db().and_then(|db| {
            db.lock().query_row(
                "INSERT INTO app_kv(key,value) VALUES('remoteInstance','1') ON CONFLICT(key) DO UPDATE SET value=CAST(value AS INTEGER)+1 RETURNING value",
                [], |row| row.get::<_, String>(0),
            ).map_err(|e| crate::alog::info(&format!("remote: could not keep instance: {e}"))).ok()?.parse().ok()
        });
        let profile = settings.with_prefs(|p| p.active_server_id.clone()).unwrap_or_default();
        let sends = Arc::new(Sends::default());
        let apart = apart::Aparts::load(settings);
        let remote = Arc::new(Remote { client, id, guest, id_lock: Mutex::new(id_lock), instance, me, player, shown, discovery, group, profile, room: Mutex::default(), inner: Mutex::new(Inner { apart, next_id: instance.map_or(0, |n| n << 32), ..Inner::default() }), shelves: Mutex::default(), telling: Mutex::default(), announcing: Mutex::default(), browses: Mutex::default(), tasks, retry: Notify::default(), library_ready: Notify::default(), timing: Notify::default(), cancel: Notify::default(), out: Mutex::new(Some(Outbox(sends.clone()))), #[cfg(not(target_arch = "wasm32"))] sends: sends.clone(), running: Arc::default(), follower: Mutex::default() });
        let me = Member { id: remote.id.clone(), name: remote.me.name.clone(), kind: remote.me.kind, state: None };
        let card = serde_json::to_value(&me).expect("a member serializes");
        let to = Outward { client: remote.client.clone(), group: remote.group.clone(), me, profile: remote.profile.clone(), tasks: remote.tasks.clone() };
        remote.tasks.spawn(Box::pin(send_all(sends, to)));
        *remote.client.core.remote.lock() = Arc::downgrade(&remote);
        let me = Arc::downgrade(&remote);
        // Settings are written on a client's UI thread, which is not to wait for the state to be made and sent.
        remote.client.core.session.settings.watch_queue_modes(Arc::new(move || {
            let Some(tasks) = me.upgrade().map(|r| r.tasks.clone()) else { return };
            let me = me.clone();
            tasks.spawn(Box::pin(async move {
                if let Some(remote) = me.upgrade() {
                    remote.modes_changed();
                }
            }));
        }));
        let mut files = remote.client.core.paired_files();
        for (_, member) in remote.client.core.others().into_iter().filter(|(_, c)| c.core.paired_files()) {
            *member.core.remote.lock() = Arc::downgrade(&remote);
            files = true;
        }
        if remote.client.core.rules().asks || files {
            *remote.client.covers.guest.lock() = Arc::downgrade(&remote.client);
        }
        if remote.client.core.lan_jam.read().is_some() {
            remote.keep_polling();
        }
        if remote.me.kind != DeviceKind::Guest && remote.client.core.kind() == crate::settings::ServerKind::Subsonic {
            let cleanup = remote.client.clean_jam_leftovers(&remote.id);
            remote.spawn(async move {
                if let Err(e) = cleanup.await {
                    crate::alog::info(&format!("remote: could not remove a previous jam's share: {e}"));
                }
            });
        }
        remote.enter_guest_room();
        remote.return_to_jam();
        // A jam's guest is no device of the group's.
        if let Some(group) = remote.group.as_ref().filter(|_| remote.me.kind != DeviceKind::Guest) {
            let room: Arc<dyn RemoteRoom> = Arc::new(GroupRoom(Arc::downgrade(&remote)));
            *remote.room.lock() = Some(room.clone());
            group.remote_open(remote.profile.clone(), room, card);
        }
        remote
    }

    /// AutoMix or autofill was changed here: the devices showing this one's queue show it.
    fn modes_changed(self: &Arc<Self>) {
        let publish = {
            let i = self.inner.lock();
            i.serving || i.hosted().is_some()
        };
        if publish {
            self.publish();
        }
    }

    /// Plays along with a jam's host through `follower` while this guest listens along.
    pub fn follow_with(self: &Arc<Self>, follower: Option<Arc<dyn Follower>>) {
        *self.follower.lock() = follower;
        if let Some(l) = self.inner.lock().guest.listen_mut() {
            l.given = None;
        }
        self.follow_lead();
    }

    /// Plays along no more: the follower hears there is nothing to follow, and is let go.
    fn unfollow(&self) {
        self.inner.lock().guest.watch();
        let follower = self.follower.lock().take();
        if let Some(f) = follower {
            f.lead(None);
        }
    }

    /// Sends this guest's `op` to the jam's host `host`. A song moved or taken out shows so at once; one
    /// pressed before the host answered the last goes once its queue has that one, whose rows are numbered anew.
    fn jam_edit(self: Arc<Self>, host: String, op: Op) {
        let id = self.next_id();
        let laid = {
            let mut guard = self.inner.lock();
            let i = &mut *guard;
            let edit = RowEdit::of(&op).and_then(|(rev, edit)| {
                let st = i.joined()?.1?.state.as_ref().filter(|st| st.rev == rev)?;
                let row = |index: u32| st.entries.iter().find(|e| e.index == index).cloned();
                let to = match edit.to {
                    Some(to) => Some(row(to)?),
                    None => None,
                };
                Some((rev, edit, (row(edit.from)?, to)))
            });
            edit.map(|(rev, edit, named)| {
                let waits = i.jam_edits.iter().any(|e| e.until.is_some());
                i.jam_edits.push(JamEdit { id, rev, edit, named, until: (!waits).then(|| self.now() + FORESEEN_US) });
                waits
            })
        };
        if laid != Some(true) {
            self.clone().to_host(host, id, op);
        }
        if laid.is_some() {
            self.end_foresight();
            self.shown.changed();
        }
    }

    /// Lets go of this guest's edits the host's queue has, or that went unanswered, and sends the next one
    /// waiting, with its rows as that queue numbers them.
    fn follow_jam_edits(self: &Arc<Self>) {
        let next = {
            let mut guard = self.inner.lock();
            let i = &mut *guard;
            if i.jam_edits.is_empty() {
                return;
            }
            let mut edits = std::mem::take(&mut i.jam_edits);
            let Some((host, st)) = i.joined().and_then(|(_, h)| h).and_then(|h| Some((h.id.clone(), h.state.as_ref()?))) else { return };
            let now = self.now();
            let find = |named: &Entry| {
                let mut there = st.entries.iter().filter(|e| same_entry(e, named));
                there.next().filter(|_| there.next().is_none()).map(|e| e.index)
            };
            edits.retain_mut(|e| {
                if e.until.is_some_and(|until| until <= now) || (e.rev != st.rev && e.until.is_some()) {
                    return false;
                }
                if e.rev != st.rev {
                    let to = e.named.1.as_ref().map(find);
                    let (Some(from), false) = (find(&e.named.0), to == Some(None)) else { return false };
                    (e.rev, e.edit) = (st.rev, RowEdit { from, to: to.flatten() });
                }
                true
            });
            let next = edits.first_mut().filter(|e| e.until.is_none()).map(|e| {
                e.until = Some(now + FORESEEN_US);
                let (rev, RowEdit { from, to }) = (e.rev, e.edit);
                (host, e.id, to.map_or(Op::Remove { index: from, rev }, |to| Op::Move { from, to, rev }))
            });
            i.jam_edits = edits;
            next
        };
        if let Some((host, id, op)) = next {
            self.clone().to_host(host, id, op);
            self.end_foresight();
        }
    }

    /// Lets each foresight of the mirrored device go once it has shown for long enough, and takes a jam's
    /// offer back once it lapsed, in a task that runs while there are any.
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
                    let switch = i.switching.as_ref().map(|s| s.at + SWITCH_WAIT_US);
                    let Some(until) = i.active.mirror().and_then(Mirrored::foreseen_until).into_iter().chain(i.offer_until()).chain(switch).chain(i.jam_edits.iter().filter_map(|e| e.until)).min() else {
                        i.ending_foresight = false;
                        return;
                    };
                    Duration::from_micros(until.saturating_sub(me.now()).max(0) as u64)
                };
                if let Either::Right(_) = select(me.tasks.sleep(wait), timing).await {
                    continue;
                }
                me.offer_failed();
                let changed = {
                    let mut i = me.inner.lock();
                    let now = me.now();
                    let expired = i.expire_switch(now) | i.jam_edits.iter().any(|e| e.until.is_some_and(|until| until <= now));
                    i.active.mirror_mut().is_some_and(|m| m.forget(None, now)) || expired
                };
                if changed {
                    // A page that did not come is asked for again.
                    me.follow_active();
                    me.shown.changed();
                }
            }
        });
    }

    /// Hands the host's playback to the follower when it changed.
    fn follow_lead(self: &Arc<Self>) {
        // Held from working the lead out until the follower has it, so leads reach it in the order they
        // were made, and the last one it is given is the one noted.
        let follower = self.follower.lock();
        let playing = |i: &Inner| song_at(i.joined()?.1?.state.as_ref()?).map(str::to_string);
        let song = { let i = self.inner.lock(); i.guest.listen().and_then(|_| playing(&i)) };
        let coming = song.is_some_and(|id| self.jam_song_coming(&id));
        let (lead, moves) = {
            let mut i = self.inner.lock();
            let mut lead = i.lead(self.now());
            // As while the host itself waits for its music.
            if let (true, Some(l)) = (coming, &mut lead) {
                l.playing = false;
                l.preparing = false;
            }
            let (lead, moves) = i.through_move(lead, self.now());
            match i.guest.listen_mut() {
                Some(l) if l.given == lead => (None, moves),
                Some(l) => {
                    l.given = lead.clone();
                    (Some(lead), moves)
                }
                None => (Some(lead), moves),
            }
        };
        if let (Some(f), Some(lead)) = (&*follower, lead) {
            f.lead(lead);
        }
        if moves {
            let me = self.clone();
            self.spawn(async move {
                me.tasks.sleep(Duration::from_micros(MOVES_US as u64)).await;
                me.follow_lead();
            });
        }
    }

    /// While a jam lets its guests listen along, each transition planned here is published at once, and
    /// the player says its place to the ms.
    fn hear_plans(self: &Arc<Self>) {
        let along = self.inner.lock().hosted().is_some_and(|h| h.along);
        let me = Arc::downgrade(self);
        self.client.core.session.set_listened_along(along);
        self.client.core.session.planner.on_plan(along.then(|| {
            Box::new(move || {
                if let Some(r) = me.upgrade() {
                    r.publish();
                }
            }) as nori_automix::planner::Planned
        }));
    }

    /// The lyrics service chosen here for the song at list index `index`, which a jam's members ask too.
    fn lyrics_chosen(&self, index: Option<u32>) -> Option<JamLyrics> {
        let session = &self.client.core.session;
        let id = session.playlist(|p| p.ids().get(index? as usize).cloned())?;
        let service = nori_lyrics::race::chosen_service(&*self.client.core, &session.song(&id)?)?;
        Some(JamLyrics { song: id.id, service })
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
    /// [`Op::LyricsTiming`]): None when they are not that device's, else whether it was asked (a jam's
    /// guest may not).
    pub(crate) fn lyrics_nudge_sent(self: Arc<Self>, id: &str, dir: i32) -> Option<bool> {
        let op = Op::LyricsTiming { song: id.to_string(), dir };
        let (device, jam) = {
            let i = self.inner.lock();
            let (device, st) = i.followed()?;
            st.lyrics.as_ref().filter(|l| l.song == id && song_at(st) == Some(id))?;
            (device.to_string(), i.active.mirror().is_none())
        };
        if jam {
            return Some(self.jam_press(op) == Reach::Jam);
        }
        self.send(device, op);
        Some(true)
    }

    /// The lyrics shown here for the song at list index `index`.
    fn lyrics_shown(&self, index: u32) -> Option<SongLyrics> {
        let core = &self.client.core;
        let song = core.session.playlist(|p| p.ids().get(index as usize).cloned())?;
        let pick = core.lyrics_here(&song)?;
        Some(SongLyrics { song: song.id, origin: pick.origin.name(), timing: pick.lyrics.timing, lyrics: pick.lyrics })
    }

    /// The lyrics service the host of the jam joined chose for song `id`.
    pub(crate) fn jam_lyrics(&self, id: &str) -> Option<String> {
        let i = self.inner.lock();
        let lyrics = i.joined()?.1?.state.as_ref()?.jam.as_ref()?.lyrics.as_ref()?;
        (lyrics.song == id).then(|| lyrics.service.clone())
    }

    /// What guests play along by: the plan out of the song heard, at the song's own speed and pitch.
    fn along(&self, index: Option<u32>, playing: Playing) -> Along {
        let session = &self.client.core.session;
        let mix = playing.mix_from.or(index).and_then(|at| {
            let seq = session.playlist(|p| p.seqs().get(at as usize).copied())?;
            let plan = session.planner.made(seq)??;
            if playing.index == Some(at) && playing.mix_from.is_none() && passed_alone(&plan, &playing) {
                return None;
            }
            let mut mix = mix_of(at, &plan)?;
            if playing.mix_from == Some(at) {
                mix.position_ms = Some(playing.mix_position_ms);
                mix.rate = Some(playing.mix_rate);
            }
            Some(mix)
        });
        Along { speed: 1.0, pitch: 1.0, mix }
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

    /// This jam guest waits for the host or an admin to let it in: until then the host answers no read.
    pub(crate) fn outside(&self) -> bool {
        self.inner.lock().outside()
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

    fn host_url(&self, endpoint: &str, params: &[(&str, String)]) -> String {
        let p: Vec<(String, String)> = params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        remote_url(&self.client, endpoint, &p, "GET", b"")
    }

    /// The name the user chose for this device, else its own.
    fn my_name(&self) -> String {
        self.group.as_ref().and_then(|g| g.my_chosen_name()).unwrap_or_else(|| self.me.name.clone())
    }

    /// This device as others list it, without its state.
    fn member(&self) -> Member {
        Member { id: self.id.clone(), name: self.my_name(), kind: self.me.kind, state: None }
    }

    /// This device's id, name and kind, as a LAN jam's host's door is told them (the device id first).
    fn who(&self) -> Vec<(String, String)> {
        who(&self.member())
    }

    /// A poll of a LAN jam's host's door for the events after `since`, held until there are some if
    /// `hold`.
    fn poll_url(&self, since: Option<u64>, hold: bool) -> String {
        let mut p = self.who();
        p.push(("serve".into(), "0".into()));
        if let Some(s) = since {
            p.push(("since".into(), s.to_string()));
            if hold {
                p.push(("hold".into(), "1".into()));
            }
        }
        remote_url(&self.client, "noriRemote.poll", &p, "GET", b"")
    }

    /// What my devices with this profile open (or a LAN jam's members) sign their requests to each
    /// other's doors with; None outside a group and a jam.
    fn shared_key(&self) -> Option<String> {
        shared_key(&self.client, self.group.as_ref().and_then(|g| g.lan_secret(&self.profile)))
    }

    /// What this device's door admits my devices by: [`Self::shared_key`], or outside a group a key
    /// nobody holds, as a door that serves a jam admits none of them.
    #[cfg(not(target_arch = "wasm32"))]
    fn door_secret(&self) -> Option<String> {
        self.shared_key().or_else(|| lan::new_secret().ok())
    }

    /// The door admits by the key my devices hold now.
    #[cfg(not(target_arch = "wasm32"))]
    fn reopen_access(&self) {
        if let (Some(door), Some(secret)) = (&self.inner.lock().door, self.door_secret()) {
            door.set_secret(secret);
        }
    }

    /// What my devices with this profile open announce their doors by; None outside a group.
    fn door_tag(&self) -> Option<String> {
        self.shared_key().map(|secret| lan::tag("door", &secret))
    }

    /// Likes this account made on another device: this session's marks in the source each is kept in,
    /// and the cached pages they touch stale. A mark of a source the profile does not have is passed over.
    fn marked(&self, marks: Vec<wire::LibraryMark>, origin: MarkOrigin) {
        let mut changed = false;
        for mark in marks {
            let Ok(kept) = self.client.in_source(&mark.source) else { continue };
            // Older peers also announced playlist favorites kept only on their device.
            if mark.kind == crate::client::Starrable::Playlist && kept.seals_playlist_here(&mark.id) { continue }
            let paired = kept.core.paired_files().then(|| (mark.id.clone(), mark.on));
            changed |= kept.core.mark_from_device(&self.client, mark.kind, crate::ItemKey { source: mark.source, id: mark.id }, mark.on, origin);
            let _ = kept.star_moved(mark.kind, paired);
        }
        if changed { self.peer_mark_shown(); }
    }

    pub(crate) fn peer_mark_shown(&self) {
        self.shown.marks_changed();
    }

    /// A like made here, of item `key`: shown in this device's state, and sent to nearby devices that keep
    /// marks.
    pub(crate) fn sync_mark(self: &Arc<Self>, kind: crate::client::Starrable, key: crate::ItemKey, on: Option<bool>) {
        // Only songs in the published queue window can change a heart in that state.
        // An unrelated like should not rebuild the queue or send a clock correction.
        if kind == crate::client::Starrable::Song && self.inner.lock().published.as_ref().is_some_and(|(state, _)| {
            state.entries.iter().any(|e| e.id == key.id && e.source == key.source)
        }) {
            self.publish();
        }
        if !self.client.core.session.settings.with_effective(|p| p.remote_control).unwrap_or(false) {
            return;
        }
        let Ok(kept) = self.client.in_source(&key.source) else { return };
        if kind == crate::client::Starrable::Playlist && kept.seals_playlist_here(&key.id) { return }
        let Some(on) = on else { return };
        if kept.core.stars.lock().get(kind, &key.id) != Some(on) { return }
        let (command, peers) = {
            let mut i = self.inner.lock();
            if i.stopped { return }
            let command = i.next_id();
            let peers: Vec<_> = i.peers.iter().filter(|p| p.library_marks)
                .map(|p| (p.member.id.clone(), p.base())).collect();
            (command, peers)
        };
        let naming = self.naming();
        for (to, base) in peers {
            let mut op = Op::LibraryMarks { marks: vec![wire::LibraryMark { kind, id: key.id.clone(), on, source: key.source.clone() }] };
            if let Some(n) = &naming {
                op = n.out_op(op);
            }
            self.out(Out::send(Link::Lan { base, then: None }, Outgoing { to: Some(to), body: Some(Body::Command { id: command, jam: None, op: Box::new(op) }), ..Default::default() }));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn announcement(&self, port: u16) -> Announcement {
        let mut txt = self.who();
        txt[0].0 = "id".into();
        txt.push(("marks".into(), "1".into()));
        txt.push(("tag".into(), self.door_tag().unwrap_or_default()));
        Announcement { name: format!("nori-{}", self.id), port, txt: txt.into_iter().map(|(key, value)| Param { key, value }).collect() }
    }

    /// Closes this device's door, and opens a new one while it serves and another device could come to it,
    /// for [`Self::announce_door`] to announce. Its key coming reopens it ([`Self::group_keyed`]); a jam
    /// opens its own.
    #[cfg(not(target_arch = "wasm32"))]
    fn reopen_door(self: &Arc<Self>, i: &mut Inner, serving: bool) {
        let hosting = i.hosted().is_some_and(|h| h.jam.room == LAN_JAM || h.door.is_some());
        if !hosting || i.door.is_none() {
            i.door = None;
            if serving && self.shared_key().is_some() { i.door = self.open_door(); }
        }
        // An introduction sent on the old door can name an obsolete address.
        i.introduced.clear();
        i.library.clear();
        i.catalogs.offered = if serving { self.offered_catalogs() } else { Vec::new() };
        i.file_routes.clear();
        if let Some(door) = &i.door {
            self.share_files(door);
        }
        if let Some(door) = i.door.as_ref().filter(|_| !i.catalogs.offered.is_empty()) {
            i.library = door_ips().into_iter().map(|ip| std::net::SocketAddr::new(ip, door.port()).to_string()).collect();
        }
        i.announced = i.door.as_ref().filter(|_| serving && self.shared_key().is_some()).map(|d| self.announcement(d.port()));
    }

    /// A browser opens no door.
    #[cfg(target_arch = "wasm32")]
    fn reopen_door(self: &Arc<Self>, _: &mut Inner, _: bool) {}

    #[cfg(not(target_arch = "wasm32"))]
    fn open_lan_jam(self: &Arc<Self>, along: bool, ask_first: bool) -> Result<Option<String>, JamError> {
        let secret = lan::new_secret().map_err(|e| JamError::Local { reason: format!("Could not create the jam secret: {e}") })?;
        let ips = door_ips();
        if ips.is_empty() { return Err(JamError::Local { reason: "No local network address is available".into() }); }
        let me = self.my_name();
        let link = {
            let mut i = self.inner.lock();
            if !matches!(i.host, HostJam::None) || self.me.kind == DeviceKind::Guest { return Ok(None); }
            if i.door.is_none() { i.door = self.open_door(); }
            let door = i.door.as_ref().ok_or_else(|| JamError::Local { reason: "Could not open the local jam listener".into() })?;
            let servers: Vec<String> = ips.iter().map(|ip| format!("http://{}", std::net::SocketAddr::new(*ip, door.port()))).collect();
            // The host's kind rides in the invite: its guests play from the same provider.
            let invite = format!("lan-{secret}~{}", self.client.core.kind().id());
            let link = nori_remote::app_invite_link(&servers, &invite);
            let weak = Arc::downgrade(self);
            let members = weak.clone();
            let asks = weak.clone();
            door.open_jam(secret, Box::new(move |from, body, _| {
                if let (Some(remote), Body::Command { id, op, .. }) = (weak.upgrade(), body) { remote.obey(Via::LanJam, from.into(), id, songs_of_host(*op), None, remote.now()); }
            }), Box::new(move |listed| {
                if let Some(remote) = members.upgrade() {
                    if let Some(hosted) = remote.inner.lock().hosted_mut() { hosted.jam.present(&listed); }
                    remote.publish();
                }
            }), Box::new(move |ask| asks.upgrade().ok_or(lan::Unanswered::Failed)?.answer_guest(ask)));
            remember_hosted(&self.client.core.session.settings, &invite);
            let mut hosted = Hosted::new(Jam::new(LAN_JAM.into(), invite, self.id.clone(), me), link.clone());
            hosted.along = along;
            hosted.jam.ask_first(ask_first);
            i.host = HostJam::Hosting(Box::new(hosted));
            i.unsaid = true;
            link
        };
        self.show_hosted();
        self.retime();
        self.publish();
        self.hear_plans();
        Ok(Some(link))
    }

    /// Opens this device's door to a sync-server jam's guests on its network, who stream through it
    /// first; where it is. Who is in the jam is the room's: the door only answers asks, and each guest
    /// joins it with the key told to it alone ([`Remote::tell_door_key`]).
    #[cfg(not(target_arch = "wasm32"))]
    fn open_jam_door(self: &Arc<Self>, i: &mut Inner) -> Option<wire::JamDoor> {
        let ips = door_ips();
        let secret = lan::new_secret().ok().filter(|_| !ips.is_empty())?;
        if i.door.is_none() { i.door = self.open_door(); }
        let door = i.door.as_ref()?;
        let addresses = ips.iter().map(|ip| format!("http://{}", std::net::SocketAddr::new(*ip, door.port()))).collect();
        let (admits, came, asks) = (Arc::downgrade(self), Arc::downgrade(self), Arc::downgrade(self));
        door.open_room_jam(secret, Box::new(move |id| {
            admits.upgrade().is_some_and(|remote| remote.inner.lock().hosted().is_some_and(|h| h.jam.role(By::Member(id)).is_some()))
        }), Box::new(move |listed| {
            let Some(remote) = came.upgrade() else { return };
            if let Some(h) = remote.inner.lock().hosted_mut() {
                h.at_door = listed.into_iter().map(|m| m.id).collect();
            }
            remote.shown.changed();
        }), Box::new(move |ask| asks.upgrade().ok_or(lan::Unanswered::Failed)?.answer_guest(ask)));
        Some(wire::JamDoor { addresses })
    }

    /// A browser opens no door.
    #[cfg(target_arch = "wasm32")]
    fn open_jam_door(self: &Arc<Self>, _: &mut Inner) -> Option<wire::JamDoor> {
        None
    }

    /// A LAN jam guest's ask of this host's provider, carried out here (blocking): its reads, and the
    /// sources of the songs its queue holds while guests may listen along.
    #[cfg(not(target_arch = "wasm32"))]
    fn answer_guest(&self, ask: lan::Ask) -> Result<lan::Told, lan::Unanswered> {
        use crate::providers::hosted;
        let failed = |e: NetError| {
            crate::alog::info(&format!("remote: a guest's ask failed: {e}"));
            lan::Unanswered::Failed
        };
        match ask {
            lan::Ask::Read(read) => {
                let mut page = None;
                {
                    let mut asked = std::pin::pin!(async { page = Some(hosted::answer_read(&self.client, read, false).await) });
                    self.tasks.block_on(asked.as_mut());
                }
                let page = page.ok_or(lan::Unanswered::Failed)?.map_err(failed)?;
                self.observe_providers(&page);
                Ok(lan::Told::Page(Box::new(page)))
            }
            lan::Ask::Source { id, kbps, anew } => {
                let key = self.guest_may_play(&id)?;
                hosted::answer_source(&self.client, key, kbps, anew).map(lan::Told::Source).map_err(failed)
            }
            lan::Ask::Audio { id, from, to } => {
                let key = self.guest_may_play(&id)?;
                // A request of the transport's, which answers from its own threads.
                crate::transport::block_on(hosted::answer_audio(&self.client, key, from, to)).map(lan::Told::Audio).map_err(failed)
            }
        }
    }

    /// The host's song a guest asks to stream, by its id: only one of the queue, while guests may
    /// listen along.
    #[cfg(not(target_arch = "wasm32"))]
    fn guest_may_play(&self, id: &str) -> Result<crate::ItemKey, lan::Unanswered> {
        let mut key = crate::ItemKey::from_text(id);
        if let Some(n) = Naming::of(&self.client) {
            n.in_source(&mut key.source);
        }
        let plays = self.inner.lock().hosts_along() && self.client.core.session.playlist(|p| p.ids().contains(&key));
        plays.then_some(key).ok_or(lan::Unanswered::NotAllowed)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open_door(self: &Arc<Self>) -> Option<Door> {
        let secret = self.door_secret()?;
        let me = Member { id: self.id.clone(), name: self.my_name(), kind: self.me.kind, state: None };
        let weak = Arc::downgrade(self);
        let opened = Door::open(
            me,
            secret,
            Box::new(move |from, body, at| {
                if let (Some(r), Body::Command { id, op, jam }) = (weak.upgrade(), body) {
                    if r.outlived(from, &op, Some(at)) {
                        r.answer_to(Via::Door, from.to_string(), Body::Ack { id, refusal: None });
                    } else {
                        r.obey(Via::Door, from.to_string(), id, *op, jam, r.now());
                    }
                }
            }),
            self.tasks.clone(),
        );
        let door = opened.map_err(|e| crate::alog::info(&format!("remote: no door: {e}"))).ok()?;
        let weak = Arc::downgrade(self);
        door.asked_first(move || {
            if let Some(r) = weak.upgrade() {
                r.freshen(&mut r.inner.lock());
            }
        });
        // My devices' profile sync comes through it too.
        if let Some(group) = self.group.clone().filter(|g| g.lan_secret(&self.profile).is_some()) {
            door.carry(Some(Box::new(move |said| group.direct_heard(said))));
        }
        Some(door)
    }

    /// Lists the hosted jam on the group's other devices, and announces it to people nearby while it is shown
    /// to them; withdraws it once it ended.
    fn show_hosted(&self) {
        let hosted = self.inner.lock().hosted().map(|h| (h.link.clone(), h.nearby));
        if let Some(group) = &self.group {
            group.jam_nearby(hosted.as_ref().filter(|(_, nearby)| *nearby).map(|(link, _)| (self.my_name(), link.clone())));
            group.jam_hosted(hosted.map(|(link, _)| link));
        }
    }

    /// Profile sync with the device of the group whose door is at `base`: this device says who it is,
    /// and they answer each other until neither has more to say. Through the door, as the group's
    /// devices on one network sync without the server too.
    fn sync_through(self: &Arc<Self>, id: String, base: String) {
        let Some(group) = self.group.clone() else { return };
        let me = self.clone();
        self.spawn(async move {
            let Some(mut said) = group.direct_hello().map(|hello| vec![hello]) else { return };
            for _ in 0..SYNC_ROUNDS {
                let Some(secret) = group.lan_secret(&me.profile) else { return };
                let json = serde_json::to_string(&said).unwrap_or_default();
                let url = format!("{base}{}", lan::signed(&secret, "POST", &format!("/rest/noriRemote.sync?dev={}", me.id), json.as_bytes(), me.client.core.lan_wall_ms()));
                let answer = match me.client.transport.send(Exchange { url, json: Some(json), timeout_ms: DOOR_TIMEOUT_MS, ..Default::default() }).await {
                    Ok(a) if (200..300).contains(&a.status) => serde_json::from_slice::<Vec<Vec<u8>>>(&a.body).unwrap_or_default(),
                    _ => return,
                };
                let (device, reply) = group.direct_reply(answer);
                if let Some(device) = device {
                    let mut i = me.inner.lock();
                    if let Some(peer) = i.peers.iter_mut().find(|p| p.member.id == id && p.bases.contains(&base) && p.device.as_ref() != Some(&device)) {
                        peer.device = Some(device);
                        drop(i);
                        me.shown.changed();
                    }
                }
                said = reply;
                if said.is_empty() {
                    return;
                }
            }
        });
    }

    /// Starts the pollers that should run and are not.
    fn keep_polling(self: &Arc<Self>) {
        let mut start_door = None;
        let mut start_peers = Vec::new();
        {
            let mut i = self.inner.lock();
            if i.wants_door(self.client.core.lan_jam.read().is_some()) {
                if i.door_poller.is_none() {
                    let poller = i.next_id();
                    i.door_poller = Some(poller);
                    start_door = Some(poller);
                }
            } else if i.door_poller.is_some() {
                i.end_door_poll();
                self.cancel.notify();
            }
            i.forget_lost();
            for k in 0..i.peers.len() {
                if i.peers[k].poller.is_none() && i.follows_peer(&i.peers[k].member.id) {
                    let poller = i.next_id();
                    i.peers[k].poller = Some(poller);
                    start_peers.push(poller);
                }
            }
        }
        if let Some(poller) = start_door {
            // An older poller resting after a failure ends now.
            self.retry.notify();
            self.spawn(self.clone().door_polls(poller));
        }
        for poller in start_peers {
            self.spawn(self.clone().poll_peer(poller));
        }
        self.shown.changed();
    }

    /// Polls a LAN jam's host's door while `poller` is current.
    async fn door_polls(self: Arc<Self>, poller: u64) {
        let mut first_poll = true;
        // The last poll failed: the next is not held, so the host is heard at once when it is back.
        let mut down = false;
        let mut retry_ms = RETRY_MS;
        loop {
            let url = {
                let mut i = self.inner.lock();
                if i.door_poller != Some(poller) {
                    return;
                }
                if !i.wants_door(self.client.core.lan_jam.read().is_some()) {
                    i.door_poller = None;
                    return;
                }
                let url = self.poll_url(i.since, !first_poll && !down);
                first_poll = false;
                url
            };
            let poll = std::pin::pin!(transport::get(&*self.client.transport, url, POLL_TIMEOUT_MS));
            let got = match select(std::pin::pin!(self.given_up(|i| i.door_poller == Some(poller))), poll).await {
                Either::Left(_) => return,
                Either::Right((got, _)) => got,
            };
            let received = self.now();
            if self.inner.lock().door_poller != Some(poller) {
                return;
            }
            // The door no longer takes this guest's key, or lists no jam: the jam is over.
            let gone = match &got {
                Err(NetError::Http { status: 401 }) => true,
                Ok(body) => answer(body).is_some_and(|a| !a.rooms.iter().any(|r| r.jam)),
                Err(_) => false,
            };
            if gone {
                self.jam_ended(poller);
                return;
            }
            match got.ok().and_then(|body| answer(&body)) {
                Some(a) => {
                    retry_ms = RETRY_MS;
                    down = false;
                    self.took(a, received);
                }
                None => {
                    down = true;
                    let retry = self.retry.notified();
                    if self.inner.lock().door_poller == Some(poller) {
                        retry_ms = match select(self.tasks.sleep(Duration::from_millis(retry_ms)), retry).await {
                            Either::Left(_) => (retry_ms * 2).min(RETRY_MAX_MS),
                            Either::Right(_) => RETRY_MS,
                        };
                    }
                }
            }
        }
    }

    /// The LAN jam this guest is in ended: nothing more is followed or asked, and the platform is told.
    fn jam_ended(&self, poller: u64) {
        if self.inner.lock().door_poller != Some(poller) {
            return;
        }
        self.inner.lock().door_poller = None;
        self.jam_over();
    }

    /// The jam this guest is in ended (or it was sent out): nothing more is followed or asked, and the
    /// platform is told, once.
    fn jam_over(&self) {
        let host = {
            let mut i = self.inner.lock();
            if matches!(std::mem::replace(&mut i.guest, GuestJam::Over), GuestJam::Over) {
                return;
            }
            i.rooms.clear();
            i.jam_host.clone()
        };
        self.leave_room(false);
        self.unfollow();
        self.shown.jam_ended(host);
        self.shown.changed();
    }

    async fn poll_peer(self: Arc<Self>, poller: u64) {
        loop {
            let (base, since) = {
                let mut i = self.inner.lock();
                let Some(at) = i.peers.iter().position(|p| p.poller == Some(poller)) else { return };
                if !i.follows_peer(&i.peers[at].member.id) {
                    i.peers[at].poller = None;
                    return;
                }
                (i.peers[at].base(), i.peers[at].since)
            };
            let Some(secret) = self.shared_key() else { return };
            let query = match since {
                Some(s) => format!("/rest/noriRemote.poll?dev={}&since={s}&hold=1", self.id),
                None => format!("/rest/noriRemote.poll?dev={}", self.id),
            };
            let url = format!("{base}{}", lan::signed(&secret, "GET", &query, b"", self.tasks.unix_ms()));
            let sent = self.now();
            let Some(got) = self.get(url, POLL_TIMEOUT_MS, |_| true).await else { return };
            let received = self.now();
            let mut got = got.ok().and_then(|b| serde_json::from_slice::<Answer>(&b).ok());
            if let (Some(a), Some(n)) = (&mut got, self.naming()) {
                n.in_answer(a);
            }
            let mut commands = Vec::new();
            let mut returned = Vec::new();
            let (from, base, greet) = {
                let mut i = self.inner.lock();
                // A picker can close and reopen while the previous poll is on the wire.
                let Some(p) = i.peers.iter_mut().find(|p| p.poller == Some(poller)) else { return };
                let Some(a) = got else {
                    p.failed += 1;
                    p.bases.rotate_left(1);
                    if p.failed < p.bases.len() {
                        continue;
                    }
                    i.retain_peers(|p| p.poller != Some(poller));
                    drop(i);
                    self.follow_active();
                    self.shown.changed();
                    return;
                };
                let mut greet = p.since.replace(a.seq).is_none();
                if let Some((t2, t3)) = a.timing_us {
                    p.clock.add(clock::Exchange { t1: sent, t2, t3, t4: received });
                }
                let mut played = false;
                if let Some(m) = a.rooms.into_iter().flat_map(|r| r.members).next() {
                    // The serving device may not be polling us. Exchange the stamped names
                    // again when its poll answer changes, even with no playback changes.
                    if m.name != p.member.name {
                        p.member.name = m.name;
                        greet = true;
                    }
                    if m.state != p.member.state {
                        p.received = received;
                        if let Some(library) = m.state.as_ref().filter(|s| !s.library.is_empty() && p.member.state.as_ref().is_none_or(|old| old.library.is_empty())) {
                            if library.library_sources.is_empty() {
                                returned.push(None);
                            } else {
                                returned.extend(library.library_sources.iter().cloned().map(Some));
                            }
                        }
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
                returned.retain(|source| i.catalogs.owner(source).is_none());
                (from, base, greet)
            };
            self.catalogs_returned(&returned);
            self.library_ready.notify();
            if greet {
                self.sync_through(from.clone(), base.clone());
            }
            for (id, op, jam) in commands {
                self.obey(Via::Peer(base.clone()), from.clone(), id, op, jam, received);
            }
            self.follow_active();
            self.shown.changed();
        }
    }

    /// A LAN jam's host's door's answer to this guest's poll, received at `received` (this device's
    /// clock): the jam's room, with the host's state.
    fn took(self: &Arc<Self>, mut a: Answer, received: i64) {
        songs_of_guest(&mut a);
        if let Some(n) = self.naming() {
            n.in_answer(&mut a);
        }
        a.rooms.retain(|r| r.jam);
        let rooms: Vec<&str> = a.rooms.iter().map(|r| r.room.as_str()).collect();
        a.events.retain(|e| rooms.contains(&e.room.as_str()));
        // The door may still list this device from before it restarted: it is never one of the others.
        for r in &mut a.rooms {
            r.members.retain(|m| m.id != self.id);
        }
        {
            let mut i = self.inner.lock();
            i.since = Some(a.seq);
            i.you = a.you;
        }
        self.took_rooms(a.rooms, a.events.into_iter().map(|e| (e.from, e.body)).collect(), received);
    }

    /// The jam this guest is in as its host last said it, received at `received` (this device's clock),
    /// and what the host said to it meanwhile.
    fn took_rooms(self: &Arc<Self>, rooms: Vec<Room>, events: Vec<(String, Body)>, received: i64) {
        let (call, retime, left) = {
            let mut i = self.inner.lock();
            let was = i.joined().and_then(|(_, h)| h).map(|h| (h.id.clone(), i.jam_plays(received)));
            let clock_before = i.timed();
            let timing = i.times_guest();
            for m in rooms.iter().flat_map(|r| &r.members) {
                if let Some(st) = &m.state {
                    i.shared_addresses(st);
                }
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
            for (from, body) in events {
                // A host asks its guests nothing.
                let _ = heard(&mut i, &from, body, received);
            }
            i.rooms = rooms;
            let left = i.passes(was, received);
            if i.timed() != clock_before {
                i.host_clock = ClockSync::default();
                self.timing.notify();
            }
            if let Some((_, Some(host))) = i.joined() {
                i.jam_host = Some(host.name.clone());
            }
            // An admin lets people in too; the songs asked for are the host's to decide.
            let knocking = i.joined_jam().filter(|j| j.members.iter().any(|m| m.id == i.you && m.role == wire::Role::Admin)).map(|j| j.knocking.clone());
            (knocking.and_then(|k| i.heard.news(&k, &[])), timing != i.times_guest(), left)
        };
        if left {
            let me = self.clone();
            self.spawn(async move {
                me.tasks.sleep(Duration::from_micros(MOVES_US as u64)).await;
                me.shown.changed();
            });
        }
        if retime {
            self.retime();
        }
        self.follow_active();
        self.follow_lead();
        self.shown.changed();
        self.called(call);
    }

    /// Takes up the search the app asked for, if it did.
    fn discover_again(self: &Arc<Self>) {
        let on = self.inner.lock().looks_for_active;
        self.clone().set_discovering(on);
    }

    fn set_discovering(self: Arc<Self>, on: bool) {
        {
            let mut i = self.inner.lock();
            let on = on && self.me.kind != DeviceKind::Guest && !i.stopped && i.sight == Sight::Screen && matches!(i.active, Active::Here { .. }) && !i.playing.playing && !i.jams();
            if i.active.discovering() == on {
                return;
            }
            i.active = Active::Here { discovering: on };
            if on {
                i.end_door_poll();
                self.cancel.notify();
            }
            if !i.watching && !i.active.discovering() {
                i.end_peer_polls();
            }
        }
        self.browse_doors();
        self.follow_active();
        self.keep_polling();
    }

    /// Makes `to` the active device (None: this one), and follows it while it is another.
    fn set_active(self: &Arc<Self>, to: Option<String>, how: Becomes) {
        {
            let mut i = self.inner.lock();
            i.handed_at_rev = None;
            if to.is_none() {
                i.kept = None;
            }
            if i.active.mirror().map(|m| &m.id) == to.as_ref() || to.as_deref().is_some_and(|to| i.jams() && i.offer().is_none_or(|o| o.to != to)) {
                return;
            }
            if let Some(offer) = i.hosted_mut().and_then(|h| h.offered.as_mut()).filter(|_| to.is_some()) {
                offer.followed = true;
            }
            let handed = !matches!(how, Becomes::Followed);
            let handed_at = to.as_deref().filter(|_| handed).and_then(|id| i.state_of(id)).map(|(s, _)| (s.instance, s.seq));
            let mirror = to.map(|id| {
                let mut m = Mirrored { handed_at, ..i.mirror_of(id, self.now()) };
                if let Becomes::HandedAs { id, mut state, at, by } = how {
                    let dest = i.state_of(&m.id).map(|(s, _)| s);
                    // The queue goes there; how it plays on and what it played before are that device's own.
                    state.modes = dest.and_then(|s| s.modes.clone());
                    state.previous = dest.and_then(|s| s.previous.clone());
                    let (by, wait) = match by {
                        HandedBy::Here { rev, index, whole } => {
                            // A shortened queue cannot be checked against the original list.
                            let previous = dest.filter(|s| whole && s.received_queue.is_none()).map(|s| s.rev);
                            (None, CastWait::Direct { previous, rev, index })
                        }
                        HandedBy::Device(from) => {
                            let previous = dest.and_then(|s| s.received_queue.as_ref()).filter(|o| o.from == from).map(|o| o.id);
                            (Some(from), CastWait::Forwarded { previous })
                        }
                    };
                    let wait = if i.jams() || i.hosted_there().is_some() { CastWait::Jam } else { wait };
                    let from = by.as_ref().unwrap_or(&self.id);
                    m.pending_cast = Some(Box::new(PendingCast { output: None, until: self.now() + FORESEEN_US, from: from.clone(), command: id, stop_here: by.is_none(), accepted: false, wait }));
                    m.handed(id, state, at, by);
                }
                m
            });
            i.active.set_mirror(mirror);
        }
        self.browse_doors();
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
            (i.times_guest() || i.hosted().is_some()).then_some(i.timing)
        };
        self.timing.notify();
        if let Some(generation) = generation {
            self.spawn(self.clone().keep_time(generation));
        }
    }

    /// While what needs another clock stays the same (`generation`), learns how that clock stands to this
    /// one's: a burst of time exchanges, then one every [`clock::EVERY_US`]. A jam's host and guests
    /// watching or listening learn the sync server's clock in the jam's room, a LAN jam's guests the host's,
    /// through the jam's room. My devices need none of it: each knows the sync server's clock.
    async fn keep_time(self: Arc<Self>, generation: u64) {
        let mut sent = 0;
        let mut last = None;
        loop {
            if sent > 0 {
                let gap = match last {
                    _ if sent < clock::BURST => Duration::from_millis(BURST_GAP_MS),
                    Some(Timed::Server) => room::CLOCK_EVERY,
                    _ => Duration::from_micros(clock::EVERY_US as u64),
                };
                self.wait_timing(gap, |i| i.timing != generation || i.timed() != last).await;
            }
            let target = loop {
                let timing = self.timing.notified();
                {
                    let mut i = self.inner.lock();
                    if i.timing != generation {
                        return;
                    }
                    if let Some(target) = i.wants_time().then(|| i.timed()).flatten() {
                        break target;
                    }
                    // Keep the schedule across a brief gap between guests. If a
                    // sample actually falls due in an empty room, stop until the
                    // next admission and measure afresh then.
                    if i.hosted().is_some() {
                        i.server_clock = ClockSync::default();
                        sent = 0;
                    }
                }
                timing.await;
            };
            // Another clock: its burst again.
            if last.as_ref() != Some(&target) {
                sent = 0;
                last = Some(target.clone());
            }
            sent += 1;
            match target {
                // The room's clock is told as the server tells it: asked again, it is told anew.
                Timed::Server => {
                    if let Some(group) = &self.group {
                        group.jam_time();
                    }
                }
                Timed::Device { id } => {
                    let command = Body::Command { id: self.next_id(), jam: None, op: Box::new(Op::Clock { t1: self.now() }) };
                    self.out(Out::send(Link::Host, Outgoing { to: Some(id), body: Some(command), ..Default::default() }));
                }
            }
        }
    }

    /// Takes the mirrored device's newest state, follows it on to the device it handed its playback to,
    /// lets it go once it is gone, and asks for the next page of its queue.
    fn follow_active(self: &Arc<Self>) {
        // Other devices' states arrived: a lyrics view following one looks again.
        self.client.core.lyrics_moved();
        self.follow_jam_edits();
        self.hear_apart();
        let restored = self.inner.lock().refused_transfer(self.now(), &self.client.core.session);
        if let Some(resume) = restored {
            if resume {
                self.player.apply(Op::Play);
            }
            self.retime();
            self.keep_polling();
            self.publish();
        }
        // Taken back in a task: this may be the thread that draws, and it waits for the database.
        let lapsed = self.inner.lock().offer_lapsed(self.now());
        if lapsed {
            self.timing.notify();
            self.end_foresight();
        }
        self.jam_taken_unheard();
        let gone = {
            let mut i = self.inner.lock();
            let gone = i.active.taking().is_some_and(|t| !i.listed(&t.from));
            if gone { i.active.cancel_taking(); }
            gone
        };
        if gone { self.keep_polling(); }
        let discovered = {
            let mut i = self.inner.lock();
            let to = if i.active.discovering() && !i.playing.playing && !i.jams() {
                i.peers.iter().map(|p| &p.member).chain(&i.group)
                    // Keep an existing mirror through a drop, but start a new one only if we can reach the player.
                    .filter(|m| !i.away.contains_key(&m.id) || i.link_to(&m.id).is_some())
                    .find(|m| !i.apart.has(&m.id) && i.state_of(&m.id).is_some_and(|(s, _)| s.playing && s.index.is_some() && !i.before_handing_here(&self.id, &m.id, s)))
                    .map(|m| m.id.clone())
            } else {
                None
            };
            let discovered = to.is_some();
            if let Some(id) = to {
                i.active = Active::There(i.mirror_of(id, self.now()));
                if !i.watching {
                    i.end_peer_polls();
                }
            }
            discovered
        };
        if discovered {
            self.browse_doors();
            self.retime();
            self.keep_polling();
        }
        let mut page = None;
        let mut pressed = Vec::new();
        let mut stop_cast = false;
        let mut gone = None;
        let mut liked = Vec::new();
        let next = {
            let mut i = self.inner.lock();
            let Some(id) = i.active.mirror().map(|m| m.id.clone()) else { return };
            if !i.listed(&id) {
                let left = i.active.mirror_mut().and_then(|m| m.left(self.now(), || self.own_queue()));
                i.mirror_went();
                drop(i);
                self.retime();
                self.keep_polling();
                self.discover_again();
                if let Some(left) = left {
                    self.keep_left(left);
                }
                return;
            }
            let heard = i.state_of(&id).map(|(s, at)| (s.clone(), at.unwrap_or_else(|| self.now())));
            let me = self.id.clone();
            let clock = heard.as_ref().and_then(|(st, _)| i.player_clock(&id, st, self.sync_clock(), self.now()));
            // While its playback comes here (asked for, or handed and not yet in the player), the device's
            // state saying it handed it here shows as the queue playing here, not as a pause on the way.
            let coming = i.active.taking().is_some() || i.handed_at_rev.is_some();
            let m = i.active.mirror_mut().expect("mirrored");
            if let (Some((st, _)), Some(last)) = (&heard, m.last()) {
                liked = liked_since(last, st);
            }
            let moved = match heard {
                Some((st, _)) if coming && st.handed_to.as_deref() == Some(me.as_str()) => None,
                Some((st, at)) if m.heard(&st, at, &me, clock) => {
                    // It may have started or stopped playing: the time keeper looks again.
                    self.timing.notify();
                    let newer = m.handed_at.is_none_or(|h| (st.instance, st.seq) > h);
                    st.handed_to.filter(|to| *to != me && *to != id && newer)
                }
                _ => None,
            };
            // It handed its music to a device this one is disconnected from: not followed there.
            let moved = moved.filter(|to| !i.apart.has(to));
            let m = i.active.mirror_mut().expect("mirrored");
            if moved.is_none() {
                if let Some((from, count)) = m.wanted() {
                    m.asking = Some((from, self.now() + FORESEEN_US));
                    page = Some((id.clone(), Op::Page { from, count, waits: true, since: m.since }));
                }
                for (press, op) in m.released() {
                    match op {
                        Some(op) => pressed.push((press, id.clone(), op)),
                        None => gone = Some(id.clone()),
                    }
                }
                if let Some(pending) = i.take_cast(self.now(), &self.client.core.session) {
                    stop_cast = pending.stop_here;
                    if let Some(output) = pending.output {
                        pressed.push((i.next_id(), id.clone(), Op::CastTo { output }));
                    }
                }
            }
            moved
        };
        if stop_cast { self.player.stop_cast(); }
        self.marked(liked, MarkOrigin::Mirror);
        if let Some(to) = next {
            return self.set_active(Some(to), Becomes::Handed);
        }
        if let Some((id, op)) = page {
            // The relay takes so many messages a minute: past them it would drop a press too.
            let far = matches!(self.inner.lock().link_to(&id), Some(Link::Group(_)));
            match self.group.as_ref().filter(|_| far).and_then(|g| g.page_wait_ms()) {
                Some(ms) => {
                    if let Some(m) = self.inner.lock().active.mirror_mut().filter(|m| m.id == id) {
                        (m.asking, m.resting) = (None, Some(self.now() + i64::from(ms) * 1_000));
                    }
                    self.end_foresight();
                }
                None => self.clone().send(id, op),
            }
        }
        for (press, id, op) in pressed {
            self.clone().command(press, id, op);
        }
        // Last: a command sent takes the refusal before it away.
        if let Some(id) = gone {
            self.inner.lock().refused.insert(id, Refusal::Stale);
            self.shown.changed();
        }
    }

    /// The device mirrored went, and nothing else plays: the queue it showed stays in this device's player,
    /// paused, unless its songs cannot play without that device.
    fn keep_left(&self, mut left: Op) {
        let Op::Replace { songs, .. } = &mut left else { return };
        // The device only said what a screen shows of them: what is known of a song here says more.
        let session = &self.client.core.session;
        for song in songs.iter_mut() {
            if let Some(known) = session.song(&crate::Keyed::key(song)) {
                *song = known;
            }
        }
        // A station, or a song of a public link, plays by its address, which only the device that is gone had.
        if songs.iter().any(|s| (crate::is_radio(&s.id) || nori_model::is_shared(&s.id)) && s.path.is_none()) {
            return;
        }
        {
            let mut i = self.inner.lock();
            if i.stopped || i.playing.playing || i.jams() || i.joined().is_some() || !matches!(i.active, Active::Here { .. }) || !self.plays_alone(songs) {
                return;
            }
            // Its own from here on: whoever this one handed its playback to before is not followed to.
            i.handed_to = None;
        }
        self.player.apply(left);
    }

    fn own_queue(&self) -> OwnQueue {
        self.client.core.session.marked(|p, marks| OwnQueue { songs: p.ids().to_vec(), order: p.lit().then(|| p.play_order().map(|i| i as u32).collect()), marks })
    }

    /// Whether every one of `songs` opens here with no other device's help: none is a paired device's file,
    /// or of a source this profile does not have.
    fn plays_alone(&self, songs: &[Song]) -> bool {
        use crate::settings::ServerKind;
        let core = &self.client.core;
        let elsewhere = |id: &str| nori_sync::imported_files(&core.session.settings, id);
        match core.kind() {
            ServerKind::Local => !elsewhere(&self.profile),
            _ => {
                let sources: HashSet<&str> = songs.iter().filter_map(|s| s.source.as_deref()).collect();
                sources.into_iter().all(|id| core.source(id).is_some_and(|c| c.core.kind() != ServerKind::Local || !elsewhere(id)))
            }
        }
    }

    /// Carries out a command, received at `received` (this device's clock), and answers it.
    fn obey(self: &Arc<Self>, via: Via, from: String, id: u64, op: Op, jam: Option<String>, received: i64) {
        let naming = if matches!(via, Via::Jam(_) | Via::LanJam) { Naming::of(&self.client) } else { self.naming() };
        let op = match naming {
            Some(n) => n.in_op(op),
            None => op,
        };
        let body = match op {
            Op::LibraryMarks { marks } => {
                let allowed = matches!(via, Via::Door) && !self.inner.lock().stopped
                    && self.client.core.session.settings.with_effective(|p| p.remote_control).unwrap_or(false);
                let refusal = if allowed {
                    self.marked(marks, MarkOrigin::Peer);
                    self.publish();
                    None
                } else {
                    Some(Refusal::NotAllowed)
                };
                Body::Ack { id, refusal }
            }
            Op::Clock { t1 } => Body::Clock { t1, t2: received, t3: self.now() },
            Op::Page { from: turn, count, waits, since } if !matches!(via, Via::Jam(_) | Via::LanJam) => {
                let mut q = self.read_queue(|_, len| {
                    let start = (turn as usize).min(len);
                    start..(turn.saturating_add(count.min(PAGE_MAX)) as usize).min(len)
                });
                let order = self.order_read(q.rev);
                let edit = since.zip(order).and_then(|(since, order)| self.edit_since(since, &order));
                let digest = since.filter(|&s| s == q.rev || edit.is_some()).and_then(|_| self.digest_at(q.rev));
                if edit.is_some() {
                    // The rest it has.
                    q.entries.truncate(1);
                }
                Body::Page { id, rev: q.rev, from: turn, entries: q.entries, digest, edit, waits }
            }
            op => {
                let taken = Obeyed { from: from.clone(), id };
                let asks = matches!(&op, Op::Transfer { to, .. } if *to == from);
                {
                    let mut i = self.inner.lock();
                    if let Some((_, outcome)) = i.taken.iter_mut().find(|(t, _)| *t == taken) {
                        match outcome {
                            Outcome::Pending(retry) => *retry = Some(via),
                            Outcome::Done(refusal) => {
                                let refusal = *refusal;
                                drop(i);
                                self.answer_again(via, from, id, refusal, asks);
                            }
                        }
                        return;
                    }
                    if i.taken.len() == TAKEN_KEPT {
                        i.taken.pop_front();
                    }
                    i.taken.push_back((taken.clone(), Outcome::Pending(None)));
                }
                let refusal = self.carry_out(&via, &from, id, op, jam.as_deref()).err();
                let retry = {
                    let mut i = self.inner.lock();
                    let retry = i.taken.iter_mut().find(|(t, _)| *t == taken).and_then(|(_, outcome)| {
                        match std::mem::replace(outcome, Outcome::Done(refusal)) {
                            Outcome::Pending(retry) => retry,
                            Outcome::Done(_) => None,
                        }
                    });
                    // A door signs no answer. A forged command in one must not
                    // prevent a genuine command with the same id from arriving.
                    if refusal.is_some() && matches!(via, Via::Peer(_)) {
                        i.taken.retain(|(t, _)| *t != taken);
                    }
                    retry
                };
                if let Some(retry) = retry {
                    self.answer_again(retry, from.clone(), id, refusal, asks);
                }
                if let Some(why) = refusal {
                    // A guest's could fill the log.
                    if !matches!(via, Via::Jam(_) | Via::LanJam) {
                        crate::alog::info(&format!("remote: refused a command of {from}: {why:?}"));
                    }
                }
                Body::Ack { id, refusal }
            }
        };
        self.answer_to(via, from, body);
    }

    fn answer_again(&self, via: Via, from: String, id: u64, refusal: Option<Refusal>, asks: bool) {
        if asks && refusal.is_none() {
            // The queue was lost on its way to the device that asked for it.
            let handed = self.inner.lock().handed.as_ref().filter(|h| h.to == from && h.asked == id).map(|h| h.body.clone());
            if let Some(command) = handed {
                self.answer_to(via.clone(), from.clone(), command);
            }
        }
        self.answer_to(via, from, Body::Ack { id, refusal });
    }

    /// Whether a command said at `at`, by its sayer's clock, waited in this device's connection or at its
    /// door while it slept and is too old to carry out: a computer must not start to play when it is
    /// opened. Clocks can be wrong: only what is heard right after a silence is judged, by how far behind
    /// `from`'s clock stood before.
    fn outlived(&self, from: &str, op: &Op, at: Option<i64>) -> bool {
        let Some(at) = at else { return false };
        let now = self.tasks.unix_ms();
        let mut i = self.inner.lock();
        if now - i.commanded > OUTLIVED_MS {
            i.woken = now;
        }
        i.commanded = now;
        let behind = now - at;
        if now - i.woken < WOKEN_MS && behind - i.behind.get(from).copied().unwrap_or(0) > OUTLIVED_MS {
            return op.plays();
        }
        i.behind.insert(from.to_string(), behind);
        false
    }

    fn answer_to(&self, via: Via, to: String, body: Body) {
        let body = match self.naming() {
            Some(n) => n.out_body(body),
            None => body,
        };
        match via {
            Via::Group => {
                if let Some(device) = self.inner.lock().route(&to) {
                    self.out(Out::send(Link::Group(device), Outgoing { to: Some(to), body: Some(body), ..Default::default() }));
                }
            }
            Via::Jam(member) => {
                if let Body::Ack { id, refusal } = body {
                    self.jam_tell(Some(member), &wire::JamSaid::Ack { to, id, refusal });
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Via::Door | Via::LanJam => {
                if let Some(d) = &self.inner.lock().door {
                    d.reply(&to, body);
                }
            }
            #[cfg(target_arch = "wasm32")]
            Via::Door | Via::LanJam => {}
            Via::Peer(base) => {
                let then = self.inner.lock().route(&to);
                self.out(Out::send(Link::Lan { base, then }, Outgoing { to: Some(to), body: Some(body), ..Default::default() }));
            }
        }
    }

    fn carry_out(self: &Arc<Self>, via: &Via, from: &str, id: u64, mut op: Op, session: Option<&str>) -> Result<(), Refusal> {
        // A door signs no answer. The one command a device sends in one is the queue it was asked for.
        if matches!(via, Via::Peer(_)) && !matches!(op, Op::Replace { transfer: Some(_), .. }) {
            return Err(Refusal::NotAllowed);
        }
        let in_jam = matches!(via, Via::Jam(_) | Via::LanJam);
        // Only the account's own devices name an address to play from ([`Remote::prepare_song`]): a jam
        // member's could be any this device reaches.
        if in_jam {
            each_song(&mut op, |s| s.path = None);
        } else {
            // A controller can queue a row from its mirror. The row omits the stream address,
            // so keep the one already playing here when registering that song again.
            let mut missing = false;
            each_song(&mut op, |song| {
                if nori_model::is_shared(&song.id) {
                    let path = song.path.take().or_else(|| self.client.core.session.song(&crate::Keyed::key(song))?.path);
                    song.path = crate::share::stream_of(&song.id, path);
                    missing |= song.path.is_none();
                }
            });
            if missing {
                return Err(Refusal::OtherSource);
            }
        }
        let of_jam = is_jam(&op) || matches!(op, Op::JamSet { .. } | Op::JamEnd);
        if in_jam && self.inner.lock().offer().is_some() {
            return Err(Refusal::Stale);
        }
        if of_jam {
            let mut i = self.inner.lock();
            let h = i.hosted_mut().ok_or(Refusal::Unknown)?;
            // The same device may have opened a different jam with the same request numbers.
            // Compare and act under one lock, including for a command held during handoff.
            if session.is_some_and(|s| s != h.jam.session) {
                return Err(Refusal::Stale);
            }
            if let Some(offer) = &mut h.offered {
                if in_jam {
                    return Err(Refusal::Stale);
                }
                offer.actions.push(op);
                return Ok(());
            }
            match op {
                Op::JamSet { .. } | Op::JamEnd if in_jam => return Err(Refusal::NotAllowed),
                Op::JamSet { change } => {
                    self.change_jam(i, change);
                    return Ok(());
                }
                Op::JamEnd => {
                    let hosted = self.drop_hosted(&mut i, true);
                    drop(i);
                    if let Some(hosted) = hosted { self.hosted_dropped(hosted); }
                    self.publish();
                    return Ok(());
                }
                _ => {}
            }
            let kick = match &op {
                Op::Kick { member } => Some(member.clone()),
                _ => None,
            };
            let by = if in_jam { By::Member(from) } else { By::Host };
            let song = h.jam.apply(by, op)?;
            if let Some(song) = &song {
                h.requested(std::slice::from_ref(song), self.client.core.session.playlist(|p| p.last_seq()));
            }
            let room = h.jam.room.clone();
            drop(i);
            if let Some(song) = song {
                self.player.apply(Op::Add { songs: vec![song], next: false });
            }
            if let Some(member) = kick {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(door) = &self.inner.lock().door { door.kick(&member); }
                if room != LAN_JAM { self.sent_out(&member); }
            }
            self.publish();
            return Ok(());
        }
        let sender = if in_jam {
            let role = self.inner.lock().hosted().and_then(|h| h.jam.role(By::Member(from)));
            Sender::Member(role.ok_or(Refusal::NotAllowed)?)
        } else {
            Sender::Owner
        };
        let (rev, len) = self.client.core.session.playlist(|p| (p.rev(), p.len() as u32));
        admit(&op, sender, rev, len)?;
        if matches!(&op, Op::QueueMode { name, value } if !crate::settings_model::is_queue_mode(name, value)) {
            return Err(Refusal::Unknown);
        }
        if in_jam {
            let mut i = self.inner.lock();
            let h = i.hosted_mut().ok_or(Refusal::Unknown)?;
            match &op {
                Op::Add { songs, .. } => {
                    h.jam.queue_songs(By::Member(from), songs)?;
                    h.requested(songs, self.client.core.session.playlist(|p| p.last_seq()));
                }
                Op::Restore { song, .. } if nori_model::is_shared(&song.id) => return Err(Refusal::NotAllowed),
                Op::Replace { songs, .. } => {
                    for song in songs {
                        h.jam.may_request(By::Member(from), song)?;
                    }
                }
                _ => {}
            }
        }
        // Read before anything changes here: refused, the jam and its queue stay where they are.
        let jam = match &mut op {
            Op::Replace { jam, .. } if in_jam && jam.is_some() => return Err(Refusal::NotAllowed),
            Op::Replace { jam, .. } => jam.take().map(|sealed| self.opened_jam(id, &sealed)).transpose()?,
            _ => None,
        };
        if let Op::Replace { transfer, .. } = &op {
            let mut i = self.inner.lock();
            if let Some(request) = transfer {
                if !i.active.taking().is_some_and(|t| t.from == from && t.id == *request) {
                    return Err(Refusal::Stale);
                }
            }
            // Older peers omit the request ID. Only the device we asked can inherit
            // a held Play, even if another device sends its queue first.
            let requested = i.active.taking().filter(|t| t.from == from);
            let stale = requested.is_some_and(|t| t.rev != rev);
            let held = requested.is_some_and(|t| t.held);
            let cancelled = i.active.cancel_taking();
            // The device it comes from shows until the player has it, with no gap after the wait ends.
            if !stale {
                i.handed_at_rev = Some(rev);
            }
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
        // Before the queue: a jam that can't be taken any more leaves what plays here alone.
        let took = jam.is_some();
        if let Some(jam) = jam {
            // Its guests hear the music on: the player starts it where they are then.
            if let (Op::Replace { songs, index, position_ms, play: true, mix: None, .. }, Some(since)) = (&mut op, jam.guests_wait(self.server_now(), self.tasks.unix_ms())) {
                let length = songs.get(*index as usize).map_or(0, |s| i64::from(s.duration) * 1_000);
                let ms = *position_ms + since;
                if ms < length {
                    crate::alog::info(&format!("remote: handed over {since} ms ago, the jam's song is at {ms} ms now, not {position_ms}"));
                    *position_ms = ms;
                    self.client.core.session.runs_on_from(ms);
                }
            }
            if let Err(why) = self.take_jam(jam) {
                self.inner.lock().handed_at_rev = None;
                return Err(why);
            }
        }
        // Said with the next state published, which shows what the player made of it.
        if !in_jam {
            let mut i = self.inner.lock();
            i.obeyed.retain(|o| o.from != from);
            i.obeyed.push(Obeyed { from: from.to_string(), id });
        }
        match op {
            Op::Transfer { to, listen_handoff, sources, takes_jam } => {
                let transfer = (to == from).then_some(id);
                self.transfer(via, from, to, transfer, Asks { listen_handoff, sources: &sources, takes_jam })?;
            }
            Op::LyricsTiming { song, dir } => self.client.core.lyrics_retime(crate::ItemKey::own(song), dir),
            op => {
                // A queue sent here plays here: this is the active device.
                let replaced = matches!(op, Op::Replace { .. });
                if let Op::Replace { listen, songs, index, mix, .. } = &op {
                    crate::alog::info(&format!("remote: {} songs to play here from {from}", songs.len()));
                    // Before the song starts: its ending mixes by the plan it came with.
                    if let Some(m) = mix {
                        if let (Some(from), Ok(plan)) = (songs.get(m.from as usize), serde_json::from_str::<TransitionPlan>(&m.plan)) {
                            self.client.core.session.planner.handed(&crate::Keyed::key(from), &crate::ItemKey::own(&m.into), &plan);
                        }
                    }
                    self.client.core.session.receive_listen(listen.clone(), songs.get(*index as usize));
                    let mut i = self.inner.lock();
                    i.handed_to = None;
                    i.received_queue = (!in_jam).then(|| (Obeyed { from: from.to_string(), id }, rev));
                    i.handed_by = i.state_of(from).map(|(s, _)| (from.to_string(), (s.instance, s.seq)));
                }
                // A jam whose host had no queue plays on with the one here.
                if took && matches!(&op, Op::Replace { songs, .. } if songs.is_empty()) {
                    self.set_active(None, Becomes::Followed);
                } else {
                    self.player.apply(op);
                }
                if took {
                    self.publish();
                }
                // Once the player has the queue, which it may take later than now.
                if replaced {
                    self.switch_once_handed();
                }
            }
        }
        Ok(())
    }

    /// Only the owner can interpret a file path. Send the library ID and opaque picture.
    fn prepare_song(&self, song: &mut Song) {
        // A station's path, and that of a song of a public link, is all there is to play it by.
        if nori_model::is_shared(&song.id) {
            song.path = crate::share::stream_of(&song.id, song.path.take());
        } else if !crate::is_radio(&song.id) {
            song.path = None;
        }
        crate::providers::hosted::remote_art(&self.client.core, &song.source, crate::db::ItemKind::Song, &song.id, &mut song.cover_art);
    }

    /// How many bytes of songs reach another device in one command ([`fitted`]).
    fn songs_most(&self) -> usize {
        if self.sync_clock().is_some() { SONGS_MOST } else { SONGS_MOST_AT_DOOR }
    }

    /// Sends `op` to device `device` as command `id`.
    fn command(self: Arc<Self>, id: u64, device: String, op: Op) {
        self.command_for(id, device, op, None);
    }

    fn command_for(self: Arc<Self>, id: u64, device: String, op: Op, jam: Option<String>) {
        let placed = match self.inner.lock().active.mirror_mut().filter(|m| m.id == device) {
            Some(m) => m.placed(id, op),
            None => Some(op),
        };
        let Some(op) = placed else { return self.shown.changed() };
        // Foreseen as named here, sent as the device names it.
        let mut sent = op.clone();
        each_song(&mut sent, |s| self.prepare_song(s));
        if let Some(n) = self.naming() { sent = n.out_op(sent); }
        sent = fitted(sent, self.songs_most());
        if let Op::Add { songs, .. } | Op::Replace { songs, .. } = &sent {
            if self.refuse_other_source(&device, Some(songs)) {
                return;
            }
            if let Some(why) = self.refused_songs(&device, songs) {
                return self.refused_by(&device, why);
            }
        }
        let mut foreseen = false;
        let link = {
            let mut i = self.inner.lock();
            if let Some(m) = i.active.mirror_mut().filter(|m| m.id == device) {
                match op {
                    Op::Remove { index, rev } => {
                        let song = m.pages.iter().flatten().find(|e| e.index == index).map(Entry::song);
                        m.taken.extend(song.map(|s| (s, index)));
                        m.removed = Some((id, rev, index));
                    }
                    Op::Clear => m.cleared = true,
                    _ => {}
                }
                m.foresee(id, &op, self.now());
                // A play foreseen starts the time keeper, and a foresight ends on time.
                self.timing.notify();
                foreseen = true;
            }
            if matches!(op, Op::Pause) {
                if let Some(offer) = i.hosted_mut().and_then(|h| h.offered.as_mut()).filter(|o| o.to == device) {
                    offer.resume = false;
                }
            }
            i.refused.remove(&device);
            let link = i.link_to(&device);
            // A page is asked for again by itself, and one that waits its turn is no device gone silent.
            let far = !matches!(sent, Op::Page { .. }) && i.keep_unanswered(&device, id, link.as_ref(), &sent, jam.as_deref(), self.now());
            (link, far)
        };
        if foreseen {
            self.end_foresight();
        }
        let (link, far) = link;
        if far {
            self.end_away();
        }
        self.acted(far, link.is_some().then_some(id));
        if let Some(link) = link {
            self.out(Out::send(link, Outgoing { to: Some(device), body: Some(Body::Command { id, jam, op: Box::new(sent) }), ..Default::default() }));
        }
        self.shown.changed();
    }

    /// Takes the playback back here: the previous device goes on being shown until it answers with its
    /// queue, for [`FORESEEN_US`] at most, so one that is gone holds the controls no longer than that.
    /// The host's songs don't open here: this guest stops playing along and shows only the jam.
    pub(crate) fn cannot_listen(self: Arc<Self>) {
        {
            let mut i = self.inner.lock();
            let GuestJam::Listening { refused, .. } = &mut i.guest else { return };
            if *refused {
                return;
            }
            *refused = true;
        }
        self.follow_lead();
        self.shown.changed();
    }

    fn naming(&self) -> Option<Naming> {
        let mut names = Naming::of(&self.client)?;
        if let Some(sync) = &self.group {
            let members = self.client.core.others().into_iter()
                .filter(|(_, c)| c.core.rules().remote)
                .map(|(id, _)| id);
            names.sources = sync.remote_sources(&self.profile, members);
        }
        Some(names)
    }

    /// Whether songs handed between this device and device `id` would not play on the other (as its last
    /// state says): they are refused here, as the device would ([`songs_refused`]).
    fn refuse_other_source(&self, id: &str, sending: Option<&[Song]>) -> bool {
        let kind = speaker(&self.client).core.kind();
        if kind == crate::settings::ServerKind::Local && self.file_route(id, None) {
            return false;
        }
        let mut i = self.inner.lock();
        let state = i.state_of(id).map(|(s, _)| s);
        let refused = state.filter(|s| s.sources.is_empty() || !self.client.core.is_group()).and_then(|s| s.source.as_deref()).and_then(|there| songs_refused(&kind, there));
        if let Some(r) = refused {
            // A public link needs neither profile's library. A partial mirror cannot vouch for
            // the rest of the queue, unless the file owner checks it too ([`Self::transfer`]).
            let public = match sending {
                Some(songs) => only_public(songs),
                None => state.is_some_and(|s| {
                    let owner_checks = s.source.as_deref() == Some(crate::settings::ServerKind::Local.id());
                    (owner_checks || s.entries.len() == s.len as usize) && !s.entries.is_empty() && s.entries.iter().all(|e| nori_model::is_shared(&e.id))
                }),
            };
            if public {
                return false;
            }
            i.refused.insert(id.to_string(), r);
            drop(i);
            self.shown.changed();
        }
        refused.is_some()
    }

    // Check the whole queue before pausing. A device with an older client, a missing plugin or a
    // disabled member must never be given a song it would play from another library.
    fn accepts_sources(&self, id: &str, songs: &[Song]) -> bool {
        let i = self.inner.lock();
        let there = i.state_of(id).map(|(s, _)| &s.sources);
        songs.iter().filter_map(|s| s.source.as_deref()).all(|source| {
            source.starts_with("sync:") && there.is_some_and(|sources| sources.iter().any(|s| s.shared == source))
        })
    }

    fn refused_songs(&self, id: &str, songs: &[Song]) -> Option<Refusal> {
        if !self.accepts_sources(id, songs) {
            Some(Refusal::OtherSource)
        } else if !self.files_reachable(id, songs) {
            Some(Refusal::DeviceFiles)
        } else {
            None
        }
    }

    fn pull(self: &Arc<Self>, from: String) {
        if self.refuse_other_source(&from, None) {
            return;
        }
        let stays = self.inner.lock().jam_stays_at(&from, None);
        if let Some(why) = stays {
            return self.refused_by(&from, why);
        }
        let id = self.next_id();
        let rev = self.client.core.session.playlist(|p| p.rev());
        let sources = self.naming().into_iter().flat_map(|n| n.sources.into_iter().map(|(_, shared)| shared)).collect();
        let op = Op::Transfer { to: self.id.clone(), listen_handoff: true, sources, takes_jam: true };
        let (link, far) = {
            let mut i = self.inner.lock();
            let link = i.link_to(&from);
            let far = i.keep_unanswered(&from, id, link.as_ref(), &op, None, self.now());
            if link.is_none() && !far {
                return;
            }
            i.active.take_back(PendingTransfer { from: from.clone(), id, rev, held: false });
            (link, far)
        };
        if far {
            self.end_away();
        }
        self.acted(far, link.is_some().then_some(id));
        if let Some(link) = link {
            self.out(Out::send(link, Outgoing { to: Some(from), body: Some(Body::Command { id, jam: None, op: Box::new(op) }), ..Default::default() }));
        }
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
    /// Refused, where `to` asked for it itself and can't play a song of the queue (another of the
    /// profile's sources'): told why, it stays here.
    fn transfer(self: &Arc<Self>, via: &Via, from: &str, to: String, transfer: Option<u64>, asks: Asks) -> Result<(), Refusal> {
        let Asks { listen_handoff, sources, takes_jam } = asks;
        let hosts = to != self.id && self.inner.lock().jams();
        if hosts {
            let i = self.inner.lock();
            if i.offer().is_some() {
                return Err(Refusal::Stale);
            }
            if let Some(why) = i.jam_stays(&to, to == from && takes_jam) {
                // One asking with an older nori knows none of the jam's reasons.
                return Err(if from == self.id || takes_jam { why } else { Refusal::NotAllowed });
            }
        }
        let link = match to == from {
            true => None,
            false => Some(self.inner.lock().link_to(&to).ok_or(Refusal::Unknown)?),
        };
        let session = &self.client.core.session;
        // A weighted shuffle's list is already in play order: shown shuffled, it goes as that order.
        let (entries, index, order, shuffle, repeat, rev, marks) = session.marked(|p, marks| {
            let entries: Vec<_> = p.ids().iter().cloned().zip(p.seqs().iter().copied()).collect();
            (entries, p.current(), p.lit().then(|| p.play_order().map(|i| i as u32).collect()), p.lit(), p.repeat(), p.rev(), marks)
        });
        let Some(current) = index.or(hosts.then_some(0)) else {
            // The queue may have cleared since the controller saw it. An
            // acknowledgment without a queue would leave it waiting.
            return if from == self.id { Ok(()) } else { Err(Refusal::Stale) };
        };
        let naming = self.naming();
        let songs: Vec<Song> = entries
            .iter()
            .map(|(id, _)| {
                let mut song = session.song(id).unwrap_or_else(|| Song::only_key(id.clone()));
                self.prepare_song(&mut song);
                if let Some(n) = &naming {
                    n.out_song(&mut song);
                }
                song
            })
            .collect();
        if songs.iter().any(|s| nori_model::is_shared(&s.id) && s.path.is_none()) {
            return Err(Refusal::OtherSource);
        }
        if to == from && !self.files_reachable(&to, &songs) { return Err(Refusal::DeviceFiles) }
        if to == from && songs.iter().filter_map(|s| s.source.as_ref()).any(|s| !s.starts_with("sync:") || !sources.contains(s)) {
            return Err(Refusal::OtherSource);
        }
        if to != from {
            if let Some(why) = self.refused_songs(&to, &songs) {
                return Err(why);
            }
        }
        let id = self.next_id();
        let (playing, index, position_ms, mix, handed) = {
            let i = self.inner.lock();
            let shown = DeviceState { handed_to: None, obeyed: Vec::new(), ..self.state_now(&i) };
            let mixed_out_of = i.playing.mix_from.filter(|&from| i.playing.mixing && (from as usize) < entries.len());
            let (index, position_ms, mix) = match mixed_out_of {
                Some(from) => {
                    let mix = session.planner.made(entries[from as usize].1).flatten().and_then(|plan| mix_of(from, &plan));
                    let elapsed = if shown.playing && !shown.buffering { i.since_played_ms(self.now()) } else { 0.0 };
                    let ms = nori_remote::run_on(i.playing.mix_position_ms, elapsed, i.playing.mix_rate.into(), songs[from as usize].duration);
                    (from, ms, mix)
                }
                // The engine can already be on the next entry while its queue
                // event still waits for the client. Keep position and index together.
                None => (shown.index.unwrap_or(current as u32), shown.position_ms, None),
            };
            (i.playing.playing, index, position_ms, mix, shown)
        };
        // A large queue may travel only in part. Give the Jam the same list indexes
        // as the queue that arrives, without changing the original host's copy.
        let mut kept = None;
        let op = Op::Replace { songs, index, position_ms, play: playing, order, shuffle, repeat, transfer, listen: None, mix, marks: Some(marks), jam: None };
        let mut op = fitted_with(op, self.songs_most(), !hosts, |rows| {
            if hosts && rows.contains(&false) { kept = Some(rows.to_vec()); }
        });
        let Op::Replace { jam, listen, marks, songs, .. } = &mut op else { unreachable!() };
        let whole = songs.len() == entries.len();
        if hosts {
            *jam = Some(self.offer_jam(&to, id, kept.as_deref()).ok_or(Refusal::NotAllowed)?);
        }
        {
            let mut i = self.inner.lock();
            i.handed_to = Some(to.clone());
            i.refused.remove(&to);
        }
        let accepts_listen = (to == from && listen_handoff) || {
            let i = self.inner.lock();
            i.peers.iter().map(|p| &p.member).chain(&i.group)
                .any(|m| m.id == to && m.state.as_ref().is_some_and(|s| s.listen_handoff))
        };
        *listen = entries.get(index as usize).filter(|_| accepts_listen)
            .and_then(|(key, _)| session.hand_listen(id, key, self.now() / 1_000));
        if let (Some(n), Some(page)) = (&naming, marks.as_mut().and_then(|m| m.origin.as_mut())) {
            n.page(page, Naming::out_source);
        }
        // The far way it is said again until the device answers, and one that never does is let go of: the
        // queue is here still.
        let far = link.is_some() && self.inner.lock().keep_unanswered(&to, id, link.as_ref(), &op, None, self.now());
        let command = Body::Command { id, jam: None, op: Box::new(op) };
        // A nearby player can answer before the sender finishes pausing.
        // Install the mirror and queue the pause before it can reply.
        let at = handed.at_us.unwrap_or_else(|| self.now());
        self.set_active(Some(to.clone()), Becomes::HandedAs { id, state: Box::new(handed), at, by: HandedBy::Here { rev, index, whole } });
        self.player.apply(Op::Pause);
        if to == from {
            self.inner.lock().handed = transfer.map(|asked| Handed { to: to.clone(), asked, command: id, body: command.clone() });
            self.answer_to(via.clone(), to.clone(), command);
        } else if let Some(link) = link {
            self.out(Out::send(link, Outgoing { to: Some(to.clone()), body: Some(command), ..Default::default() }));
        }
        crate::alog::info(&format!("remote: playback handed to {to}"));
        self.end_foresight();
        if far {
            self.end_away();
        }
        self.acted(far, Some(id));
        self.shown.changed();
        self.publish();
        Ok(())
    }

    /// The songs at the turns of the play order `span` picks (from where the song heard is, and how many
    /// there are), with the queue's revision, length, shuffle and repeat.
    fn read_queue(&self, span: impl FnOnce(Option<usize>, usize) -> Range<usize>) -> QueueRead {
        self.read_queue_at(&self.inner.lock(), span)
    }

    /// The order of the queue at `rev`, kept to tell the device reading it what changed once it asks again;
    /// None when it changed meanwhile.
    fn order_read(&self, rev: u64) -> Option<edits::Order> {
        let mut i = self.inner.lock();
        if let Some(order) = i.orders.iter().find(|o| o.rev == rev) {
            return Some(order.clone());
        }
        let order = self.client.core.session.playlist(|p| (p.rev() == rev).then(|| edits::Order { rev, seqs: p.seqs().clone(), turns: p.shuffle_order().map(|o| o.iter().map(|&i| i as u32).collect()) }))?;
        if i.orders.len() == ORDERS_KEPT {
            i.orders.pop_front();
        }
        i.orders.push_back(order.clone());
        Some(order)
    }

    /// What led from the queue as a device read it at revision `since` to `now`; None when that is not known,
    /// is more than its pages cost, or the queue changed meanwhile.
    fn edit_since(&self, since: u64, now: &edits::Order) -> Option<Edited> {
        let was = self.inner.lock().orders.iter().find(|o| o.rev == since && since != now.rev).cloned()?;
        let edits::Changed { gone, came: turns } = edits::changed(&was, now);
        if turns.len() > EDIT_COMES || turns.len() * 2 > now.seqs.len() || gone.len() > EDIT_GOES {
            return None;
        }
        let mut came = Vec::with_capacity(turns.len());
        for run in turns.chunk_by(|a, b| a + 1 == *b) {
            let q = self.read_queue(|_, len| (run[0] as usize).min(len)..(run[0] as usize + run.len()).min(len));
            if q.rev != now.rev {
                return None;
            }
            came.extend(q.entries);
        }
        Some(Edited { gone, came })
    }

    /// The digest of the queue at `rev`; None when it changed meanwhile. The whole queue is looked at, so this
    /// is for a device that asks alone.
    fn digest_at(&self, rev: u64) -> Option<u64> {
        let mut digest = nori_remote::digest::Digest::default();
        let page = PAGE_MAX as usize;
        for from in (0..).step_by(page) {
            let q = self.read_queue(|_, len| from.min(len)..(from + page).min(len));
            if q.rev != rev {
                return None;
            }
            q.entries.iter().for_each(|e| digest.add(e));
            if from + page >= q.len as usize {
                break;
            }
        }
        Some(digest.end())
    }

    fn read_queue_at(&self, i: &Inner, span: impl FnOnce(Option<usize>, usize) -> Range<usize>) -> QueueRead {
        let session = &self.client.core.session;
        let playing = i.playing;
        let jam = i.hosted().map(|h| &h.credits);
        let (mut entries, index, rev, len, shuffle, repeat) = session.playlist(|p| {
            let current = playing.heard_in(p).or(p.current());
            let at = current.and_then(|c| p.play_order().position(|o| o == c));
            let r = span(at, p.play_order().count());
            let entries: Vec<Entry> = session.store(|s| {
                p.play_order()
                    .skip(r.start)
                    .take(r.len())
                    .zip(r.start..)
                    .map(|(i, turn)| {
                        let id = &p.ids()[i];
                        let by = jam.and_then(|j| j.by_seq.get(&p.seqs()[i]).cloned());
                        let mut entry = match s.songs.get(id) {
                            Some((song, _)) => Entry::of(i as u32, turn as u32, song, by),
                            None => Entry::of(i as u32, turn as u32, &Song::only_key(id.clone()), by),
                        };
                        entry.sequence = Some(p.seqs()[i]);
                        entry
                    })
                    .collect()
            });
            (entries, current.map(|c| c as u32), p.rev(), p.len() as u32, p.lit(), p.repeat())
        });
        // Hearts as this device shows them: pressed here or by another device since the song was read,
        // listed by the song's source or kept here.
        for e in &mut entries {
            crate::providers::hosted::remote_art(&self.client.core, &e.source, crate::db::ItemKind::Song, &e.id, &mut e.cover_art);
            e.starred = self.client.core.starred_in(e.source.clone(), crate::client::Starrable::Song, &e.id, e.starred);
        }
        QueueRead { entries, index, rev, len, shuffle, repeat }
    }

    /// The queue this device offers to restore, its covers as the other devices can load them.
    fn previous_shown(&self) -> Option<nori_model::PreviousQueue> {
        let mut previous = self.client.core.previous_queue()?;
        for c in &mut previous.covers {
            crate::providers::hosted::remote_art(&self.client.core, &c.source, crate::db::ItemKind::Song, &c.song, &mut c.cover_art);
        }
        Some(previous)
    }

    /// This device's state now, its position where the song is at this moment.
    fn state_now(&self, i: &Inner) -> DeviceState {
        let q = self.read_queue_at(i, |at, len| {
            let at = at.unwrap_or(0);
            at.saturating_sub(ENTRIES_BEFORE)..(at + ENTRIES_AFTER + 1).min(len)
        });
        let p = i.playing;
        let ran_ms = if p.playing && !p.buffering { i.since_played_ms(self.now()) * f64::from(p.rate) } else { 0.0 };
        let here = Playing { position_ms: p.position_ms + ran_ms as i64, ..p };
        let jam = i.hosted().map(|h| JamState { along: h.along.then(|| self.along(q.index, here)), lyrics: self.lyrics_chosen(q.index), music: self.jam_music(h, i.room_jam.as_ref()), desk: Some(self.jam_desk(i, h)), ..h.jam.state() });
        let mut st = DeviceState {
            seq: i.seq,
            listen_handoff: true,
            takes_jam: true,
            instance: self.instance,
            playing: p.playing,
            fade_us: if p.playing || p.buffering { 0 } else { p.fade_us },
            buffering: p.buffering,
            mixing: p.mixing,
            mix_in_ms: p.mix_in_ms.filter(|_| p.index.is_some() && p.index == q.index),
            mix_out: p.mix_out.filter(|_| p.index.is_some() && p.index == q.index),
            position_ms: p.position_ms,
            index: q.index,
            rev: q.rev,
            len: q.len,
            entries: q.entries,
            volume: p.volume,
            shuffle: q.shuffle,
            repeat: q.repeat,
            modes: Some(self.client.core.session.settings.prefs(crate::settings_model::queue_modes)),
            previous: self.previous_shown(),
            jam,
            handed_to: i.handed_to.clone(),
            received_queue: i.received_queue.as_ref().filter(|(_, before)| *before != q.rev).map(|(command, _)| command.clone()),
            obeyed: i.obeyed.clone(),
            at_us: None,
            server_us: None,
            sync_us: None,
            rate: Some(p.rate),
            source: Some(speaker(&self.client).core.kind().id().to_string()),
            sources: Vec::new(),
            library: i.library.clone(),
            library_sources: Vec::new(),
            outputs: i.outputs.clone(),
            lyrics: q.index.and_then(|at| self.lyrics_shown(at)),
            page: self.client.core.session.origin(),
            apart: i.apart.0.clone(),
        };
        let now = self.now();
        let elapsed = i.since_played_ms(now);
        let rate = nori_remote::display_rate(&st);
        // Time spent building the queue has already consumed part of a pause fade.
        let elapsed = if st.playing { elapsed } else { elapsed.min(f64::from(st.fade_us) / 1000.0) };
        let duration = st.entries.iter().find(|e| Some(e.index) == st.index).map_or(0, |e| e.duration);
        st.position_ms = nori_remote::run_on(p.position_ms, elapsed, rate, duration);
        st.at_us = Some(now);
        if rate > 0.0 {
            // The wire carries whole song milliseconds. Timestamp the instant the
            // card reached that position so a follower recovers the fraction too.
            let stopped = !st.playing && elapsed >= f64::from(st.fade_us) / 1000.0;
            let fraction = if stopped { 0.0 } else { (elapsed * rate).fract() / rate };
            st.at_us = Some(now - (fraction * 1000.0).round() as i64);
            st.fade_us = st.fade_us.saturating_sub(((elapsed - fraction) * 1000.0).round() as u32);
            if let Some(mix) = st
                .jam
                .as_mut()
                .and_then(|j| j.along.as_mut())
                .and_then(|a| a.mix.as_mut())
            {
                if let Some(ms) = mix.position_ms.as_mut() {
                    *ms += ((elapsed - fraction) * mix.rate.unwrap_or(1.0) as f64) as i64;
                }
            }
        }
        st.server_us = i.server_clock.settled_offset_at(now).filter(|_| i.hosted().is_some());
        // A controller projects only a moving position. Publishing an updated
        // clock while paused would repeat the whole queue for no visible change.
        if (p.playing || st.fade_us > 0) && !p.buffering {
            st.sync_us = self.sync_clock();
        }
        st
    }

    /// The sync server's clock less this device's, µs, once the server told it.
    fn sync_clock(&self) -> Option<i64> {
        self.group.as_ref()?.server_clock()
    }

    /// Whether anyone reads this device's state now: a jam's guests, or one of my devices in the group's
    /// room or polling the door. One that comes later has it made then ([`Self::freshen`]).
    fn read_now(&self, i: &Inner) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        let polled = i.door.as_ref().is_some_and(|d| !d.polling().is_empty());
        #[cfg(target_arch = "wasm32")]
        let polled = false;
        i.hosted().is_some() || i.room_jam.is_some() || (i.serving && (polled || !i.routes.is_empty()))
    }

    /// Makes this device's state as it is now, if the player changed while nobody read it.
    fn freshen(&self, i: &mut Inner) {
        if !std::mem::take(&mut i.stale) {
            return;
        }
        let state = self.state_now(i);
        if i.unsaid || !i.published.as_ref().is_some_and(|(last, _)| same_but_time(last, &state)) {
            self.renew(i, state);
        }
    }

    /// `state` is this device's from now on, for whoever asks: the door and the next greeting.
    fn renew(&self, i: &mut Inner, mut state: DeviceState) {
        (i.unsaid, i.stale) = (false, false);
        i.seq += 1;
        state.seq = i.seq;
        i.published = Some((state.clone(), self.now()));
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(d) = &i.door {
            d.publish(i.catalogs.at_door(self.published_state(state)));
        }
    }

    /// Publishes this device's state where it is followed, unless only time moved on: my devices in the
    /// group's room and nearby (while it serves), and a jam's room. Nobody reading it, it is only marked.
    fn publish(self: &Arc<Self>) {
        {
            let mut i = self.inner.lock();
            if !self.read_now(&i) {
                i.stale = true;
                return;
            }
        }
        self.share_window();
        let me = self.member();
        // Queue each publication under the lock that assigns its sequence.
        let call = {
            let mut i = self.inner.lock();
            if let Some(h) = i.hosted_mut() {
                self.client.core.session.playlist(|p| h.place_requests(p));
            }
            let mut state = self.state_now(&i);
            if !i.unsaid && i.published.as_ref().is_some_and(|(last, _)| same_but_time(last, &state)) {
                return;
            }
            i.unsaid = false;
            i.stale = false;
            i.seq += 1;
            state.seq = i.seq;
            i.published = Some((state.clone(), self.now()));
            let call = i.hosted_mut().zip(state.jam.as_ref()).and_then(|(h, j)| h.heard.news(&j.knocking, &j.pending));
            state = self.published_state(state);
            // Who reads the door is read first: telling the door answers their polls.
            let far = i.serving.then(|| i.out_of_reach());
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(d) = &i.door {
                if let Some(h) = i.hosted().filter(|h| h.jam.room == LAN_JAM) {
                    d.jam_outside(h.jam.knocking().iter().map(|m| m.id.clone()).collect());
                }
                d.publish(i.catalogs.at_door(state.clone()));
            }
            if let Some(far) = far {
                let said = GroupSaid::Here { member: Box::new(Member { state: Some(state.clone()), ..me }), ask: false, instance: self.instance, catalogs: i.catalogs.offered.clone() };
                match far {
                    Far::All => self.out(Out::Group { to: None, said: Box::new(said) }),
                    Far::Some(devices) => devices.into_iter().for_each(|to| self.out(Out::Group { to: Some(to), said: Box::new(said.clone()) })),
                }
            }
            if i.room_jam.as_ref().is_some_and(|r| r.inside && r.hosts()) {
                self.room_state(&mut i, state);
            }
            self.keep_jam(&mut i);
            call
        };
        self.shown.changed();
        self.called(call);
    }

    /// Says who new waits for this device to decide in its jam.
    fn called(&self, call: Option<JamCall>) {
        if let Some(call) = call {
            self.shown.jam_called(call);
        }
    }

    fn published_state(&self, state: DeviceState) -> DeviceState {
        match self.naming() {
            Some(n) => n.out_state(state),
            None => state,
        }
    }

    /// Tells `to` (a group id), or every device with this profile open, who this device is: with its
    /// state as last published while it serves. `ask`: the others that serve say theirs back.
    fn say_here(&self, to: Option<String>, ask: bool) {
        let me = self.member();
        let mut i = self.inner.lock();
        self.freshen(&mut i);
        let state = i.published.as_ref().filter(|_| i.serving).map(|(s, _)| self.published_state(DeviceState { library: i.library.clone(), ..s.clone() }));
        if let (Some(device), Some(s)) = (&to, &state) {
            if !i.routes.values().any(|d| d == device) {
                i.introduced.insert(device.clone(), s.seq);
            }
        }
        self.out(Out::Group { to, said: Box::new(GroupSaid::Here { member: Box::new(Member { state, ..me }), ask, instance: self.instance, catalogs: i.catalogs.offered.clone() }) });
    }

    /// The key my devices sign their LAN requests with changed: the door admits by the new one and
    /// is announced by it, with the state last published.
    fn group_keyed(self: &Arc<Self>) {
        #[cfg(not(target_arch = "wasm32"))]
        self.reopen_access();
        let lost = {
            let mut i = self.inner.lock();
            // The profile can be unpaired while a LAN poll is asleep. Retire the
            // old doors now, keeping any already discovered under the new tag.
            let tag = self.door_tag();
            let before = i.peers.len();
            i.peers.retain(|p| Some(&p.tag) == tag.as_ref());
            let lost = i.peers.len() != before;
            if lost {
                i.file_routes.clear();
            }
            let serving = i.serving;
            self.reopen_door(&mut i, serving);
            #[cfg(not(target_arch = "wasm32"))]
            if let (Some(door), Some((state, _))) = (&i.door, &i.published) {
                let state = DeviceState { library: i.library.clone(), ..state.clone() };
                door.publish(i.catalogs.at_door(self.published_state(state)));
            }
            lost
        };
        self.announce_door();
        self.browse_doors();
        self.tell_readers();
        if lost {
            self.library_ready.notify();
            self.follow_active();
            self.shown.changed();
        }
        self.inner.lock().kept = None;
    }

    /// Where this device stands in the group's room: in it afresh or out of it, the devices heard
    /// there before are gone. Ask peers already present for their state. The rest hear us on arrival.
    /// Out of it while the room stays open (its profile stopped syncing), it says it is gone.
    fn group_room(self: &Arc<Self>, now: InRoom) {
        let open = !matches!(now, InRoom::Left | InRoom::Dropped);
        {
            let mut i = self.inner.lock();
            let at = self.now();
            match now {
                InRoom::Renamed => {}
                // The connection comes back by itself: the devices stay listed as last heard meanwhile.
                InRoom::Dropped => {
                    let all: Vec<String> = i.group.iter().map(|m| m.id.clone()).collect();
                    i.set_away(all, at);
                }
                // Back in the room: the devices kept through the drop say they are here again, or go.
                InRoom::Entered { .. } => {
                    let i = &mut *i;
                    i.away.retain(|_, until| *until > at);
                    i.away.values_mut().for_each(|until| *until = (*until).max(at + BACK_US));
                    i.group.retain(|m| i.away.contains_key(&m.id));
                    i.hold_foreseen();
                }
                InRoom::Left => {
                    i.group.clear();
                    i.away.clear();
                    i.unanswered.clear();
                }
            }
            if now != InRoom::Renamed {
                i.routes.clear();
                i.introduced.clear();
                i.catalogs.disconnected();
                i.file_routes.clear();
            }
            if open && i.serving {
                let state = self.state_now(&i);
                self.renew(&mut i, state);
            }
        }
        self.library_ready.notify();
        match now {
            InRoom::Left => self.out(Out::Group { to: None, said: Box::new(GroupSaid::Gone { id: self.id.clone(), instance: self.instance }) }),
            // Decide when joining. By the time the outbox runs, a new peer may
            // already have received the directed greeting from ready().
            InRoom::Dropped | InRoom::Entered { peers_ready: false } => {}
            _ => self.say_here(None, true),
        }
        self.end_away();
        self.follow_active();
        // Its songs are named by the sources shared until now.
        if now == InRoom::Left {
            self.inner.lock().kept = None;
        }
        if now != InRoom::Renamed {
            self.shelves.lock().disconnected();
        }
        if open {
            self.tell_readers();
        }
        self.shown.changed();
    }

    /// Command `outgoing` goes through the group's room: its device's door did not take it. Unanswered
    /// there too, the device is away.
    fn door_shut(self: &Arc<Self>, outgoing: &Outgoing) {
        let (Some(to), Some(Body::Command { id, .. })) = (&outgoing.to, &outgoing.body) else { return };
        let now = self.now();
        {
            let mut i = self.inner.lock();
            i.give_up(now);
            if i.unanswered.len() == UNANSWERED_KEPT {
                i.unanswered.remove(0);
            }
            i.unanswered.push(Unanswered { to: to.clone(), id: *id, outgoing: outgoing.clone(), until: now + FORESEEN_US });
        }
        self.end_away();
    }

    /// The user pressed something for a device reached through the group's room (`far`) and waits: a
    /// connection that died unseen is found out now, not at its next keep-alive.
    fn acted(&self, far: bool, command: Option<u64>) {
        if let Some(group) = self.group.as_ref().filter(|_| far) {
            group.acted(command);
        }
    }

    /// Lets each device away go once its time ended without it being heard again, and takes one in reach
    /// that answered no command in time for away too, in a task that runs while there are any.
    fn end_away(self: &Arc<Self>) {
        {
            let mut i = self.inner.lock();
            if i.next_away().is_none() {
                return;
            }
            if std::mem::replace(&mut i.ending_away, true) {
                drop(i);
                // The task takes the new time.
                self.timing.notify();
                return;
            }
        }
        let me = self.clone();
        self.spawn(async move {
            loop {
                let timing = me.timing.notified();
                let wait = {
                    let mut i = me.inner.lock();
                    let Some(until) = i.next_away().filter(|_| !i.stopped) else {
                        i.ending_away = false;
                        return;
                    };
                    Duration::from_micros((until - me.now()).max(0) as u64)
                };
                if let Either::Right(_) = select(me.tasks.sleep(wait), timing).await {
                    continue;
                }
                let (gone, silent) = {
                    let mut i = me.inner.lock();
                    let now = me.now();
                    let gone: Vec<String> = i.away.iter().filter(|(_, until)| **until <= now).map(|(id, _)| id.clone()).collect();
                    gone.iter().for_each(|id| i.forget_far(id));
                    (gone, i.silent(now))
                };
                for device in &silent {
                    crate::alog::info("remote: a device in the group's room does not answer");
                    me.group_left(device, false);
                }
                if !gone.is_empty() {
                    me.follow_active();
                    me.shown.changed();
                }
            }
        });
    }

    /// Device `device` (a group id) said `said` in the group's room.
    fn group_heard(self: &Arc<Self>, device: String, mut said: GroupSaid) {
        let received = self.now();
        if let Some(n) = self.naming() {
            match &mut said {
                GroupSaid::Here { member, .. } => {
                    if let Some(state) = &mut member.state { n.in_state(state); }
                }
                GroupSaid::Event { body, .. } => n.in_page(body),
                _ => {}
            }
        }
        let mut commands = Vec::new();
        let mut answer = false;
        let mut answered = None;
        let mut unknown = false;
        let mut switched = None;
        let mut again = Vec::new();
        let mut returned = Vec::new();
        {
            let mut i = self.inner.lock();
            match said {
                GroupSaid::CatalogRead { id, member, read, select } => {
                    drop(i);
                    return self.serve_catalog(None, device, id, member, read, select);
                }
                GroupSaid::CatalogWrite { id, member, write } => {
                    drop(i);
                    return self.serve_write(None, device, id, member, write);
                }
                GroupSaid::CatalogPage { id, page } => return i.catalogs.answer(device, id, page),
                GroupSaid::Library { id, instance, catalogs, doors } => {
                    if id == self.id || i.older(&id, instance) {
                        return;
                    }
                    returned = i.catalogs.announce(&device, catalogs);
                    i.catalogs.reached_at(&device, id, doors);
                }
                GroupSaid::Here { member, ask, instance, catalogs } => {
                    if member.id == self.id || i.older(&member.id, instance) {
                        return;
                    }
                    let previous = i.group.iter().position(|m| m.id == member.id);
                    let old = previous.and_then(|at| playback_version(&i.group[at]));
                    if old.zip(playback_version(&member)).is_some_and(|(old, new)| new < old) {
                        return;
                    }
                    // Opening announces the route first. Only the serving player's state says
                    // which sources and jams it can take.
                    if member.state.is_some() {
                        i.expire_switch(received);
                        switched = i.switching.take_if(|s| s.id == member.id);
                        if switched.is_some() { self.timing.notify(); }
                    }
                    returned = i.catalogs.announce(&device, catalogs);
                    i.catalogs.reached_at(&device, String::new(), Vec::new());
                    // Refresh and register the reader under one lock so no update can be
                    // deferred between checking the introduction and opening the route.
                    self.freshen(&mut i);
                    let new = i.routes.insert(member.id.clone(), device.clone()).is_none();
                    // Read while it still counts as away: what waited for it was kept for this.
                    if new {
                        again = i.again(&member.id, received).into_iter().map(|o| (device.clone(), o)).collect();
                    }
                    i.away.remove(&member.id);
                    let before = previous.and_then(|at| i.group.remove(at).state);
                    if before.as_ref() != member.state.as_ref() {
                        i.received.insert(member.id.clone(), received);
                    }
                    // It played until now if it plays, or did as last heard.
                    if before.iter().chain(&member.state).any(|s| s.playing) {
                        i.heard_playing.insert(member.id.clone(), received);
                    }
                    if member.state.is_some() {
                        i.group.push(*member);
                    }
                    // A device can start serving or change tracks between ready() and the
                    // first greeting, before there is a route for playback updates. A profile
                    // that opens later asks explicitly, even if it missed that introduction.
                    let sent = i.introduced.remove(&device);
                    answer = ask || (new && i.serving && sent != Some(i.seq));
                }
                GroupSaid::Gone { id, instance } => {
                    if i.older(&id, instance) {
                        return;
                    }
                    i.forget_far(&id);
                    i.introduced.remove(&device);
                    if i.routes.get(&id) == Some(&device) {
                        i.catalogs.left(&device);
                        i.routes.remove(&id);
                    }
                }
                GroupSaid::Event { from, to, body, at } => {
                    if to != self.id {
                        return;
                    }
                    if let Body::Ack { id, .. } | Body::Page { id, .. } = &body {
                        if i.routes.get(&from) == Some(&device) && i.unanswered.iter().any(|u| u.id == *id && u.to == from) {
                            answered = Some(*id);
                        }
                    }
                    // Taken for gone, and only slow or asleep: what waited for it goes on, and it says
                    // how it is.
                    unknown = i.routes.insert(from.clone(), device.clone()).is_none();
                    if unknown {
                        again = i.again(&from, received).into_iter().map(|o| (device.clone(), o)).collect();
                        i.away.remove(&from);
                    }
                    commands.extend(heard(&mut i, &from, body, received).map(|c| (from, at, c)));
                }
            }
        }
        if let (Some(group), Some(id)) = (&self.group, answered) {
            group.answered(id);
        }
        self.catalogs_returned(&returned);
        self.library_ready.notify();
        if answer || unknown {
            self.say_here(Some(device), unknown);
        }
        for (device, outgoing) in again {
            self.out(Out::send(Link::Group(device), outgoing));
        }
        for (from, at, (id, op, jam)) in commands {
            if self.outlived(&from, &op, at) {
                self.answer_to(Via::Group, from, Body::Ack { id, refusal: None });
            } else {
                self.obey(Via::Group, from, id, op, jam, received);
            }
        }
        self.follow_active();
        self.shown.changed();
        match switched {
            Some(Switching { id, then: AfterSwitch::Pick { cast }, .. }) => self.clone().pick_for(Some(id), cast),
            Some(Switching { id, then: AfterSwitch::Hand, .. }) => self.clone().hand_over(id),
            None => {}
        }
    }

    /// Device `device` (a group id) left the group's room: `for_good` when it left the group, else
    /// its connection ended and it stays listed as last heard for [`AWAY_US`], unreachable.
    fn group_left(self: &Arc<Self>, device: &str, for_good: bool) {
        {
            let mut i = self.inner.lock();
            let gone: Vec<String> = i.routes.iter().filter(|(_, d)| *d == device).map(|(id, _)| id.clone()).collect();
            if for_good {
                gone.iter().for_each(|id| i.forget_far(id));
                if gone.iter().filter(|id| i.apart.forget(id)).count() > 0 {
                    i.apart.save(&self.client.core.session.settings);
                }
            } else {
                let listed: Vec<String> = gone.iter().filter(|id| i.group.iter().any(|m| m.id == **id)).cloned().collect();
                i.set_away(listed, self.now());
            }
            i.file_routes.retain(|(id, _), _| !gone.contains(id));
            i.routes.retain(|_, d| d != device);
            i.introduced.remove(device);
            i.catalogs.left(device);
        }
        self.shelves.lock().left(device);
        self.library_ready.notify();
        self.end_away();
        self.follow_active();
        self.shown.changed();
    }
}

/// The key every device of a LAN jam, or of the group (`group`, its devices' key for this profile), signs
/// its requests to the others' doors with.
fn shared_key(client: &Client, group: Option<String>) -> Option<String> {
    client.core.lan_jam.read().as_ref().map(|(_, secret)| secret.clone()).or(group)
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

/// How long after its start a mix may take to be said heard, ms.
const MIX_SAID_MS: i64 = 1_000;

/// Whether the song of `p`, in no mix yet, went past the start of `plan` alone: a plan come late, which this player mixes in
/// further on or not at all. A guest told of it now would start in the middle of it.
fn passed_alone(plan: &Plan, p: &Playing) -> bool {
    // A place that stands still is a seek's or a start's, whose mix is not heard yet.
    p.rate > 0.0 && p.position_ms > plan.mixer.out_start_ms + MIX_SAID_MS
}

/// The transition planned out of list index `from`, as a jam's guests get it: once it is settled which one it is.
fn mix_of(from: u32, plan: &Plan) -> Option<Mix> {
    if plan.parted.is_some() {
        return None;
    }
    Some(Mix { from, into: plan.incoming_id.id.clone(), plan: serde_json::to_string(&plan.mixer).ok()? ,
        position_ms: None,
        rate: None})
}

/// A guest's transition out of the song `mix` names in the host's `entries`: (its id, the plan).
fn plan_of(mix: &Mix, entries: &[Entry]) -> Option<(crate::ItemKey, Plan)> {
    let from = entries.iter().find(|e| e.index == mix.from)?;
    let plan: TransitionPlan = serde_json::from_str(&mix.plan).ok()?;
    Some((crate::ItemKey::own(&from.id), engine_plan(&plan, &crate::ItemKey::own(&mix.into))?))
}

/// Event `body` from device `from` arrived at `received` (this device's clock): an answer, a page or a
/// time exchange is noted in `i`; a command is handed back, to obey once `i` is let go.
fn heard(i: &mut Inner, from: &str, body: Body, received: i64) -> Option<(u64, Op, Option<String>)> {
    match body {
        Body::Command { id, op, jam } => return Some((id, *op, jam)),
        Body::Ack { id, refusal } => note(i, from, id, refusal, received),
        Body::Page { id, rev, from: turn, entries, digest, edit, .. } => {
            // The page is the answer. It has no separate acknowledgment.
            i.answered(from, id);
            if let Some(m) = i.active.mirror_mut().filter(|m| m.id == from) {
                m.page(rev, turn, entries, digest, edit.as_ref(), received);
            }
        }
        Body::Clock { t1, t2, t3 } => timed(i, from, clock::Exchange { t1, t2, t3, t4: received }),
    }
    None
}

/// A LAN jam's host's songs as its guest has them: each of the host's own, named by its source too
/// ([`hosted::guest_song`]), the lyrics of the song it plays included.
fn songs_of_guest(a: &mut Answer) {
    for s in a.rooms.iter_mut().flat_map(|r| &mut r.members).filter_map(|m| m.state.as_mut()) {
        songs_of_guest_state(s);
    }
    for e in &mut a.events {
        if let Body::Page { entries, .. } = &mut e.body {
            entries.iter_mut().for_each(entry_of_guest);
        }
    }
}

/// A jam's host's state as its guest has it ([`songs_of_guest`]).
fn songs_of_guest_state(s: &mut DeviceState) {
    let playing = s.index.and_then(|at| s.entries.iter().find(|e| e.index == at));
    if let Some((was, now)) = playing.map(|e| (e.id.clone(), crate::providers::hosted::guest_song(e.song()).id)) {
        for song in s.lyrics.iter_mut().map(|l| &mut l.song).chain(s.jam.iter_mut().filter_map(|j| j.lyrics.as_mut()).map(|l| &mut l.song)) {
            if *song == was {
                song.clone_from(&now);
            }
        }
    }
    // Guests match pending requests to library rows by the ID that includes the source.
    let pending = s.jam.iter_mut().flat_map(|j| j.pending.iter_mut().map(|p| &mut p.song));
    s.entries.iter_mut().chain(pending).filter(|e| e.source.is_some()).for_each(entry_of_guest);
}

fn entry_of_guest(e: &mut Entry) {
    let song = crate::providers::hosted::guest_song(e.song());
    (e.id, e.album_id, e.artist_id, e.artists, e.source) = (song.id, song.album_id, song.artist_id, song.artists, None);
}

/// A jam guest's command with the songs it names of their sources here ([`hosted::host_song`]).
fn songs_of_host(op: Op) -> Op {
    let host = |songs: Vec<Song>| songs.into_iter().map(crate::providers::hosted::host_song).collect();
    match op {
        Op::Add { songs, next } => Op::Add { songs: host(songs), next },
        // A page of the guest's is none of the host's.
        Op::Replace { songs, index, position_ms, play, order, shuffle, repeat, transfer, listen, mix, marks: _, jam: _ } => {
            Op::Replace { songs: host(songs), index, position_ms, play, order, shuffle, repeat, transfer, listen, mix, marks: None, jam: None }
        }
        Op::Restore { song, index } => Op::Restore { song: crate::providers::hosted::host_song(song), index },
        Op::Request { song } => Op::Request { song: crate::providers::hosted::host_song(song) },
        op => op,
    }
}

/// Published states keep the original account and Jam naming. Paired controllers also receive
/// the mapping to the shared identities used for commands, queue pages and transfers.
struct Naming {
    member: String,
    sources: Vec<(String, String)>,
}

impl Naming {
    fn of(client: &Client) -> Option<Naming> {
        client.core.remote_member().map(|(member, _)| Naming { member, sources: Vec::new() })
    }

    fn out_source(&self, source: &mut Option<String>) {
        if let Some((_, shared)) = self.sources.iter().find(|(local, _)| Some(local) == source.as_ref()) {
            *source = Some(shared.clone());
        } else if self.sources.is_empty() && source.as_ref() == Some(&self.member) {
            *source = None;
        }
    }

    fn in_source(&self, source: &mut Option<String>) {
        if let Some((local, _)) = self.sources.iter().find(|(_, shared)| Some(shared) == source.as_ref()) {
            *source = Some(local.clone());
        } else if source.is_none() {
            *source = Some(self.member.clone());
        }
    }

    // Art travels independently of the song in every client. Rebuild its key in the same namespace.
    fn art(cover: &mut Option<String>, source: &Option<String>) {
        if let Some(id) = cover {
            *id = crate::ItemKey { id: nori_model::cover_id(id), source: source.clone() }.text().into_owned();
        }
    }

    fn song(&self, song: &mut Song, rename: fn(&Self, &mut Option<String>)) {
        if nori_model::is_shared(&song.id) {
            song.source = None;
            return;
        }
        rename(self, &mut song.source);
        Self::art(&mut song.cover_art, &song.source);
    }

    /// Names the source of the item `page` is of. A page of no one item keeps having none.
    fn page(&self, page: &mut nori_model::PageOrigin, rename: fn(&Self, &mut Option<String>)) {
        if page.source.is_some() || page.kind.of_item() {
            rename(self, &mut page.source);
        }
    }

    fn out_song(&self, song: &mut Song) {
        self.song(song, Self::out_source);
    }

    fn in_song(&self, song: &mut Song) {
        self.song(song, Self::in_source);
    }

    fn out_entries(&self, entries: &mut [Entry]) {
        for e in entries {
            self.out_source(&mut e.source);
            Self::art(&mut e.cover_art, &e.source);
        }
    }

    fn in_entries(&self, entries: &mut [Entry]) {
        for e in entries {
            if nori_model::is_shared(&e.id) {
                e.source = None;
                continue;
            }
            self.in_source(&mut e.source);
            Self::art(&mut e.cover_art, &e.source);
        }
    }

    /// `op`'s songs and sources as `rename` names them.
    fn op(&self, mut op: Op, rename: fn(&Self, &mut Option<String>)) -> Op {
        each_song(&mut op, |s| self.song(s, rename));
        match &mut op {
            Op::Star { source, .. } => rename(self, source),
            Op::Replace { marks: Some(marks), .. } => {
                if let Some(page) = &mut marks.origin {
                    self.page(page, rename);
                }
            }
            Op::LibraryMarks { marks } => marks.iter_mut().for_each(|m| rename(self, &mut m.source)),
            _ => {}
        }
        op
    }

    fn out_op(&self, op: Op) -> Op {
        self.op(op, Naming::out_source)
    }

    fn in_op(&self, op: Op) -> Op {
        self.op(op, Naming::in_source)
    }

    fn out_body(&self, body: Body) -> Body {
        match body {
            Body::Command { id, op, jam } => Body::Command { id, jam, op: Box::new(self.out_op(*op)) },
            mut page @ Body::Page { .. } => {
                rows_of(&mut page).into_iter().for_each(|rows| self.out_entries(rows));
                page
            }
            body => body,
        }
    }

    fn out_state(&self, mut state: DeviceState) -> DeviceState {
        let published = |id: &String| (id != &self.member).then(|| id.clone());
        state.sources = self.sources.iter().map(|(local, shared)| wire::ProfileSource { source: published(local), shared: shared.clone() }).collect();
        for entry in &mut state.entries {
            entry.source = entry.source.as_ref().and_then(published);
            Self::art(&mut entry.cover_art, &entry.source);
        }
        for cover in state.previous.iter_mut().flat_map(|p| &mut p.covers) {
            cover.source = cover.source.as_ref().and_then(published);
            Self::art(&mut cover.cover_art, &cover.source);
        }
        if let Some(page) = &mut state.page {
            page.source = page.source.as_ref().and_then(published);
        }
        state
    }

    fn in_state(&self, state: &mut DeviceState) {
        for e in &mut state.entries {
            if let Some(source) = state.sources.iter().find(|s| s.source == e.source) {
                e.source = Some(source.shared.clone());
            }
        }
        self.in_entries(&mut state.entries);
        for cover in state.previous.iter_mut().flat_map(|p| &mut p.covers).filter(|c| !nori_model::is_shared(&c.song)) {
            if let Some(source) = state.sources.iter().find(|s| s.source == cover.source) {
                cover.source = Some(source.shared.clone());
            }
            self.in_source(&mut cover.source);
            Self::art(&mut cover.cover_art, &cover.source);
        }
        if let Some(page) = &mut state.page {
            if let Some(source) = state.sources.iter().find(|s| s.source == page.source && (page.source.is_some() || page.kind.of_item())) {
                page.source = Some(source.shared.clone());
            }
            self.page(page, Naming::in_source);
        }
    }

    /// The queues the account's other devices listed in `a`, as their songs are here.
    fn in_answer(&self, a: &mut Answer) {
        for s in a.rooms.iter_mut().filter(|r| !r.jam).flat_map(|r| &mut r.members).filter_map(|m| m.state.as_mut()) {
            self.in_state(s);
        }
        a.events.iter_mut().for_each(|e| self.in_page(&mut e.body));
    }

    fn in_page(&self, page: &mut Body) {
        rows_of(page).into_iter().for_each(|rows| self.in_entries(rows));
    }
}

/// The rows a page brings, and those of the edit it tells.
fn rows_of(page: &mut Body) -> [&mut [Entry]; 2] {
    match page {
        Body::Page { entries, edit, .. } => [entries, edit.as_mut().map_or(&mut [], |e| &mut e.came)],
        _ => [&mut [], &mut []],
    }
}

/// The most bytes of songs one command carries: what the sync server passes on, and a device's door
/// takes, with room for the rest of it.
const SONGS_MOST: usize = 3 << 20;
const SONGS_MOST_AT_DOOR: usize = 900 << 10;
/// A queue this long fits whatever its songs say.
const SONGS_FIT: usize = 200;

/// Only measure the part we can send. On a large shuffled library, serializing
/// every song here can consume the jam's transfer window before it leaves.
fn songs_that_fit(songs: &[Song], index: u32, order: Option<&[u32]>, wraps: bool, mut left: usize, mut size: impl FnMut(&Song) -> usize) -> Vec<bool> {
    let order = order.filter(|o| o.len() == songs.len());
    let at = match order {
        Some(o) => o.iter().position(|&i| i == index).unwrap_or(0),
        None => (index as usize).min(songs.len()),
    };
    let mut kept = vec![false; songs.len()];
    // Keep Previous once the tail fits. When Next wraps (even under repeat-one),
    // use the remaining space for the start of the play order.
    let before = (0..at).map(|i| if wraps && i > 0 { i - 1 } else { at - 1 - i });
    for turn in (at..songs.len()).chain(before) {
        let i = order.map_or(turn, |o| o[turn] as usize);
        let Some(song) = songs.get(i) else { break };
        let Some(rest) = left.checked_sub(size(song)) else { break };
        (left, kept[i]) = (rest, true);
    }
    kept
}

/// `op` with no more songs than fit in `most` bytes, or the other device never gets it: of a queue the song
/// it starts at, those after it in play order, then those closest before it. A repeating handoff
/// keeps the preceding turn and continues from the start instead.
fn fitted(op: Op, most: usize) -> Op {
    fitted_with(op, most, false, |_| {})
}

fn fitted_with(op: Op, most: usize, own_handoff: bool, on_queue: impl FnOnce(&[bool])) -> Op {
    let mut buffer = Vec::new();
    let mut size = |s: &Song| {
        buffer.clear();
        serde_json::to_writer(&mut buffer, s).map_or(0, |()| buffer.len() + 1)
    };
    match op {
        Op::Replace { songs, index, position_ms, play, order, shuffle, repeat, transfer, listen, mix, marks, jam } if songs.len() > SONGS_FIT => {
            let wraps = own_handoff && repeat != nori_player::playlist::REPEAT_OFF;
            let kept = songs_that_fit(&songs, index, order.as_deref(), wraps, most, size);
            on_queue(&kept);
            let marked = marks.as_ref().map(|m| m.started);
            let marks = marks.unwrap_or_default();
            let q = crate::queue_of(crate::PlayQueue { songs, index, position_ms: 0, origin: marks.origin, order, repeat, queued: marks.queued, auto: marks.auto, arranged: marks.arranged }, kept);
            let marks = marked.map(|started| nori_model::QueueMarks { origin: q.origin, queued: q.queued, auto: q.auto, arranged: q.arranged, started });
            // A mix is out of the song it starts at.
            let mix = mix.map(|m| Mix { from: q.index, ..m });
            Op::Replace { songs: q.songs, index: q.index, position_ms, play, order: q.order, shuffle, repeat, transfer, listen, mix, marks, jam }
        }
        Op::Add { mut songs, next } if songs.len() > SONGS_FIT => {
            let mut left = most;
            let fit = songs.iter().take_while(|s| left.checked_sub(size(s)).map(|rest| left = rest).is_some()).count();
            songs.truncate(fit);
            Op::Add { songs, next }
        }
        op => op,
    }
}

/// `f` for each song `op` carries.
fn each_song(op: &mut Op, f: impl FnMut(&mut Song)) {
    match op {
        Op::Add { songs, .. } | Op::Replace { songs, .. } => songs.iter_mut().for_each(f),
        Op::Restore { song, .. } | Op::Request { song } => std::iter::once(song).for_each(f),
        _ => {}
    }
}

/// A time exchange with device `from`, a jam's host, came back.
fn timed(i: &mut Inner, from: &str, exchange: clock::Exchange) {
    let host = i.joined().and_then(|(_, h)| h).is_some_and(|h| h.id == from);
    if host && i.times_guest() {
        i.host_clock.add(exchange);
    }
}

/// Device `from` answered command `id`; a refusal ends its foresight, and the wait for the queue it was
/// asked for.
fn note(i: &mut Inner, from: &str, id: u64, refusal: Option<Refusal>, now: i64) {
    i.answered(from, id);
    if let Some(m) = i.active.mirror_mut() {
        if let Some(p) = m.pending_cast.as_mut().filter(|p| p.command == id && (if p.stop_here { &m.id } else { &p.from }) == from) {
            if refusal.is_some() {
                // A nearby player can refuse before cast_on attaches the output to the mirror.
                p.wait = CastWait::Refused;
            } else {
                p.accepted = true;
            }
        }
    }
    match refusal {
        Some(r) => {
            i.jam_edits.retain(|e| e.id != id);
            if let Some(offer) = i.hosted_mut().and_then(|h| h.offered.as_mut()).filter(|o| o.command == id && o.to == from) {
                offer.refused = true;
            } else if let Some(m) = i.active.mirror_mut() {
                // A controller asked the player, not the chosen destination.
                // Only that command's answer can undo this handoff.
                if let Some(Foreseen { change: Change::Handed { by, refused, .. }, .. }) = m.foreseen.first_mut().filter(|f| f.id == id) {
                    if by.as_ref().unwrap_or(&m.id) == from {
                        *refused = true;
                        i.refused.insert(m.id.clone(), r);
                        return;
                    }
                }
            }
            i.refused.insert(from.to_string(), r);
            // The queue asked for won't come: the device keeps playing it.
            if i.active.taking().is_some_and(|t| t.from == from && t.id == id) {
                i.active.cancel_taking();
            }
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
    let server_same = match (last.server_us, now.server_us) {
        (Some(a), Some(b)) => (a - b).abs() <= SERVER_SLACK_US,
        (a, b) => a == b,
    };
    // Each field named, so a new one is compared too.
    let sync_same = match (last.sync_us, now.sync_us) {
        (Some(a), Some(b)) => (a - b).abs() <= SERVER_SLACK_US,
        (a, b) => a == b,
    };
    let DeviceState { instance, seq: _, listen_handoff, takes_jam, playing, fade_us, buffering, mixing, mix_in_ms, mix_out, position_ms: _, at_us: _, server_us: _, sync_us: _, rate, index, rev, len, entries, volume, shuffle, repeat, modes, previous, jam, handed_to, received_queue, obeyed, source, sources, library, library_sources, outputs, lyrics, page, apart } = last;
    let ran = |rate: Option<f32>| if *playing && !*buffering { (elapsed_ms as f64 * rate.unwrap_or(1.0) as f64) as i64 } else { 0 };
    let jam_same = match (jam, &now.jam) {
        (Some(a), Some(b)) => jam_same_but_time(a, b, ran),
        (a, b) => a == b,
    };
    // The card can settle a little past the estimate on pause. There is no
    // moving clock to smooth that out, and no reason to suppress a final fix.
    let slack = if *playing && !*buffering { POSITION_SLACK_MS } else { 0 };
    (expected - now.position_ms).abs() <= slack
        && server_same
        && sync_same
        && jam_same
        && *instance == now.instance
        && *listen_handoff == now.listen_handoff
        && *takes_jam == now.takes_jam
        && *playing == now.playing
        && *fade_us == now.fade_us
        && *buffering == now.buffering
        && *mixing == now.mixing
        && *mix_in_ms == now.mix_in_ms
        && *mix_out == now.mix_out
        && *rate == now.rate
        && *index == now.index
        && *rev == now.rev
        && *len == now.len
        && *volume == now.volume
        && *shuffle == now.shuffle
        && *repeat == now.repeat
        && *modes == now.modes
        && *previous == now.previous
        && *handed_to == now.handed_to
        && *received_queue == now.received_queue
        && *obeyed == now.obeyed
        && *library == now.library
        && *library_sources == now.library_sources
        && *sources == now.sources
        && *source == now.source
        && *outputs == now.outputs
        && *entries == now.entries
        && *lyrics == now.lyrics
        && *page == now.page
        && *apart == now.apart
}

/// Whether jam state `now` is `last` with only its mix's position run on, `ran(rate)` ms at the mix's rate.
fn jam_same_but_time(last: &JamState, now: &JamState, ran: impl Fn(Option<f32>) -> i64) -> bool {
    let JamState { remote_songs, members, pending, along, lyrics, ask_first, knocking, music, desk, moves } = last;
    let along_same = match (along, &now.along) {
        (Some(Along { speed, pitch, mix }), Some(b)) => {
            let mix_same = match (mix, &b.mix) {
                (Some(Mix { from, into, plan, position_ms, rate }), Some(m)) => {
                    let at_same = match (position_ms, m.position_ms) {
                        (Some(a), Some(b)) => (a + ran(*rate) - b).abs() <= POSITION_SLACK_MS,
                        (a, b) => *a == b,
                    };
                    at_same && *from == m.from && *into == m.into && *plan == m.plan && *rate == m.rate
                }
                (a, b) => a == b,
            };
            mix_same && *speed == b.speed && *pitch == b.pitch
        }
        (a, b) => a == b,
    };
    along_same && *remote_songs == now.remote_songs && *members == now.members && *pending == now.pending && *lyrics == now.lyrics && *ask_first == now.ask_first && *knocking == now.knocking && *music == now.music && *desk == now.desk && *moves == now.moves
}

fn only_public(songs: &[Song]) -> bool {
    !songs.is_empty() && songs.iter().all(|s| nori_model::is_shared(&s.id))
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
    /// A group host's queue reaches its LAN guest with ids naming each song's member, and a song the
    /// guest adds from it reaches the host as that member's.
    #[test]
    fn a_lan_guest_names_its_group_hosts_songs_by_member() {
        use nori_remote::wire::{Answer, DeviceState, Entry, Member, Op, Room};
        use nori_remote::wire::{JamLyrics, JamState};
        let credit = |id: &str| nori_model::ArtistRef { id: id.into(), name: "A".into() };
        let entry = Entry { id: "1".into(), album_id: Some("al".into()), artists: vec![credit("x"), credit("y"), credit("")], source: Some("a".into()), ..Default::default() };
        let jam = JamState { lyrics: Some(JamLyrics { song: "1".into(), service: "lrclib".into() }), ..Default::default() };
        let state = DeviceState { entries: vec![entry], index: Some(0), jam: Some(jam), ..Default::default() };
        let mut heard = Answer { rooms: vec![Room { members: vec![Member { state: Some(state), ..Default::default() }], ..Default::default() }], ..Default::default() };
        super::songs_of_guest(&mut heard);
        let state = heard.rooms[0].members[0].state.as_ref().expect("its state");
        let guest = state.entries[0].song();
        assert_eq!((guest.id.as_str(), guest.album_id.as_deref(), guest.source.as_deref()), ("1\u{1f}a", Some("al\u{1f}a"), None));
        assert_eq!(guest.artists, [credit("x\u{1f}a"), credit("y\u{1f}a"), credit("")], "each artist opens at its member");
        assert_eq!(state.jam.as_ref().and_then(|j| j.lyrics.as_ref()).map(|l| l.song.as_str()), Some("1\u{1f}a"), "the lyrics of the song it plays");
        let Op::Add { songs, .. } = super::songs_of_host(Op::Add { songs: vec![guest], next: false }) else { panic!("an add") };
        assert_eq!(songs.iter().map(|s| (s.id.as_str(), s.album_id.as_deref(), s.source.as_deref())).collect::<Vec<_>>(), [("1", Some("al"), Some("a"))]);
        assert_eq!(songs[0].artists, [credit("x"), credit("y"), credit("")]);
    }

    #[test]
    fn a_jam_guest_can_request_the_same_id_from_two_sources() {
        let mut jam = Jam::new("j".into(), "k".into(), "host".into(), "Host".into());
        jam.present(&[Member { id: "gus".into(), ..Default::default() }]);
        let (first, second) = ("42\u{1f}a", "42\u{1f}b");
        for id in [first, second, first] {
            let op = songs_of_host(Op::Request { song: Song::only_id(id.into()) });
            jam.apply(By::Member("gus"), op).unwrap();
        }

        let mut state = DeviceState { jam: Some(jam.state()), ..Default::default() };
        songs_of_guest_state(&mut state);
        let pending = state.jam.unwrap().pending;
        let ids = pending.iter().map(|p| (p.song.id.as_str(), p.song.source.as_deref())).collect::<Vec<_>>();
        assert_eq!(ids, [(first, None), (second, None)]);
        let song = jam.apply(By::Host, Op::Decide { request: pending[1].request, accept: true }).unwrap().unwrap();
        assert_eq!((song.id.as_str(), song.source.as_deref()), ("42", Some("b")));
    }

    #[test]
    fn each_output_shows_once_through_the_device_playing_and_none_this_one_reaches() {
        use nori_remote::wire::CastOutput;
        let speaker = |id: &str| CastOutput { plugin: "p".into(), id: id.into(), name: id.to_uppercase(), look: Default::default() };
        let device = |id: &str, outputs: Vec<CastOutput>| RemoteDevice { id: id.into(), name: id.to_uppercase(), kind: DeviceKind::Phone, state: Some(DeviceState { outputs, ..Default::default() }), now: None, age_ms: 0, nearby: true, refused: None, elsewhere: false, page: None };
        let devices = [device("a", vec![speaker("kitchen"), speaker("hall")]), device("b", vec![speaker("kitchen"), speaker("bath")]), device("c", vec![speaker("own")])];
        let list = |active| reached(&[speaker("own")], &devices, active).into_iter().map(|r| (r.output.id, r.device)).collect::<Vec<_>>();
        let pair = |o: &str, d: &str| (o.to_string(), d.to_string());
        assert_eq!(list(None), [pair("kitchen", "a"), pair("hall", "a"), pair("bath", "b")]);
        assert_eq!(list(Some("b")), [pair("kitchen", "b"), pair("bath", "b"), pair("hall", "a")], "the music need not move");
    }

    use super::*;
    use crate::ItemKey;

    struct Quiet;
    impl RemotePlayer for Quiet { fn apply(&self, _: Op) {} fn stop_cast(&self) {} }
    impl crate::library::StarsShown for Quiet {
        fn moved(&self) {}
    }

    impl RemoteShown for Quiet {
        fn changed(&self) {}
        fn marks_changed(&self) {}
        fn jam_ended(&self, _: Option<String>) {}
        fn jam_called(&self, _: JamCall) {}
    }

    /// A guest profile keeps the joining profile's proxy, and its headers and TLS exceptions only for a jam
    /// on that profile's server: another server never gets them.
    #[test]
    fn a_jam_guest_connects_as_the_join_did() {
        use crate::settings::SavedServer;
        let proxy = crate::proxy::SavedProxy { host: "203.0.113.9".into(), port: 1080, login: None };
        let joining = SavedServer {
            url: "https://music.example".into(),
            headers: [("X-Token".to_string(), "t0ken".to_string())].into(),
            allow_self_signed: true,
            client_cert: "p-0011.p12".into(),
            client_cert_password: "pw".into(),
            proxy: Some(proxy.clone()),
            ..Default::default()
        };
        for (url, own_server) in [("https://music.example/", true), ("https://friend.example", false)] {
            let pass = JamPass { url: url.into(), api_key: nori_remote::guest_key("k"), kind: crate::settings::ServerKind::Subsonic };
            let guest = jam_profile(pass, Some(joining.clone()), "guest".into(), "Jam".into());
            assert_eq!(guest.proxy.as_ref(), Some(&proxy), "{url}");
            let kept = (!guest.headers.is_empty(), guest.allow_self_signed, !guest.client_cert.is_empty(), !guest.client_cert_password.is_empty());
            assert_eq!(kept, (own_server, own_server, own_server, own_server), "{url}");
        }
    }

    /// Leaving a jam opens the profile in use before it, not whichever was added last, and drops only
    /// guest profiles.
    #[test]
    fn leaving_a_jam_returns_to_the_profile_before_it() {
        use crate::settings::{SavedServer, ServerList};
        let dir = nori_testdir::TempDir::new("jam-return");
        let settings = crate::settings_store::Settings::new();
        let mut prefs = settings.open(&dir.path().join(crate::db::DB_FILE).to_string_lossy()).unwrap();
        let own = |id: &str| SavedServer { id: id.into(), url: format!("http://{id}"), ..Default::default() };
        let guest = jam_profile(JamPass { url: "http://friend".into(), api_key: nori_remote::guest_key("k"), kind: crate::settings::ServerKind::Subsonic }, None, "guest".into(), "Jam".into());
        prefs.servers = vec![own("navidrome"), own("youtube")];
        prefs.active_server_id = "navidrome".into();
        settings.put(prefs);
        jam_joining(&settings);
        settings.writer.flush();
        let list = ServerList { servers: vec![own("navidrome"), own("youtube"), guest], active_server_id: "guest".into() };
        let back = jam_return(&settings, list);
        assert_eq!(back.active_server_id, "navidrome");
        assert_eq!(back.servers.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["navidrome", "youtube"]);
    }

    fn desktop_mirror() -> Mirror {
        Mirror {
            id: "desk".into(), name: "Desk".into(), kind: DeviceKind::Desktop, rows: Vec::new(), rows_rev: 0, page: None, fade_us: 0,
            duration: 0, at: None, len: 3, rev: 7, playing: true, buffering: false, mixing: false, mix_in_ms: None, mix_out: None,
            position_ms: 0, rate: 1.0, at_us: 0, shuffle: false, repeat: 0, modes: None, previous_queue: None, next: None, previous: None, volume: Some(40), refused: None,
        }
    }

    #[test]
    fn the_players_controls_become_the_devices_commands() {
        let mut m = desktop_mirror();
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
        let m = desktop_mirror();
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
        let mut m = Mirror { len: 0, rev: 0, volume: None, ..desktop_mirror() };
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
        let mut m = Mirror { len: 0, rev: 0, volume: None, ..desktop_mirror() };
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

    /// A computer on a clock of its own, its settings in memory.
    pub(super) fn computer() -> Arc<Remote> {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let sim = Arc::new(nori_tasks::Native::simulated("remote-test", 0).unwrap());
        Remote::with_tasks(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None, sim)
    }

    pub(super) fn guest() -> Arc<Remote> {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        Remote::new(client, RemoteMe { name: "Guest".into(), kind: DeviceKind::Guest }, Arc::new(Quiet), Arc::new(Quiet), None, None)
    }

    /// What a platform announces and whether it looks. The next time it is told anything, another thread
    /// changes it back before the platform is done with the first.
    #[derive(Default)]
    struct Overtaken {
        announces: Mutex<Option<Announcement>>,
        looks: Mutex<bool>,
        change_back: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        changing: Mutex<Option<std::thread::JoinHandle<()>>>,
    }

    impl Overtaken {
        fn overtake(&self) {
            let Some(change) = self.change_back.lock().take() else { return };
            let (done, changed) = std::sync::mpsc::channel();
            *self.changing.lock() = Some(std::thread::spawn(move || {
                change();
                let _ = done.send(());
            }));
            // One made to wait for this one's turn to end never answers here.
            let _ = changed.recv_timeout(Duration::from_millis(200));
        }
    }

    impl Discovery for Overtaken {
        fn announce(&self, door: Option<Announcement>) {
            self.overtake();
            *self.announces.lock() = door;
        }

        fn browse(&self, on: bool) {
            self.overtake();
            *self.looks.lock() = on;
        }
    }

    /// Two threads change this device at once: what the platform is told last is how it ends up. A phone
    /// that began to serve while its group's key changed had its open door withdrawn.
    #[test]
    fn the_platform_is_told_the_latest_of_two_changes_last() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        // A key another device holds: without one there is no door.
        *client.core.lan_jam.write() = Some(("host".into(), "secret".into()));
        let sim = Arc::new(nori_tasks::Native::simulated("remote-discovery", 0).unwrap());
        let platform = Arc::new(Overtaken::default());
        let remote = Remote::with_tasks(client, RemoteMe { name: "Phone".into(), kind: DeviceKind::Phone }, Arc::new(Quiet), Arc::new(Quiet), Some(platform.clone()), None, sim);
        remote.clone().sight(Sight::Nothing);
        let after = |change: fn(Arc<Remote>), back: fn(Arc<Remote>)| {
            let other = remote.clone();
            *platform.change_back.lock() = Some(Box::new(move || back(other)));
            change(remote.clone());
            let changing = platform.changing.lock().take();
            changing.expect("the platform was told").join().unwrap();
            let port = platform.announces.lock().as_ref().map(|a| a.port);
            assert_eq!(port, remote.inner.lock().door.as_ref().map(Door::port), "what is announced is the door that is open");
            (port.is_some(), *platform.looks.lock())
        };
        assert_eq!(after(|r| r.group_keyed(), |r| r.serve(true)), (true, false), "it serves");
        assert_eq!(after(|r| r.group_keyed(), |r| r.group_keyed()), (true, false), "its door opened anew twice");
        assert_eq!(after(|r| r.group_keyed(), |r| r.serve(false)), (false, false), "it serves no more");
        assert_eq!(after(|r| r.watch(true), |r| r.watch(false)), (false, false), "nothing asks for other devices");
        remote.stop();
    }

    #[test]
    fn a_library_on_the_previous_network_is_unavailable_as_soon_as_the_relay_route_goes() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        *client.nets.lock() = || vec![lan::Net { ip: [10, 0, 0, 2].into(), prefix: 24 }];
        let remote = Remote::new(client, RemoteMe { name: "Phone".into(), kind: DeviceKind::Phone }, Arc::new(Quiet), Arc::new(Quiet), None, None);
        {
            let mut i = remote.inner.lock();
            i.group.push(Member {
                id: "desk".into(),
                state: Some(wire::DeviceState { library: vec!["192.168.1.3:1234".into()], ..Default::default() }),
                ..Default::default()
            });
            i.routes.insert("desk".into(), "holder".into());
            i.catalogs.announce("holder", vec![None]);
        }
        assert!(remote.library_available(&None), "the relay still reaches the owner");
        remote.group_left("holder", false);
        assert!(!remote.library_available(&None), "a remembered address on the old Wi-Fi cannot answer");
        remote.inner.lock().group[0].state.as_mut().unwrap().library = vec!["10.0.0.3:1234".into()];
        assert!(remote.library_available(&None), "a local route can work without the relay");
        remote.stop();
    }

    #[test]
    fn a_guest_whose_songs_are_refused_stops_listening_until_it_asks_again() {
        let remote = guest();
        remote.clone().cannot_listen();
        assert_eq!(remote.inner.lock().listening(), Listening::Watching, "only a guest listening can be refused");
        {
            let mut i = remote.inner.lock();
            i.guest = GuestJam::Listening { listen: Box::default(), refused: false };
        }
        remote.clone().cannot_listen();
        assert_eq!(remote.inner.lock().listening(), Listening::Refused);
        assert!(remote.inner.lock().lead(0).is_none(), "nothing is followed");
        remote.clone().listen(false);
        remote.clone().listen(true);
        assert_ne!(remote.inner.lock().listening(), Listening::Refused, "asked again, it tries again");
        remote.stop();
    }

    #[test]
    fn a_guest_whose_jam_is_over_listens_along_no_more() {
        let remote = guest();
        remote.clone().listen(true);
        assert!(remote.inner.lock().guest.listen().is_some());
        remote.clone().jam_leave();
        remote.clone().listen(true);
        assert!(matches!(remote.inner.lock().guest, GuestJam::Over), "a jam left is not listened to again");
        remote.stop();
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
    fn a_search_does_not_poll_a_disconnected_device() {
        let mut i = Inner { active: Active::Here { discovering: true }, ..Inner::default() };
        assert!(i.follows_peer("phone"));
        i.apart.choose("phone", true, None);
        assert!(!i.follows_peer("phone") && i.follows_peer("tv"));
        i.watching = true;
        assert!(i.follows_peer("phone"), "an open picker shows what it plays");
    }

    #[test]
    fn a_group_names_its_songs_for_paired_devices_only() {
        let (_dir, g, _a, _b) = crate::sources::tests::saved_group();
        let laptop = Remote::new(g.clone(), RemoteMe { name: "T".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None);
        assert!(laptop.door_tag().is_none(), "an account alone does not grant remote access");
        let kind = laptop.state_now(&laptop.inner.lock()).source;
        assert_eq!(kind.as_deref(), Some("subsonic"), "of the member's kind, whose songs the account's devices play");

        let device = |source: &str| Member { id: "phone".into(), name: "phone".into(), kind: DeviceKind::Phone, state: Some(DeviceState { source: Some(source.into()), ..Default::default() }) };
        laptop.inner.lock().group = vec![device("subsonic")];
        laptop.inner.lock().routes.insert("phone".into(), "paired".into());
        let add = |source: &str| Op::Add { songs: vec![Song { id: "s".into(), source: Some(source.into()), ..Default::default() }], next: false };
        laptop.clone().command(1, "phone".into(), add("a"));
        assert_eq!(laptop.inner.lock().refused.get("phone").copied(), None, "the member's song goes");
        laptop.clone().command(2, "phone".into(), add("b"));
        assert_eq!(laptop.inner.lock().refused.get("phone").copied(), Some(Refusal::OtherSource), "another member's does not");
    }

    /// A device of the account taking a group's queue, which holds another member's song it can't play, is
    /// told why, and the queue plays on here; one of only the speaking member's songs goes. The device
    /// stops waiting for the queue refused.
    #[test]
    fn a_group_keeps_a_queue_the_device_taking_it_cant_play() {
        #[derive(Default)]
        struct Player(Mutex<Vec<Op>>);
        impl RemotePlayer for Player {
            fn stop_cast(&self) {}
            fn apply(&self, op: Op) {
                self.0.lock().push(op);
            }
        }
        let (_dir, g, _a, _b) = crate::sources::tests::saved_group();
        let player = Arc::new(Player::default());
        let laptop = Remote::new(g.clone(), RemoteMe { name: "T".into(), kind: DeviceKind::Desktop }, player.clone(), Arc::new(Quiet), None, None);
        let song = |source: &str, id: &str| ItemKey { source: Some(source.into()), id: id.into() };
        let take = || Op::Transfer { to: "phone".into(), listen_handoff: false, sources: Vec::new(), takes_jam: false };
        assert_eq!(laptop.carry_out(&Via::Group, "phone", 0, take(), None), Err(Refusal::Stale), "with no queue the phone must stop waiting");
        g.core.session.set(vec![song("a", "1"), song("b", "2")], Some(0), false, None);
        assert_eq!(laptop.carry_out(&Via::Group, "phone", 1, take(), None), Err(Refusal::OtherSource));
        assert!(player.0.lock().is_empty(), "it plays on here");
        assert_eq!(laptop.inner.lock().handed_to, None);
        g.core.session.set(vec![song("a", "1")], Some(0), false, None);
        assert_eq!(laptop.carry_out(&Via::Group, "phone", 2, take(), None), Ok(()));
        assert_eq!(*player.0.lock(), [Op::Pause], "handed over");
        let station = Op::Add { songs: vec![crate::RadioStation { id: "9".into(), stream_url: "http://fm4.example/live".into(), ..Default::default() }.song()], next: false };
        assert_eq!(laptop.carry_out(&Via::Group, "phone", 3, station.clone(), None), Ok(()));
        assert_eq!(player.0.lock().last(), Some(&station), "a station from the account's own device plays from its address");

        let (phone, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://a".into(), ..Default::default() });
        let phone = Remote::new(phone, RemoteMe { name: "P".into(), kind: DeviceKind::Phone }, Arc::new(Quiet), Arc::new(Quiet), None, None);
        phone.inner.lock().active.set_mirror(Some(Mirrored::new("laptop".into(), 0)));
        phone.inner.lock().routes.insert("laptop".into(), "paired".into());
        phone.pull("laptop".into());
        let asked = phone.inner.lock().active.taking().map(|t| t.id).expect("asked for the laptop's queue");
        note(&mut phone.inner.lock(), "laptop", asked, Some(Refusal::OtherSource), 0);
        let i = phone.inner.lock();
        assert!(i.active.taking().is_none() && i.active.mirror().is_some_and(|m| m.id == "laptop"), "the laptop still plays");
        assert_eq!(i.refused.get("laptop").copied(), Some(Refusal::OtherSource), "said why");
    }

    fn with_nearby_phone(group: &Arc<Client>, dir: &nori_testdir::TempDir) -> (Arc<Remote>, Arc<Sends>) {
        let mut prefs = group.core.session.settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
        prefs.remote_control = true;
        group.core.session.settings.put(prefs);
        let remote = Remote::new(group.clone(), RemoteMe { name: "T".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None);
        let sends = Arc::new(Sends::default());
        *remote.out.lock() = Some(Outbox(sends.clone()));
        let member = Member { id: "phone".into(), name: "phone".into(), kind: DeviceKind::Phone, state: None };
        remote.inner.lock().peers.push(Peer { device: None, tag: String::new(), clock: ClockSync::default(), library_marks: true, service: "phone".into(), bases: vec!["http://phone.test".into()], failed: 0, member, received: 0, since: None, poller: None, lost: false });
        (remote, sends)
    }

    /// Another device of the group follows this one: its state is made as it changes.
    fn followed(remote: &Remote) {
        let mut i = remote.inner.lock();
        i.serving = true;
        i.routes.insert("follower".into(), "its-group-id".into());
    }

    #[test]
    fn a_state_nobody_reads_is_made_once_somebody_asks() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let remote = Remote::new(client, RemoteMe { name: "Phone".into(), kind: DeviceKind::Phone }, Arc::new(Quiet), Arc::new(Quiet), None, None);
        remote.clone().serve(true);
        let volume = || remote.inner.lock().published.as_ref().and_then(|(s, _)| s.volume);
        let seq = || remote.inner.lock().seq;
        for volume in 0..50 {
            remote.clone().played(Playing { playing: true, volume: Some(volume), ..Default::default() });
        }
        assert_eq!((volume(), seq()), (None, 0), "nobody there: nothing made");
        remote.freshen(&mut remote.inner.lock());
        assert_eq!((volume(), seq()), (Some(49), 1), "asked, it is as it is now");
        remote.freshen(&mut remote.inner.lock());
        assert_eq!(seq(), 1, "nothing changed since");
        followed(&remote);
        remote.clone().played(Playing { playing: true, volume: Some(7), ..Default::default() });
        assert_eq!((volume(), seq()), (Some(7), 2), "followed, each change is made at once");
        remote.stop();
    }

    fn announced_favorites(sends: &Sends) -> Vec<bool> {
        sends.queue.lock().waiting.drain(..).filter_map(|out| {
            let Out::Send(_, out) = out else { return None };
            let Some(Body::Command { op, .. }) = out.body else { return None };
            let Op::LibraryMarks { marks } = *op else { return None };
            Some(marks[0].on)
        }).collect()
    }

    const REFUSED: &str = r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"no"}}}"#;

    fn check_repeated_unstar(mirrored: bool, refusal: Option<&str>) {
        use crate::client::{tests::{block, OK}, Starrable::Song};
        use futures_util::FutureExt;
        let (dir, group, wire, _) = crate::sources::tests::saved_group();
        let (remote, sends) = with_nearby_phone(&group, &dir);
        let source = group.core.source("a").unwrap();
        source.core.stars.lock().insert(Song, "1".into(), true);
        let unstar = || group.clone().star_in(Some("a".into()), Song, "1".into(), false, Arc::new(Quiet));
        let state = |starred| DeviceState {
            entries: vec![wire::Entry { id: "1".into(), source: Some("a".into()), starred, ..Default::default() }],
            ..Default::default()
        };
        *wire.held.lock() = true;
        {
            let mut first = std::pin::pin!(unstar());
            assert!(first.as_mut().now_or_never().is_none());
            let mut second = std::pin::pin!(unstar());
            assert!(second.as_mut().now_or_never().is_none());
            wire.answer(OK);
            wire.release();
            block(first).unwrap();
            assert!(announced_favorites(&sends).is_empty());
            let marks = liked_since(&state(!mirrored), &state(mirrored));
            assert_eq!(marks.len(), 1);
            remote.marked(marks, MarkOrigin::Mirror);
            if let Some(reply) = refusal {
                wire.answer(reply);
                assert!(block(second).is_err());
            }
        }
        assert!(!source.core.starred(Song, "1", true));
        assert_eq!(announced_favorites(&sends), [false]);
        remote.stop();
    }

    #[test]
    fn refusing_a_repeated_unstar_ignores_a_stale_mirror() {
        check_repeated_unstar(true, Some(REFUSED));
    }

    #[test]
    fn canceling_a_repeated_unstar_still_announces_the_first() {
        check_repeated_unstar(false, None);
    }

    #[test]
    fn canceling_a_favorite_keeps_a_peer_change_after_an_accepted_unstar() {
        use crate::client::{tests::{block, OK}, Starrable::Song};
        use futures_util::FutureExt;
        let (dir, group, wire, _) = crate::sources::tests::saved_group();
        let (remote, sends) = with_nearby_phone(&group, &dir);
        let source = group.core.source("a").unwrap();
        let press = |on| group.clone().star_in(Some("a".into()), Song, "1".into(), on, Arc::new(Quiet));
        let mark = |origin| remote.marked(vec![wire::LibraryMark { kind: Song, id: "1".into(), source: Some("a".into()), on: true }], origin);
        for (after_reply, mirrored) in [(false, false), (true, false), (true, true)] {
            source.core.stars.lock().insert(Song, "1".into(), true);
            *wire.held.lock() = true;
            {
                let mut remove = std::pin::pin!(press(false));
                assert!(remove.as_mut().now_or_never().is_none());
                let mut add = std::pin::pin!(press(true));
                assert!(add.as_mut().now_or_never().is_none());
                if !after_reply { mark(MarkOrigin::Peer); }
                wire.answer(OK);
                wire.release();
                block(remove).unwrap();
                if after_reply { mark(MarkOrigin::Peer); }
                if mirrored { mark(MarkOrigin::Mirror); }
            }
            assert_eq!(source.core.starred(Song, "1", false), after_reply);
            assert_eq!(announced_favorites(&sends), if after_reply { vec![] } else { vec![false] });
        }
        remote.stop();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn overlapping_favorites_on_a_group_and_its_member_announce_once() {
        use crate::client::{tests::{block, OK}, Starrable::Song};
        use futures_util::FutureExt;
        let (dir, group, wire, _) = crate::sources::tests::saved_group();
        let (remote, sends) = with_nearby_phone(&group, &dir);
        let source = group.core.source("a").unwrap();
        for member_first in [false, true] {
            source.core.stars.lock().insert(Song, "1".into(), true);
            *wire.held.lock() = true;
            let mut local = std::pin::pin!(group.clone().star_in(Some("a".into()), Song, "1".into(), false, Arc::new(Quiet)));
            // A paired device writes directly to the member that owns the files.
            let mut paired = std::pin::pin!(crate::providers::hosted::answer_write(&source, wire::HostWrite::Star { kind: Song, id: "1".into(), on: false }));
            if member_first {
                assert!(paired.as_mut().now_or_never().is_none());
                assert!(local.as_mut().now_or_never().is_none());
            } else {
                assert!(local.as_mut().now_or_never().is_none());
                assert!(paired.as_mut().now_or_never().is_none());
            }
            wire.release();
            wire.answer(OK);
            if member_first {
                block(paired).unwrap();
                assert!(announced_favorites(&sends).is_empty());
                wire.answer(REFUSED);
                assert!(block(local).is_err());
            } else {
                block(local).unwrap();
                assert!(announced_favorites(&sends).is_empty());
                wire.answer(OK);
                block(paired).unwrap();
            }
            assert_eq!(announced_favorites(&sends), [false]);
        }
        remote.stop();
    }

    #[test]
    fn overlapping_favorites_only_announce_a_confirmed_mark() {
        use crate::client::{tests::{block, OK}, Starrable::Song};
        use futures_util::FutureExt;
        let (dir, group, wire, _) = crate::sources::tests::saved_group();
        let (remote, sends) = with_nearby_phone(&group, &dir);
        let announced = || announced_favorites(&sends);
        let source = group.core.source("a").unwrap();
        let press = |on| group.clone().star_in(Some("a".into()), Song, "1".into(), on, Arc::new(Quiet));
        let shown = || source.core.starred(Song, "1", false);
        let favorites = crate::cache_policy::Read::StarredItems;
        wire.answer(r#"{"subsonic-response":{"status":"ok","starred2":{}}}"#);
        block(source.read_each(favorites.clone(), |_| {})).unwrap();
        for poll_latest_first in [false, true] {
            for (peer, removed, added, expected) in [
                (Some(true), false, false, true),
                (Some(false), false, false, false),
                (None, false, false, true),
                (Some(true), true, false, false),
                (Some(true), false, true, true),
                (Some(true), true, true, true),
            ] {
                source.core.stars.lock().insert(Song, "1".into(), true);
                *wire.held.lock() = true;
                let mut remove = std::pin::pin!(press(false));
                assert!(remove.as_mut().now_or_never().is_none());
                if let Some(on) = peer {
                    remote.marked(vec![wire::LibraryMark { kind: Song, id: "1".into(), source: Some("a".into()), on }], MarkOrigin::Peer);
                }
                assert!(!shown());
                let mut add = std::pin::pin!(press(true));
                assert!(add.as_mut().now_or_never().is_none());
                assert!(shown(), "the latest press shows immediately");
                wire.release();
                if poll_latest_first {
                    assert!(add.as_mut().now_or_never().is_none(), "the second write still waits for the first");
                    assert!(announced().is_empty());
                }
                for (i, (write, ok)) in [(remove, removed), (add, added)].into_iter().enumerate() {
                    wire.answer(if ok { OK } else { REFUSED });
                    assert_eq!(block(write).is_ok(), ok);
                    if i == 0 {
                        // The mirror can still show the old heart after the server accepted the removal.
                        if !poll_latest_first && removed {
                            remote.marked(vec![wire::LibraryMark { kind: Song, id: "1".into(), source: Some("a".into()), on: true }], MarkOrigin::Peer);
                        }
                        assert!(shown(), "the other press is still pending");
                        assert!(source.star_on_its_way(&favorites).unwrap(), "keep cached reads until both writes finish");
                    }
                }
                assert_eq!(announced(), [expected], "peer {peer:?}, polled latest first {poll_latest_first}, removed {removed}, added {added}");
                assert_eq!(shown(), expected);
                assert!(!source.star_on_its_way(&favorites).unwrap());
            }
        }
        // A poll taken before an accepted unstar can arrive during a later, refused star.
        wire.answer(OK);
        block(press(false)).unwrap();
        assert_eq!(announced(), [false]);
        let reserved = group.clone().prepare_star(Some("a".into()), Song, "1".into(), true, Arc::new(Quiet)).unwrap();
        remote.marked(vec![wire::LibraryMark { kind: Song, id: "1".into(), source: Some("a".into()), on: true }], MarkOrigin::Mirror);
        assert!(shown());
        drop(reserved);
        assert!(!shown(), "a stale mirror cannot confirm an undispatched press");
        assert!(announced().is_empty());
        *wire.held.lock() = true;
        let mut add = std::pin::pin!(press(true));
        assert!(add.as_mut().now_or_never().is_none());
        remote.marked(vec![wire::LibraryMark { kind: Song, id: "1".into(), source: Some("a".into()), on: true }], MarkOrigin::Mirror);
        wire.answer(REFUSED);
        wire.release();
        assert!(block(add).is_err());
        assert_eq!(announced(), [false]);
        assert!(!shown());
        // A second reservation inherits the first one's deferred mark. Neither write leaves.
        let reserve = |on| group.clone().prepare_star(Some("a".into()), Song, "1".into(), on, Arc::new(Quiet)).unwrap();
        for (origin, expected) in [(MarkOrigin::Mirror, false), (MarkOrigin::Peer, true)] {
            for newest_first in [true, false] {
                wire.answer(OK);
                block(press(false)).unwrap();
                assert_eq!(announced(), [false]);
                let add = reserve(true);
                remote.marked(vec![wire::LibraryMark { kind: Song, id: "1".into(), source: Some("a".into()), on: true }], origin);
                let remove = reserve(false);
                let (first, last) = if newest_first { (remove, add) } else { (add, remove) };
                drop(first);
                assert_eq!(shown(), newest_first, "the remaining press stays visible");
                drop(last);
                assert_eq!(shown(), expected, "only an explicit peer change survives both cancellations");
                assert!(announced().is_empty());
            }
        }
        // The latest snapshot can differ from both the earlier mark and the pending press.
        for (id, refused, previous, first) in [
            ("2", true, None, MarkOrigin::Mirror),
            ("3", false, None, MarkOrigin::Mirror),
            ("4", false, Some(false), MarkOrigin::Mirror),
            ("5", true, Some(true), MarkOrigin::Mirror),
            ("6", true, Some(true), MarkOrigin::Peer),
            ("7", false, None, MarkOrigin::Peer),
        ] {
            if let Some(on) = previous {
                remote.marked(vec![wire::LibraryMark { kind: Song, id: id.into(), source: Some("a".into()), on }], MarkOrigin::Mirror);
            }
            *wire.held.lock() = true;
            {
                let mut add = std::pin::pin!(group.clone().star_in(Some("a".into()), Song, id.into(), true, Arc::new(Quiet)));
                assert!(add.as_mut().now_or_never().is_none());
                for (on, origin) in [(true, first), (false, MarkOrigin::Mirror)] {
                    remote.marked(vec![wire::LibraryMark { kind: Song, id: id.into(), source: Some("a".into()), on }], origin);
                    assert!(source.core.starred(Song, id, false));
                }
                if refused {
                    wire.answer(REFUSED);
                    wire.release();
                    assert!(block(add).is_err());
                }
            }
            assert!(!source.core.starred(Song, id, true));
            assert_eq!(announced(), if refused { vec![false] } else { vec![] });
        }
        remote.stop();
    }

    #[test]
    fn a_deferred_favorite_reaches_observers_and_the_queue_on_cancellation_or_success() {
        use crate::client::Starrable::Song;
        use futures_util::FutureExt;
        struct Seen(Arc<crate::Core>, Mutex<Vec<bool>>);
        impl RemoteShown for Seen {
            fn changed(&self) {}
            fn marks_changed(&self) {
                assert!(self.0.starring.try_lock().is_some());
                self.1.lock().push(self.0.starred(Song, "1", false));
            }
            fn jam_ended(&self, _: Option<String>) {}
            fn jam_called(&self, _: JamCall) {}
        }
        let (client, wire) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        client.core.session.register(vec![crate::Song::only_id("1".into())]);
        client.core.session.set(vec![ItemKey::own("1")], Some(0), false, None);
        let seen = Arc::new(Seen(client.core.clone(), Mutex::default()));
        let remote = Remote::new(client.clone(), RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), seen.clone(), None, None);
        followed(&remote);
        let published = || remote.inner.lock().published.as_ref().unwrap().0.entries[0].starred;
        {
            *wire.held.lock() = true;
            let mut press = std::pin::pin!(client.star(Song, "1".into(), false, Arc::new(Quiet)));
            assert!(press.as_mut().now_or_never().is_none());
            remote.marked(vec![wire::LibraryMark { kind: Song, id: "1".into(), source: None, on: true }], MarkOrigin::Peer);
            remote.publish();
            assert!(!published());
        }
        assert!(client.core.starred(Song, "1", false));
        assert_eq!(*seen.1.lock(), [true], "notify only when the deferred value is visible");
        assert!(published());

        // A plugin uses a silent StarsShown. The remote observer still needs to see
        // another device's matching unstar when the local write succeeds.
        let mut press = std::pin::pin!(client.star(Song, "1".into(), false, Arc::new(Quiet)));
        assert!(press.as_mut().now_or_never().is_none());
        remote.marked(vec![wire::LibraryMark { kind: Song, id: "1".into(), source: None, on: false }], MarkOrigin::Peer);
        wire.answer(crate::client::tests::OK);
        wire.release();
        crate::client::tests::block(press).unwrap();
        assert_eq!(*seen.1.lock(), [true, false]);
        assert!(!published());
        remote.stop();

        // A paired write reaches the member directly. A peer mark can arrive via
        // the group even if nobody on this device pressed its heart.
        let (_dir, group, wire, _) = crate::sources::tests::saved_group();
        let member = group.core.source("a").unwrap();
        let key = ItemKey { id: "1".into(), source: Some("a".into()) };
        group.core.session.register(vec![crate::Song { source: key.source.clone(), ..crate::Song::only_id(key.id.clone()) }]);
        group.core.session.set(vec![key.clone()], Some(0), false, None);
        let seen = Arc::new(Seen(member.core.clone(), Mutex::default()));
        let remote = Remote::new(group.clone(), RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), seen.clone(), None, None);
        followed(&remote);
        *wire.held.lock() = true;
        let mut press = std::pin::pin!(member.star(Song, key.id.clone(), false, Arc::new(Quiet)));
        assert!(press.as_mut().now_or_never().is_none());
        remote.marked(vec![wire::LibraryMark { kind: Song, id: key.id, source: key.source, on: true }], MarkOrigin::Peer);
        remote.publish();
        assert!(seen.1.lock().is_empty());
        wire.answer(REFUSED);
        wire.release();
        assert!(crate::client::tests::block(press).is_err());
        assert_eq!(*seen.1.lock(), [true]);
        assert!(remote.inner.lock().published.as_ref().unwrap().0.entries[0].starred);
        remote.stop();
    }

    /// A like made on a group's computer reaches the account's nearby devices named as they name the song:
    /// the speaking member's song as their own.
    #[test]
    fn a_groups_likes_reach_the_accounts_devices_as_theirs() {
        let (dir, g, _a, _b) = crate::sources::tests::saved_group();
        let (laptop, sends) = with_nearby_phone(&g, &dir);
        followed(&laptop);
        laptop.publish();
        // The relay clock changed since the last state. Liking a song outside
        // the queue must not send the whole window just to update that clock.
        let seq = {
            let mut i = laptop.inner.lock();
            i.published.as_mut().unwrap().0.sync_us = Some(0);
            i.seq
        };
        g.core.source("a").unwrap().core.stars.lock().insert(crate::client::Starrable::Song, "1".into(), true);
        laptop.sync_mark(crate::client::Starrable::Song, ItemKey { source: Some("a".into()), id: "1".into() }, Some(true));
        // The account can't save a playlist seal. It belongs to this device alone.
        g.core.source("a").unwrap().core.stars.lock().insert(crate::client::Starrable::Playlist, "p".into(), true);
        laptop.sync_mark(crate::client::Starrable::Playlist, ItemKey { source: Some("a".into()), id: "p".into() }, Some(true));
        let told: Vec<Op> = sends.queue.lock().waiting.drain(..).filter_map(|o| match o {
            Out::Send(_, out) => match out.body {
                Some(Body::Command { op, .. }) => Some(*op),
                _ => None,
            },
            _ => None,
        }).collect();
        assert_eq!(laptop.inner.lock().seq, seq);
        let [Op::LibraryMarks { marks }] = &told[..] else { panic!("one like told: {told:?}") };
        assert_eq!((marks[0].id.as_str(), marks[0].on, marks[0].source.as_deref()), ("1", true, None));
        laptop.marked(vec![wire::LibraryMark { kind: crate::client::Starrable::Playlist, id: "p".into(), on: false, source: Some("a".into()) }], MarkOrigin::Peer);
        assert_eq!(g.core.source("a").unwrap().core.stars.lock().get(crate::client::Starrable::Playlist, "p"), Some(true));
    }

    /// A group's speaking member's songs go out as the account's other devices' own, and theirs come in as
    /// that member's; another member's keep their source, and renaming in twice changes nothing.
    #[test]
    fn a_groups_songs_are_named_as_its_member_to_the_accounts_devices() {
        use nori_remote::wire::{Answer, Entry, Member, Room};
        let (_dir, g, _a, _b) = crate::sources::tests::saved_group();
        let n = Naming::of(&g).expect("a group speaks as a member");
        let song = |source: Option<&str>| Song { id: "s".into(), source: source.map(Into::into), ..Default::default() };
        let sources = |op: Op| match op {
            Op::Add { songs, .. } => songs.into_iter().map(|s| s.source).collect::<Vec<_>>(),
            _ => panic!("an add"),
        };
        let add = |songs| Op::Add { songs, next: false };
        assert_eq!(sources(n.out_op(add(vec![song(Some("a")), song(Some("b"))]))), [None, Some("b".into())]);
        assert_eq!(sources(n.in_op(n.in_op(add(vec![song(None), song(Some("b"))])))), [Some("a".into()), Some("b".into())]);
        let Op::Star { source, .. } = n.in_op(Op::Star { id: "s".into(), on: true, source: None }) else { panic!("a star") };
        assert_eq!(source.as_deref(), Some("a"));

        let entry = |source: Option<&str>| Entry { id: "s".into(), source: source.map(Into::into), ..Default::default() };
        let state = DeviceState { entries: vec![entry(Some("a")), entry(Some("b"))], ..Default::default() };
        assert_eq!(n.out_state(state).entries.iter().map(|e| e.source.clone()).collect::<Vec<_>>(), [None, Some("b".into())]);
        let mut heard = Answer { rooms: vec![Room { members: vec![Member { state: Some(DeviceState { entries: vec![entry(None)], ..Default::default() }), ..Default::default() }], ..Default::default() }], ..Default::default() };
        n.in_answer(&mut heard);
        assert_eq!(heard.rooms[0].members[0].state.as_ref().unwrap().entries[0].source.as_deref(), Some("a"));

        let (plain, _) = crate::client::tests::client(crate::client::NetProfile::default());
        assert!(Naming::of(&plain).is_none(), "a profile alone speaks as itself");
    }

    #[test]
    fn songs_go_only_to_a_device_of_the_same_source() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let remote = Remote::new(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None);
        let device = |id: &str, source: Option<&str>| Member { id: id.into(), name: id.into(), kind: DeviceKind::Phone, state: Some(DeviceState { source: source.map(Into::into), ..Default::default() }) };
        {
            let mut i = remote.inner.lock();
            i.group = vec![device("youtube", Some("fm.nori.youtube-music")), device("same", Some("subsonic")), device("older", None)];
            i.routes = i.group.iter().map(|m| (m.id.clone(), format!("group-{}", m.id))).collect();
        }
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

    #[test]
    fn a_lost_door_reply_does_not_skip_twice() {
        #[derive(Default)]
        struct Player(Mutex<Vec<Op>>);
        impl RemotePlayer for Player {
            fn stop_cast(&self) {}
            fn apply(&self, op: Op) {
                self.0.lock().push(op);
            }
        }

        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let player = Arc::new(Player::default());
        let remote = Remote::new(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, player.clone(), Arc::new(Quiet), None, None);
        remote.obey(Via::Door, "phone".into(), 4, Op::Next, None, 1);
        remote.obey(Via::Door, "phone".into(), 5, Op::Pause, None, 2);
        remote.obey(Via::Group, "phone".into(), 4, Op::Next, None, 3);
        remote.obey(Via::Group, "other".into(), 4, Op::Next, None, 4);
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
            let remote = Remote::new(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None);
            let ids: Vec<u64> = (0..used).map(|_| remote.inner.lock().next_id()).collect();
            remote.clone().stop();
            ids[0]
        };
        let before = first_id(1_000);
        assert!(first_id(1) > before + 1_000);
    }

    /// A nearby device whose door has not answered a poll yet is sent to through the group's room. Its
    /// door would keep the queue it hands over for a poll, and the first poll takes none: the device
    /// paused, and nothing played here.
    #[test]
    fn a_door_is_sent_to_once_it_answered_a_poll() {
        let mut i = Inner::default();
        let member = Member { id: "phone".into(), name: "phone".into(), kind: DeviceKind::Phone, state: None };
        i.peers.push(Peer { device: None, tag: String::new(), clock: ClockSync::default(), library_marks: false, service: "phone".into(), bases: vec!["http://phone.test".into()], failed: 0, member, received: 0, since: None, poller: None, lost: false });
        assert!(i.link_to("phone").is_none(), "nothing reaches it yet");
        i.routes.insert("phone".into(), "its-group-id".into());
        assert!(matches!(i.link_to("phone"), Some(Link::Group(device)) if device == "its-group-id"), "the room, until its door answered");
        i.peers[0].since = Some(4);
        assert!(matches!(i.link_to("phone"), Some(Link::Lan { then: Some(device), .. }) if device == "its-group-id"), "its door, with the room behind it");
    }

    #[test]
    fn reconnecting_does_not_ask_for_a_queue_page_already_delivered() {
        let mut i = Inner::default();
        let link = Link::Group("player".into());
        for id in [1, 2] {
            assert!(i.keep_unanswered("desk", id, Some(&link), &Op::Page { from: id as u32 * PAGE, count: PAGE, waits: true, since: None }, None, 0));
        }
        let page = || Body::Page { id: 1, rev: 7, from: PAGE, entries: Vec::new(), digest: None, edit: None, waits: true };
        heard(&mut i, "other", page(), 1);
        assert_eq!(i.again("desk", 2).len(), 2, "another player cannot answer");
        heard(&mut i, "desk", page(), 3);
        let retry = i.again("desk", 4);
        assert_eq!(retry.len(), 1, "only the page still missing needs a retry");
        assert!(matches!(retry[0].body, Some(Body::Command { id: 2, .. })));
    }

    /// This device picked again while the queue it asked for is on its way keeps waiting for that
    /// queue: asked once, it is still taken when it comes, also after the controls came back here. The
    /// request is held in flight: one that failed would end the wait.
    #[test]
    fn picking_here_again_keeps_the_queue_asked_for() {
        let (client, net) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        *net.held.lock() = true;
        let remote = Remote::new(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None);
        let playing = DeviceState { index: Some(0), playing: true, ..Default::default() };
        {
            let mut i = remote.inner.lock();
            let member = Member { id: "phone".into(), name: "phone".into(), kind: DeviceKind::Phone, state: Some(playing.clone()) };
            i.peers.push(Peer { device: None, tag: String::new(), clock: ClockSync::default(), library_marks: false, service: "phone".into(), bases: vec!["http://phone.test".into()], failed: 0, member, received: 0, since: Some(1), poller: None, lost: false });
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
        let remote = Remote::with_tasks(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None, sim.clone());
        remote.out(Out::send(Link::Host, Outgoing { to: None, body: None, ..Default::default() }));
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

    /// The player is on the next song as soon as it has read this one to its end. Guests hear this one
    /// still: it stays shared until it is over, through the mix too.
    #[test]
    fn the_song_heard_stays_shared_while_the_player_reads_the_next() {
        let remote = computer();
        let session = remote.client.session();
        session.set((0..8).map(|i| ItemKey::own(format!("s{i}"))).collect(), Some(0), false, None);
        {
            let mut hosted = Hosted::new(Jam::new("room".into(), "invite".into(), remote.id.clone(), "Test".into()), "link".into());
            hosted.plugin = Some(wire::JamPlugin { id: "p".into(), streams: wire::GuestStreams::HostAddress, name: "P".into() });
            remote.inner.lock().host = HostJam::Hosting(Box::new(hosted));
        }
        let shares = |playing: Playing| {
            remote.inner.lock().playing = playing;
            remote.share_window();
            let i = remote.inner.lock();
            let mut at: Vec<usize> = session.playlist(|p| i.hosted().unwrap().sharing.iter().filter_map(|seq| p.index_of(*seq)).collect());
            at.sort();
            at
        };
        let hears = |index| Playing { playing: true, index: Some(index), ..Default::default() };
        assert_eq!(shares(Playing::default()), [0, 1]);
        session.moved_to(1);
        assert_eq!(shares(hears(0)), [0, 1, 2], "read to its end, heard still");
        assert_eq!(shares(Playing { mixing: true, mix_from: Some(0), ..hears(1) }), [0, 1, 2], "mixed out of");
        assert_eq!(shares(Playing { mix_from: Some(0), ..hears(1) }), [0, 1, 2], "over, and kept a while");
        session.moved_to(5);
        assert_eq!(shares(hears(1)), [0, 1, 2, 5, 6], "a jump shares nothing it passes over");
        assert_eq!(shares(hears(5)), [0, 1, 2, 5, 6]);
        session.moved_to(6);
        assert_eq!(shares(hears(6)), [1, 2, 5, 6, 7], "the one over longest goes");
        session.moved_to(1);
        assert_eq!(shares(hears(1)), [1, 2, 5, 6, 7], "back to one still shared");
        remote.stop();
    }

    /// The addresses a plugin's songs are resolved to for a jam's guests come on a thread of their own:
    /// the remote goes on answering while the provider takes its time, and each lands with its entry.
    #[test]
    fn a_slow_address_for_guests_holds_up_nothing() {
        let (client, release) = crate::providers::fake::resolving_held();
        let songs = [ItemKey::own("f-1"), ItemKey::own("f-2")];
        client.session().set(songs.to_vec(), Some(0), false, None);
        let sim = Arc::new(nori_tasks::Native::simulated("remote-test", 0).unwrap());
        let remote = Remote::with_tasks(client.clone(), RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None, sim.clone());
        {
            let mut hosted = Hosted::new(Jam::new("room".into(), "invite".into(), remote.id.clone(), "Test".into()), "link".into());
            hosted.plugin = Some(wire::JamPlugin { id: "p".into(), streams: wire::GuestStreams::HostAddress, name: "P".into() });
            remote.inner.lock().host = HostJam::Hosting(Box::new(hosted));
        }
        remote.share_window();
        let (answered, heard) = std::sync::mpsc::channel();
        remote.spawn(async move {
            let _ = answered.send(());
        });
        let settling = sim.clone();
        std::thread::spawn(move || settling.settle());
        assert_eq!(heard.recv_timeout(nori_testdir::STUCK), Ok(()), "the remote waited for the provider");
        drop(release);
        let resolving = remote.inner.lock().hosted().and_then(|h| h.resolving.clone()).expect("resolving");
        let (done, after) = std::sync::mpsc::channel();
        resolving.spawn(Box::pin(async move {
            let _ = done.send(());
        }));
        after.recv_timeout(nori_testdir::STUCK).unwrap();
        let seqs = client.core.session.playlist(|p| p.seqs().to_vec());
        let addressed = remote.inner.lock().hosted().map(|h| h.addressed.clone()).unwrap();
        let url = |seq| match addressed.get(&seq) {
            Some(wire::Shared::Ready { url, .. }) => url.clone(),
            other => panic!("not addressed: {other:?}"),
        };
        assert_eq!([url(seqs[0]), url(seqs[1])], ["https://fake.example/f-1", "https://fake.example/f-2"]);
        remote.stop();
    }

    /// A jam on this device's own door is reached by its address, which no other device has.
    #[test]
    fn a_jam_on_this_devices_door_stays() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let sim = Arc::new(nori_tasks::Native::simulated("remote-test", 0).unwrap());
        let remote = Remote::with_tasks(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None, sim);
        let host = |room: &str| HostJam::Hosting(Box::new(Hosted::new(Jam::new(room.into(), "invite".into(), remote.id.clone(), "Test".into()), "link".into())));
        remote.inner.lock().host = host(LAN_JAM);
        assert_eq!(remote.inner.lock().jam_stays("other", true), Some(Refusal::JamStaysHere));
        remote.inner.lock().host = host("room");
        assert_eq!(remote.inner.lock().jam_stays("other", true), None);
        remote.stop();
    }

    #[test]
    fn stop_returns_while_a_task_starts_another() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let sim = Arc::new(nori_tasks::Native::simulated("remote-test", 0).unwrap());
        let remote = Remote::with_tasks(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None, sim.clone());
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
    fn a_held_lan_playhead_tracks_the_players_clock_drift() {
        let desk = computer();
        let now = desk.now();
        let start = now - 120_000_000;
        // The phone clock is two seconds ahead at the start and gains 400 ppm.
        let phone = |t: i64| t + 2_000_000 + (t - start) / 2_500;
        let mut clock = ClockSync::default();
        let state = DeviceState { playing: true, position_ms: 10_000, at_us: Some(phone(start)), rate: Some(1.25), ..Default::default() };
        let member = Member { id: "phone".into(), name: "Phone".into(), kind: DeviceKind::Phone, state: Some(state) };
        for sample in 0..=8 {
            let t = start + sample * 15_000_000;
            clock.add(clock::Exchange { t1: t - 500, t2: phone(t), t3: phone(t), t4: t + 500 });
        }
        {
            let mut i = desk.inner.lock();
            i.peers.push(Peer { device: None, tag: String::new(), clock, library_marks: false, service: "phone".into(), bases: vec!["http://phone.test".into()], failed: 0, member, received: start, since: Some(1), poller: None, lost: false });
            i.active.set_mirror(Some(Mirrored::new("phone".into(), start)));
        }
        desk.follow_active();
        let mirror = desk.active().unwrap();
        let shown = mirror.position_at(now);
        let expected = 10_000 + (phone(now) - phone(start)) * 5 / 4_000;
        assert_eq!(shown, expected, "a held poll refreshes the clock without changing the song");
        let listed = desk.devices().pop().unwrap();
        assert_eq!(nori_remote::position_now(&listed.state.unwrap(), listed.age_ms), shown);
        let later = now + 15_000_000;
        let expected = 10_000 + (phone(later) - phone(start)) * 5 / 4_000;
        assert!(mirror.position_at(later).abs_diff(expected) <= 1, "the mirror follows the same clock until the next poll");
    }

    #[test]
    fn a_guest_keeps_the_hosts_time_between_clock_updates() {
        for (server_us, drift) in [(None, 1), (Some(7_000_000), -1)] {
            let guest = computer();
            let now = guest.now();
            let start = now - 120_000_000;
            // The host (or the shared server) gains or loses 400 ppm on the guest.
            let there = |t: i64| t + 2_000_000 + drift * (t - start) / 2_500;
            let state = DeviceState {
                jam: Some(JamState::default()), playing: true, position_ms: 10_000, rate: Some(1.25),
                at_us: Some(there(start) - server_us.unwrap_or(0)), server_us, ..Default::default()
            };
            {
                let mut i = guest.inner.lock();
                let host = Member { id: "host".into(), state: Some(state), ..Default::default() };
                i.received.insert(host.id.clone(), start + 320_000);
                i.rooms.push(Room { room: "jam".into(), jam: true, members: vec![host] });
            }
            assert_eq!(guest.jam_playing().unwrap().at_us, start + 320_000, "only the arrival is known so far");
            {
                let mut i = guest.inner.lock();
                let clock = if server_us.is_some() { &mut i.server_clock } else { &mut i.host_clock };
                for sample in 0..=8 {
                    let t = start + sample * 15_000_000;
                    clock.add(clock::Exchange { t1: t - 500, t2: there(t), t3: there(t), t4: t + 500 });
                }
            }
            let mirror = guest.jam_playing().unwrap();
            let view = guest.jam_view().unwrap();
            assert_eq!(view.age_ms, (there(now) - there(start)) / 1_000);
            assert!(nori_remote::position_now(&view.queue.unwrap(), view.age_ms).abs_diff(mirror.position_at(now)) <= 1);
            let later = now + 15_000_000;
            let expected = 10_000 + (there(later) - there(start)) * 5 / 4_000;
            let shown = mirror.position_at(later);
            assert!(shown.abs_diff(expected) <= 1, "server {server_us:?}, shown {shown}, expected {expected}");
            assert_eq!(mirror.at_us, start, "later exchanges preserve the original seek time");
            {
                let mut i = guest.inner.lock();
                let pause = i.rooms[0].members[0].state.as_mut().unwrap();
                pause.playing = false;
                pause.fade_us = 180_000;
            }
            let paused = guest.jam_playing().unwrap();
            assert_eq!(paused.fade_us, (180_000 - drift * 72) as u32);
            assert!(paused.position_at(now).abs_diff(10_225) <= 1);
        }
    }

    #[test]
    fn a_late_follower_gets_the_volume_reported_between_player_events() {
        let remote = computer();
        remote.clone().serve(true);
        for volume in [Some(80), Some(0), None] {
            remote.clone().volume_changed(volume);
            remote.clone().played_read(|last| Playing { playing: true, volume: last, ..Default::default() });
            remote.freshen(&mut remote.inner.lock());
            assert_eq!(remote.inner.lock().published.as_ref().unwrap().0.volume, volume);
        }
        remote.stop();
    }

    #[test]
    fn an_engine_read_does_not_count_its_lock_wait_twice() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let sim = Arc::new(nori_tasks::Native::simulated("read-lock", 0).unwrap());
        let remote = Remote::with_tasks(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None, sim.clone());
        remote.clone().played_read(|_| {
            // The engine projects the status once it has the lock.
            sim.pass(Duration::from_millis(40));
            Playing { playing: true, rate: 1.25, position_ms: 10_050, ..Default::default() }
        });
        sim.pass(Duration::from_millis(8));
        assert_eq!(remote.state_now(&remote.inner.lock()).position_ms, 10_060);
    }

    #[test]
    fn a_published_position_keeps_the_time_of_the_sample_between_milliseconds() {
        let remote = computer();
        let mut i = remote.inner.lock();
        let now = remote.now();
        i.playing_at = Some(now - 7_999);
        for rate in [1.0, 1.25, 0.75] {
            i.playing = Playing { playing: true, rate, position_ms: 10_000, ..Default::default() };
            let s = remote.state_now(&i);
            // The guest projects the whole milliseconds on the wire from the timestamp beside them.
            let guest = s.position_ms as f64 + (now - s.at_us.unwrap()) as f64 * nori_remote::pace(&s) / 1000.0;
            assert!((guest - (10_000.0 + 7.999 * rate as f64)).abs() < 0.001, "at {rate}x the guest got {guest}");
        }
    }

    #[test]
    fn published_state_uses_one_player_report() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        client.core.session.set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, None);
        let remote = Remote::new(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None);
        followed(&remote);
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
    fn a_queue_too_long_to_send_goes_as_the_part_around_its_song() {
        let songs: Vec<Song> = (0..1_000).map(|n| Song { id: format!("s{n}"), title: "t".repeat(100), ..Default::default() }).collect();
        let one = serde_json::to_vec(&songs[999]).unwrap().len() + 1;
        let replace = |order: Option<Vec<u32>>, index: u32| Op::Replace {
            shuffle: order.is_some(), songs: songs.clone(), index, position_ms: 7, play: true, order, repeat: 0, transfer: None, listen: None, mix: None,
            marks: Some(nori_model::QueueMarks { queued: vec![300, 951], auto: vec![999], ..Default::default() }), jam: None,
        };
        assert_eq!(fitted(replace(None, 950), usize::MAX), replace(None, 950), "one that fits goes whole");
        let Op::Replace { songs: sent, index, position_ms: 7, marks: Some(marks), .. } = fitted(replace(None, 950), one * 100) else { panic!() };
        assert_eq!((sent[index as usize].id.as_str(), sent.last().unwrap().id.as_str()), ("s950", "s999"), "all that is still to come");
        assert!((100..=102).contains(&sent.len()) && sent[0].id == format!("s{}", 1_000 - sent.len()));
        assert_eq!((marks.queued, marks.auto), (vec![index + 1], vec![index + 49]));
        // Shuffled: by turn, not by place.
        let order: Vec<u32> = (0..1_000).rev().collect();
        let mut measured = 0;
        let kept = songs_that_fit(&songs, 500, Some(&order), false, 100, |_| { measured += 1; 1 });
        assert_eq!(kept.iter().filter(|&&k| k).count(), 100);
        assert_eq!(measured, 101, "stop at the first song over budget");
        let Op::Replace { songs: sent, index, order: Some(order), .. } = fitted(replace(Some(order), 500), one * 100) else { panic!() };
        assert_eq!((sent[index as usize].id.as_str(), order.len()), ("s500", sent.len()));
        assert!(sent.iter().any(|s| s.id == "s405") && !sent.iter().any(|s| s.id == "s501"), "what plays after it, not what played before");
        let Op::Add { songs: sent, .. } = fitted(Op::Add { songs: songs.clone(), next: false }, one * 10) else { panic!() };
        assert!((10..=11).contains(&sent.len()) && sent[0].id == "s0");
    }

    #[test]
    fn a_partial_handoff_keeps_the_next_song_across_the_repeat_boundary() {
        use nori_player::playlist::{REPEAT_ALL, REPEAT_ONE};

        let songs: Vec<Song> = (0..300).map(|n| Song { id: format!("s{n:03}"), ..Default::default() }).collect();
        let most = 3 * (serde_json::to_vec(&songs[0]).unwrap().len() + 1);
        for repeat in [REPEAT_ALL, REPEAT_ONE] {
            let op = Op::Replace {
                songs: songs.clone(), index: 0, position_ms: 7_000, play: true, order: Some((0..300).rev().collect()),
                shuffle: true, repeat, transfer: Some(1), listen: None, mix: None, marks: None, jam: None,
            };
            let Op::Replace { songs, index, position_ms, order, shuffle, repeat, marks, .. } = fitted_with(op, most, true, |_| {}) else { panic!() };
            assert_eq!((songs.len(), position_ms), (3, 7_000));
            let receiver = nori_queue::Session::new(crate::settings_store::Settings::new());
            receiver.handed(songs.into_iter().map(|s| nori_model::ItemKey::own(s.id)).collect(), index, order, shuffle, repeat, marks);
            receiver.playlist(|p| {
                assert_eq!(p.current_id().unwrap().id, "s000");
                assert_eq!(p.ids()[p.next().unwrap()].id, "s299");
                assert_eq!(p.ids()[p.previous().unwrap()].id, "s001");
            });
        }
    }

    /// How far the user's order reaches goes with a queue handed over, whole or in part, each song in it twice.
    #[test]
    fn a_handoff_says_how_far_the_order_is_settled() {
        let dir = nori_testdir::TempDir::new("settled-handoff");
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://a".into(), ..Default::default() });
        let (laptop, sends) = with_nearby_phone(&client, &dir);
        laptop.inner.lock().routes.insert("phone".into(), "paired".into());
        let session = &client.core.session;
        let count = 300;
        let ids: Vec<ItemKey> = (0..count).map(|i| ItemKey::own(format!("s{}", i % (count / 2)))).collect();
        session.register(ids.iter().map(|k| Song { title: "t".repeat(100), ..Song::only_key(k.clone()) }).collect());
        for to in [10, 25, 40, 250] {
            session.set_shuffled(ids.clone(), (0..count).rev().collect(), None, None);
            let at = |turn: usize| session.playlist(|p| p.upcoming().nth(turn).unwrap() as u32);
            session.move_range(at(2), at(2) + 1, at(to));
            let moved = at(to);
            laptop.transfer(&Via::Group, &laptop.id, "phone".into(), None, Asks::default()).unwrap();
            let sent = sends.queue.lock().waiting.drain(..).find_map(|o| match o {
                Out::Send(_, out) => match out.body {
                    Some(Body::Command { op, .. }) if matches!(*op, Op::Replace { .. }) => Some(*op),
                    _ => None,
                },
                _ => None,
            }).expect("the queue went");
            let arrives = |op: Op| {
                let text = serde_json::to_string(&op).unwrap();
                let Op::Replace { songs, index, order, shuffle, repeat, marks, .. } = serde_json::from_str(&text).unwrap() else { panic!() };
                let there = nori_queue::Session::new(crate::settings_store::Settings::new());
                there.handed(songs.iter().map(crate::Keyed::key).collect(), index, order, shuffle, repeat, marks);
                let last = there.marks().arranged.expect("settled") as usize;
                there.playlist(|p| (p.len(), p.upcoming().position(|i| i == last).unwrap(), p.ids()[last].clone()))
            };
            assert_eq!(arrives(sent.clone()), (count as usize, to, ids[moved as usize].clone()));
            // A hundred songs fit: settled up to the one moved, or all of them.
            let Op::Replace { songs, .. } = &sent else { panic!() };
            let one = serde_json::to_vec(&songs[299]).unwrap().len() + 1;
            let (len, last, id) = arrives(fitted(sent, one * 100));
            assert!((100..=102).contains(&len), "{len}");
            if to < 100 {
                assert_eq!((last, &id), (to, &ids[moved as usize]));
            } else {
                assert_eq!(last, len - 1);
            }
        }
        laptop.stop();
    }

    #[test]
    fn an_edit_keeps_the_whole_queue_shown_until_its_pages_are_in() {
        let entry = |turn: u32, n: u32| Entry { index: turn, turn, id: format!("s{n}"), ..Default::default() };
        let entries = |ids: &[u32], turns: Range<usize>| turns.map(|t| entry(t as u32, ids[t])).collect::<Vec<_>>();
        let ids: Vec<u32> = (0..300).collect();
        let state = DeviceState { seq: 1, index: Some(0), rev: 1, len: 300, entries: entries(&ids, 0..41), ..Default::default() };
        let mut m = Mirrored::new("desk".into(), 0);
        let view = |m: &mut Mirrored| m.view("Desk".into(), DeviceKind::Desktop, None).map(|(m, rows)| m.with(&rows)).unwrap();
        m.heard(&state, 0, "me", None);
        assert_eq!((view(&mut m).rows.len(), m.wanted()), (41, Some((41, PAGE))), "the window alone at first");
        m.page(1, 41, entries(&ids, 41..300), None, None, 0);
        let whole = view(&mut m);
        assert_eq!((whole.rows.len(), whole.rev, whole.at), (300, 1, Some(0)));

        // The song moves on: the same rows, not built again.
        let state = DeviceState { seq: 2, position_ms: 9_000, playing: true, ..state };
        m.heard(&state, 0, "me", None);
        assert_eq!(view(&mut m).rows_rev, whole.rows_rev);

        // One song far down removed: the rows from before stay, with the revision their places are of.
        let fewer: Vec<u32> = ids.iter().copied().filter(|&n| n != 200).collect();
        let edited = DeviceState { seq: 3, rev: 2, len: 299, index: Some(1), entries: entries(&fewer, 0..41), ..state };
        m.heard(&edited, 0, "me", None);
        let kept = view(&mut m);
        assert_eq!((kept.rows.len(), kept.rev, kept.at), (300, 1, Some(1)), "the song playing found among them");
        // A row pressed meanwhile is that song as the queue has it now, at once where that is known.
        assert_eq!(m.placed(8, Op::Jump { index: 20, rev: 1 }), Some(Op::Jump { index: 20, rev: 2 }));
        assert_eq!(m.placed(9, Op::Remove { index: 250, rev: 1 }), None, "not known yet");
        assert!(view(&mut m).rows.iter().all(|r| r.song.id != "s250"), "gone from the rows at once");
        assert!(m.released().is_empty());
        // Taken back before it was sent, the song stands where it was; and is taken out again.
        assert!(m.keeps(&crate::ItemKey::own("s250")) && !m.keeps(&crate::ItemKey::own("s250")));
        assert_eq!(view(&mut m).rows.iter().position(|r| r.song.id == "s250"), Some(250));
        assert_eq!(m.placed(9, Op::Remove { index: 250, rev: 1 }), None);
        m.page(2, 41, entries(&fewer, 41..299), None, None, 0);
        assert_eq!(m.released(), [(9, Some(Op::Remove { index: 249, rev: 2 }))]);
        let now = view(&mut m);
        assert_eq!((now.rows.len(), now.rev), (298, 2), "still without the song taken out, on its way there");
        assert!(now.rows_rev != whole.rows_rev && now.rows.iter().all(|r| r.song.id != "s200"));

        // Its removal is all that happened there: the queue is known without reading it again.
        m.removed = Some((9, 2, 249));
        let fewest: Vec<u32> = fewer.iter().copied().filter(|&n| n != 250).collect();
        let edited = DeviceState { seq: 4, rev: 3, len: 298, obeyed: vec![Obeyed { from: "me".into(), id: 9 }], entries: entries(&fewest, 0..41), ..edited };
        m.heard(&edited, 0, "me", None);
        let now = view(&mut m);
        assert_eq!((now.rows.len(), now.rev, m.wanted()), (298, 3, None));
        assert!(now.rows.iter().zip(&fewest).enumerate().all(|(at, (r, n))| r.song.id == format!("s{n}") && r.index == at as u32));

        // A page that never comes: the songs known now show, and it is asked for again, a few times.
        let more: Vec<u32> = fewest.iter().copied().chain([900]).collect();
        let edited = DeviceState { seq: 5, rev: 4, len: 299, entries: entries(&more, 0..41), ..edited };
        m.heard(&edited, 0, "me", None);
        assert_eq!(view(&mut m).rows.len(), 298);
        for ask in 0..PAGES_LOST {
            assert_eq!(m.wanted(), Some((41, PAGE)));
            m.asking = Some((41, 100));
            assert_eq!(m.foreseen_until(), Some(100));
            // A press far down waits while the page is asked for again, and no longer.
            if ask == 0 {
                assert_eq!(m.placed(10, Op::Jump { index: 200, rev: 3 }), None);
            }
            assert!(m.forget(None, 100), "ask {ask}");
            assert_eq!(m.released().len(), usize::from(ask + 1 == PAGES_LOST), "ask {ask}");
        }
        assert_eq!((view(&mut m).rows.len(), view(&mut m).rev, m.wanted()), (41, 4, None));

        // Another queue started there: nothing of the old one stays.
        let other: Vec<u32> = (1_000..1_400).collect();
        m.heard(&DeviceState { seq: 6, rev: 5, len: 400, index: Some(0), entries: entries(&other, 0..41), ..edited }, 0, "me", None);
        let new = view(&mut m);
        assert_eq!((new.rows.len(), new.rev, new.rows[0].song.id.as_str()), (41, 5, "s1000"));
    }

    /// A device that goes before its queue was read whole leaves the one in the player here, where it is the
    /// same queue: the songs known of it are only those around the one playing.
    #[test]
    fn a_device_gone_before_its_queue_was_read_leaves_the_same_queue_here_whole() {
        let ids = |of: std::ops::Range<u32>| of.map(|n| crate::ItemKey::own(format!("s{n}"))).collect::<Vec<_>>();
        let order: Vec<u32> = (0..300).rev().collect();
        let own = |songs| OwnQueue { songs, order: Some(order.clone()), marks: nori_model::QueueMarks { queued: vec![7], ..Default::default() } };
        for shuffle in [false, true] {
            let entries = (100..151).map(|turn| {
                let index = if shuffle { 299 - turn } else { turn };
                Entry { index, turn, id: format!("s{index}"), title: "Shown".into(), ..Default::default() }
            }).collect::<Vec<_>>();
            let state = DeviceState { instance: Some(7), seq: 1, index: Some(entries[10].index), rev: 3, len: 300, shuffle, position_ms: 9_000, entries: entries.clone(), ..Default::default() };
            let left = |songs| {
                let mut m = Mirrored::new("desk".into(), 0);
                m.heard(&state, 0, "me", None);
                let Some(Op::Replace { songs, index, position_ms, play, order, marks, .. }) = m.left(0, || own(songs)) else { panic!("nothing left") };
                (songs.iter().map(crate::Keyed::key).collect::<Vec<_>>(), index, position_ms, play, order, marks.unwrap_or_default().queued)
            };
            assert_eq!(left(ids(0..300)), (ids(0..300), entries[10].index, 9_000, false, shuffle.then(|| order.clone()), vec![7]));
            // Another queue here: the songs known of the one shown.
            let (songs, _, _, _, _, queued) = left(ids(1..301));
            assert_eq!((songs.len(), queued.len()), (51, 0));
            assert_eq!(left(ids(0..299)).0.len(), 51);
        }
    }

    /// The rows from before a device went show again only once it says they are still its queue's.
    #[test]
    fn a_device_back_with_its_queue_unchanged_is_not_asked_for_it_again() {
        let entry = |turn: u32| Entry { index: turn, turn, id: format!("s{turn}"), ..Default::default() };
        let queue: Vec<Entry> = (0..300).map(entry).collect();
        let digest = |rows: &[Entry]| Some(nori_remote::digest::digest(rows));
        let state = DeviceState { instance: Some(7), seq: 1, index: Some(0), rev: 3, len: 300, entries: queue[..41].to_vec(), ..Default::default() };
        let gone = |read: usize| {
            let mut m = Mirrored::new("desk".into(), 0);
            m.heard(&state, 0, "me", None);
            m.page(3, 41, queue[41..read].to_vec(), None, None, 0);
            m
        };
        let back = |m: Mirrored, state: &DeviceState| {
            let mut m = Mirrored { kept: m.let_go(), ..Mirrored::new("desk".into(), 0) };
            m.heard(state, 0, "me", None);
            m
        };
        let shows = |m: &Mirrored, rows: &[Entry]| m.rows().into_iter().eq(rows);
        let later = DeviceState { seq: 9, position_ms: 7_000, ..state.clone() };

        let mut m = back(gone(300), &later);
        assert_eq!((m.wanted(), m.since), (Some((0, 1)), Some(3)), "one row, and the digest");
        assert!(shows(&m, &queue[..41]), "nothing from before until it says so");
        m.page(3, 0, vec![], None, None, 0);
        assert!(shows(&m, &queue[..41]) && m.since.is_some(), "told to wait: it is asked again");
        m.resting = None;
        m.page(3, 0, queue[..1].to_vec(), digest(&queue), None, 0);
        assert!(m.wanted().is_none() && shows(&m, &queue));
        // Dropped again before it said so: still to be asked.
        assert_eq!(back(back(gone(300), &later), &later).since, Some(3));

        // A load cut short goes on where it was, and is checked at its end.
        let mut m = back(gone(200), &later);
        assert_eq!((m.wanted(), m.since), (Some((200, PAGE)), Some(3)));
        m.page(3, 200, queue[200..250].to_vec(), digest(&queue), None, 0);
        assert!(!m.whole() && m.wanted() == Some((250, PAGE)) && m.since.is_none());
        m.page(3, 250, queue[250..].to_vec(), None, None, 0);
        assert!(m.wanted().is_none() && shows(&m, &queue));

        // The last rows come with the songs around the one playing, not on a page: checked then too.
        for (there, holds) in [(queue.clone(), true), (queue.iter().map(|e| Entry { starred: e.turn == 45, ..e.clone() }).collect(), false)] {
            let mut m = back(gone(50), &later);
            m.page(3, 50, there[50..250].to_vec(), digest(&there), None, 0);
            assert!(!m.whole() && m.wanted() == Some((250, PAGE)));
            m.heard(&DeviceState { seq: 10, index: Some(280), entries: there[250..].to_vec(), ..later.clone() }, 0, "me", None);
            assert_eq!((m.whole(), m.wanted()), (holds, (!holds).then_some((0, PAGE))));
            assert!(shows(&m, if holds { &there } else { &there[250..] }));
        }

        // The same device, revision, length and songs around the one playing, and yet another row far off: a
        // heart, tags, or another device by the same name. Or a device that cannot say. All is read, once.
        let far = |change: fn(&mut Entry)| {
            let mut rows = queue.clone();
            change(&mut rows[250]);
            rows
        };
        for (what, there, says) in [
            ("a heart", far(|e| e.starred = true), true),
            ("tags", far(|e| e.title = "New".into()), true),
            ("another song", far(|e| e.id = "x".into()), true),
            ("an older device", far(|e| e.starred = true), false),
        ] {
            for read in [300, 260, 200] {
                let mut m = back(gone(read), &later);
                let mut asked = 0;
                while let Some((from, count)) = m.wanted() {
                    asked += 1;
                    assert!(asked < 6, "{what}: asked for ever");
                    let told = m.since.filter(|_| says).and_then(|_| digest(&there));
                    let from = from as usize;
                    m.page(3, from as u32, there[from..(from + count as usize).min(300)].to_vec(), told, None, 0);
                    assert!(!m.whole() || shows(&m, &there), "{what}, {read} read before");
                }
                assert!(shows(&m, &there), "{what}, {read} read before");
            }
        }

        // Another queue, or no telling: nothing of it is kept.
        let mut other = later.clone();
        other.entries[5].id = "x".into();
        for (what, state) in [
            ("edited", DeviceState { rev: 4, ..later.clone() }),
            ("started again", DeviceState { instance: Some(8), ..later.clone() }),
            ("no instance", DeviceState { instance: None, ..later.clone() }),
            ("another length", DeviceState { len: 301, ..later.clone() }),
            ("other songs", other),
        ] {
            let m = back(gone(300), &state);
            assert_eq!((m.wanted(), m.since), (Some((41, PAGE)), (what == "edited").then_some(3)), "{what}");
        }
        let mut i = Inner { kept: gone(300).let_go(), ..Default::default() };
        assert!(i.mirror_of("tv".into(), 0).kept.is_none() && i.kept.is_none());
        i.kept = gone(300).let_go();
        assert!(i.mirror_of("desk".into(), 0).kept.is_some());

        // It started again, or was edited, while it was asked.
        let mut m = back(gone(300), &later);
        m.heard(&DeviceState { instance: Some(8), seq: 1, ..state.clone() }, 0, "me", None);
        assert_eq!((m.wanted(), m.since), (Some((41, PAGE)), None));
        let mut m = back(gone(300), &later);
        m.heard(&DeviceState { rev: 4, seq: 10, ..state.clone() }, 0, "me", None);
        assert_eq!((m.wanted(), m.since), (Some((41, PAGE)), None), "not known to be whole");
        m.page(3, 0, queue[..1].to_vec(), digest(&queue), None, 0);
        assert_eq!(m.wanted(), Some((41, PAGE)), "an answer about the queue from before the edit");
    }

    /// A song moved or taken out on another device shows so from the press until that device's queue has it,
    /// with no row back in its old place in between, however its answer and its queue arrive.
    #[test]
    fn an_edit_shows_at_once_and_never_steps_back() {
        let row = |turn: usize, n: u32| Entry { index: turn as u32, turn: turn as u32, sequence: Some(u64::from(n)), id: format!("s{n}"), ..Default::default() };
        let rows = |ids: &[u32]| ids.iter().enumerate().map(|(t, &n)| row(t, n)).collect::<Vec<_>>();
        let done = |id: u64| vec![Obeyed { from: "me".into(), id }];
        let state = |seq: u64, rev: u64, ids: &[u32], obeyed| DeviceState { instance: Some(1), seq, rev, obeyed, index: Some(0), playing: true, len: ids.len() as u32, entries: rows(&ids[..41.min(ids.len())]), ..Default::default() };
        let shown = |m: &mut Mirrored| -> Vec<u32> { m.view("Desk".into(), DeviceKind::Desktop, None).unwrap().1.iter().map(|r| r.song.id[1..].parse().unwrap()).collect() };
        let press = |m: &mut Mirrored, id: u64, op: Op| {
            let sent = m.placed(id, op);
            if let Some(op) = &sent {
                m.foresee(id, op, 0);
            }
            sent
        };
        for len in [8, 300] {
            let one: Vec<u32> = (0..len).collect();
            let heard = |m: &mut Mirrored, seq, rev, ids: &[u32], obeyed| {
                m.heard(&state(seq, rev, ids, obeyed), 0, "me", None);
            };
            let page = |m: &mut Mirrored, rev, ids: &[u32]| if ids.len() > 41 { m.page(rev, 41, rows(ids)[41..].to_vec(), None, None, 0) };
            let whole = || {
                let mut m = Mirrored::new("desk".into(), 0);
                heard(&mut m, 1, 1, &one, vec![]);
                page(&mut m, 1, &one);
                assert_eq!(shown(&mut m), one);
                m
            };
            let mut two = one.clone();
            two.insert(3, 1);
            two.remove(1);
            let mut three = two.clone();
            three.remove(5);
            let first = Op::Move { from: 1, to: 2, rev: 1 };

            let mut m = whole();
            assert_eq!(press(&mut m, 5, first.clone()), Some(first.clone()));
            assert_eq!(shown(&mut m), two, "at once");
            // Its position moves on, and it says it took the command, before its queue has the move.
            heard(&mut m, 2, 1, &one, vec![]);
            assert_eq!(shown(&mut m), two);
            heard(&mut m, 3, 1, &one, done(5));
            assert_eq!(shown(&mut m), two);
            // The next edit waits for the first one's answer, by the rows' numbers then, and shows meanwhile.
            assert_eq!(press(&mut m, 6, Op::Remove { index: 5, rev: 1 }), None);
            assert_eq!(shown(&mut m), three);
            assert!(m.released().is_empty());
            // So does the one after it, which waits for both.
            assert_eq!(press(&mut m, 7, Op::Remove { index: 6, rev: 1 }), None);
            let mut four = three.clone();
            four.remove(5);
            heard(&mut m, 4, 2, &two, done(5));
            if len > 41 {
                assert!(m.released().is_empty());
                assert_eq!(shown(&mut m), four, "while the pages come");
                m.forget(None, FORESEEN_US * 2);
                assert_eq!(shown(&mut m), four, "however long they take");
                page(&mut m, 2, &two);
            }
            let second = Op::Remove { index: 5, rev: 2 };
            assert_eq!(m.released(), [(6, Some(second.clone()))]);
            assert_eq!(shown(&mut m), four);
            m.foresee(6, &second, 0);
            assert!(m.released().is_empty());
            assert_eq!(shown(&mut m), four, "on its way");
            heard(&mut m, 5, 3, &three, done(6));
            page(&mut m, 3, &three);
            let third = Op::Remove { index: 5, rev: 3 };
            assert_eq!(m.released(), [(7, Some(third.clone()))]);
            m.foresee(7, &third, 0);
            assert_eq!(shown(&mut m), four);
            heard(&mut m, 6, 4, &four, done(7));
            page(&mut m, 4, &four);
            assert!(m.released().is_empty());
            assert_eq!(shown(&mut m), four);
            assert!(m.foreseen.is_empty() && m.held.is_empty());

            // Refused, or never answered: the queue is as the device has it.
            let mut m = whole();
            press(&mut m, 7, first.clone());
            assert!(m.forget(Some(7), 0));
            assert_eq!(shown(&mut m), one);
            press(&mut m, 8, first.clone());
            assert!(m.forget(None, FORESEEN_US));
            assert_eq!(shown(&mut m), one);

            // Next plays the row shown next.
            let mut m = whole();
            press(&mut m, 9, first.clone());
            m.foresee(10, &Op::Next, 0);
            assert_eq!(m.shown.as_ref().unwrap().index, Some(2));

            // A removal undone before it was sent leaves its row where it was.
            let mut m = whole();
            press(&mut m, 11, first);
            press(&mut m, 12, Op::Remove { index: 5, rev: 1 });
            assert!(m.keeps(&crate::ItemKey::own("s5")));
            assert_eq!(shown(&mut m), two);
        }
    }

    /// An edit told instead of the pages leaves nothing more to ask; one that does not lead to the queue there
    /// is, or none, has the pages read as ever.
    #[test]
    fn an_edit_told_needs_no_pages() {
        let row = |turn: usize, n: u32| Entry { index: turn as u32, turn: turn as u32, id: format!("s{n}"), ..Default::default() };
        let rows = |ids: &[u32]| ids.iter().enumerate().map(|(t, &n)| row(t, n)).collect::<Vec<_>>();
        let state = |rev: u64, ids: &[u32]| DeviceState { instance: Some(1), seq: rev, rev, index: Some(0), len: ids.len() as u32, entries: rows(&ids[..41]), ..Default::default() };
        let digest = |rows: &[Entry]| Some(nori_remote::digest::digest(rows));
        let view = |m: &mut Mirrored| m.view("Desk".into(), DeviceKind::Desktop, None).map(|(m, rows)| m.with(&rows)).unwrap();
        let shows = |m: &mut Mirrored, ids: &[u32]| view(m).rows.iter().map(|r| r.song.id.clone()).eq(ids.iter().map(|n| format!("s{n}")));
        let one: Vec<u32> = (0..300).collect();
        let mut two: Vec<u32> = one.iter().copied().filter(|&n| n != 200).collect();
        two.insert(150, 900);
        let finish_pages = |m: &mut Mirrored, rev| {
            let entries = rows(&two);
            let mut next = 0;
            while let Some((from, count)) = m.wanted() {
                assert!(from >= next && count > 0 && (from as usize) < entries.len(), "no progress at row {from}, count {count}");
                next = (from + count).min(entries.len() as u32);
                m.page(rev, from, entries[from as usize..next as usize].to_vec(), None, None, 0);
            }
        };
        let edit = Edited { gone: vec![200], came: vec![row(150, 900)] };
        let whole = || {
            let mut m = Mirrored::new("desk".into(), 0);
            m.heard(&state(1, &one), 0, "me", None);
            m.page(1, 41, rows(&one)[41..].to_vec(), None, None, 0);
            m
        };
        let edited = || {
            let mut m = whole();
            m.heard(&state(2, &two), 0, "me", None);
            m
        };

        // A press meanwhile goes with the row's number after the edit.
        let mut m = edited();
        assert_eq!((m.wanted(), m.since), (Some((41, PAGE)), Some(1)));
        assert!(shows(&mut m, &one) && view(&mut m).rev == 1);
        assert_eq!(m.placed(5, Op::Jump { index: 199, rev: 1 }), None);
        m.page(2, 41, vec![row(41, 41)], digest(&rows(&two)), Some(&edit), 0);
        assert!(shows(&mut m, &two) && m.wanted().is_none() && view(&mut m).rev == 2);
        assert_eq!(m.released(), [(5, Some(Op::Jump { index: 200, rev: 2 }))]);
        m.page(2, 41, vec![row(41, 41)], digest(&rows(&two)), Some(&edit), 0);
        assert!(shows(&mut m, &two), "said twice");

        // Told to wait, it asks the same again. Edited again, from the queue it has.
        let mut m = edited();
        m.page(2, 41, vec![], None, None, 0);
        m.resting = None;
        assert_eq!((m.wanted(), m.since), (Some((41, PAGE)), Some(1)));
        let three: Vec<u32> = two[..298].to_vec();
        m.heard(&state(3, &three), 0, "me", None);
        assert_eq!(m.since, Some(1));
        m.page(2, 41, vec![row(41, 41)], digest(&rows(&two)), Some(&edit), 0);
        assert!(shows(&mut m, &one) && m.since == Some(1), "an answer about the queue before");
        m.page(3, 41, vec![row(41, 41)], digest(&rows(&three)), Some(&Edited { gone: vec![200, 298, 299], ..edit.clone() }), 0);
        assert!(shows(&mut m, &three));

        // This device took a song out, still on its way there: the row stays away, and comes back if it stays there.
        let mut m = edited();
        assert_eq!(m.placed(6, Op::Remove { index: 250, rev: 1 }), None);
        m.page(2, 41, vec![row(41, 41)], digest(&rows(&two)), Some(&edit), 0);
        finish_pages(&mut m, 2);
        assert!(shows(&mut m, &two));
        assert_eq!(m.released(), [(6, Some(Op::Remove { index: 250, rev: 2 }))]);

        // Any doubt: the pages, once, the queue from before shown meanwhile.
        let mut loved = whole();
        loved.pages[250].as_mut().unwrap().starred = true;
        loved.heard(&state(2, &two), 0, "me", None);
        for (what, mut m, told, edit) in [
            ("a heart it did not know of", loved, digest(&rows(&two)), Some(edit.clone())),
            ("another edit", edited(), digest(&rows(&two)), Some(Edited { gone: vec![7], ..edit.clone() })),
            ("no digest", edited(), None, Some(edit.clone())),
            ("no edit", edited(), digest(&rows(&two)), None),
            ("an older device", edited(), None, None),
        ] {
            m.page(2, 41, vec![row(41, two[41])], told, edit.as_ref(), 0);
            assert!(shows(&mut m, &one) && m.since.is_none() && m.wanted() == Some((42, PAGE)), "{what}");
            finish_pages(&mut m, 2);
            assert!(shows(&mut m, &two), "{what}");
        }

        // Gone while it was edited, or while the edit was read: what it had is brought up to date, and does not
        // show before that. A device started again is another queue.
        for m in [whole(), edited()] {
            let kept = m.let_go();
            let mut m = Mirrored { kept, ..Mirrored::new("desk".into(), 0) };
            m.heard(&state(2, &two), 0, "me", None);
            assert!(shows(&mut m, &two[..41]) && m.since == Some(1));
            m.page(2, 41, vec![row(41, 41)], digest(&rows(&two)), Some(&edit), 0);
            assert!(shows(&mut m, &two) && m.wanted().is_none());
        }
        let mut m = Mirrored { kept: whole().let_go(), ..Mirrored::new("desk".into(), 0) };
        m.heard(&DeviceState { instance: Some(2), ..state(2, &two) }, 0, "me", None);
        assert!(m.since.is_none() && m.kept.is_none());
        // So many come beside the song playing that it looks like another queue: the old one shows no more, and
        // is followed all the same.
        let many: Vec<u32> = one[..1].iter().copied().chain(1_000..1_060).chain(one[1..].iter().copied()).collect();
        let mut m = whole();
        m.heard(&state(2, &many), 0, "me", None);
        assert!(shows(&mut m, &many[..41]) && m.since == Some(1));
        m.page(2, 41, vec![row(41, many[41])], digest(&rows(&many)), Some(&Edited { gone: vec![], came: rows(&many)[1..61].to_vec() }), 0);
        assert!(shows(&mut m, &many) && m.wanted().is_none());
        // One no longer than what the state shows has nothing to ask.
        let mut m = Mirrored::new("desk".into(), 0);
        m.heard(&state(1, &one[..41]), 0, "me", None);
        m.heard(&state(2, &two[..41]), 0, "me", None);
        assert!(m.whole() && m.wanted().is_none());
        // Nor has one emptied there: asked for a row, it would only be told to wait, again and again.
        let mut m = whole();
        m.heard(&DeviceState { index: None, len: 0, entries: vec![], ..state(2, &one) }, 0, "me", None);
        assert_eq!(m.wanted(), None);
        assert!(shows(&mut m, &[]), "the owner cleared the queue");
        m.heard(&state(3, &two), 0, "me", None);
        finish_pages(&mut m, 3);
        assert!(shows(&mut m, &two));

        // An older player sends no sequences. The owner removed one copy while the controller still showed both.
        let mut twice = one.clone();
        twice.insert(60, 120);
        let mut m = Mirrored::new("desk".into(), 0);
        m.heard(&state(1, &twice), 0, "me", None);
        m.page(1, 41, rows(&twice)[41..].to_vec(), None, None, 0);
        m.heard(&state(2, &one), 0, "me", None);
        assert_eq!(m.placed(7, Op::Remove { index: 60, rev: 1 }), None);
        assert_eq!(m.placed(8, Op::Remove { index: 121, rev: 1 }), None);
        m.page(2, 41, rows(&one)[41..].to_vec(), None, None, 0);
        assert_eq!(m.released(), [(7, None), (8, None)], "neither press identifies the remaining copy");

        // A second copy can also arrive on a later page, after the first was already visible.
        let mut m = whole();
        twice[60] = 20;
        m.heard(&state(2, &twice), 0, "me", None);
        assert_eq!(m.placed(8, Op::Move { from: 20, to: 10, rev: 1 }), None);
        m.page(2, 41, rows(&twice)[41..].to_vec(), None, None, 0);
        assert_eq!(m.released(), [(8, None)], "do not guess which copy to move");
    }

    #[test]
    fn two_played_songs_moved_back_keep_the_playing_copy_marked() {
        for shuffle in [false, true] {
            let mut rows: Vec<_> = (0..300).map(|turn| Entry {
                index: if shuffle { 299 - turn } else { turn }, turn, sequence: Some(u64::from(turn) + 1),
                id: format!("s{turn}"), ..Default::default()
            }).collect();
            rows[1].id = "s2".into();
            let state = |rows: &[Entry], rev, at: usize| DeviceState {
                instance: Some(1), seq: rev, rev, shuffle, index: Some(rows[at].index), playing: true,
                len: 300, entries: rows[..41].to_vec(), ..Default::default()
            };
            let mut m = Mirrored::new("desk".into(), 0);
            m.heard(&state(&rows, 1, 2), 0, "me", None);
            m.page(1, 41, rows[41..].to_vec(), None, None, 0);

            // Drop both played rows just after the second copy of s2, before the first answer.
            let drag = |from: usize| Op::Move { from: rows[from].index, to: rows[2].index, rev: 1 };
            let first = m.placed(1, drag(0)).unwrap();
            m.foresee(1, &first, 0);
            assert_eq!(m.placed(2, drag(1)), None);

            // The player has applied only the first move. Its current turn is now 1, where
            // the controller already shows the other copy while it waits for the pages.
            rows[..3].rotate_left(1);
            for (turn, row) in rows[..3].iter_mut().enumerate() {
                row.turn = turn as u32;
                if !shuffle {
                    row.index = row.turn;
                }
            }
            m.heard(&state(&rows, 2, 1), 0, "me", None);
            assert!(m.released().is_empty());
            let (view, shown) = m.view("Desk".into(), DeviceKind::Desktop, None).unwrap();
            assert_eq!((shown[0].sequence, shown[1].sequence), (Some(3), Some(2)));
            assert_eq!((view.at, view.next), (Some(0), Some(1)));
        }
    }

    #[test]
    fn presses_on_an_old_queue_follow_the_same_entries() {
        let mut rows: Vec<_> = (0..300).map(|index| Entry {
            index, turn: index, sequence: Some(u64::from(index) + 1), id: format!("s{index}"), ..Default::default()
        }).collect();
        rows[120].id = "s60".into();
        let state = |instance, rev| DeviceState {
            instance: Some(instance), seq: rev, rev, index: Some(0), len: 300, entries: rows[..41].to_vec(), ..Default::default()
        };
        let refreshing = || {
            let mut m = Mirrored::new("desk".into(), 0);
            m.heard(&state(1, 1), 0, "me", None);
            m.page(1, 41, rows[41..].to_vec(), None, None, 0);
            m.heard(&state(1, 3), 0, "me", None);
            m
        };

        // The owner removed the last song and added it again in the very same place.
        let mut m = refreshing();
        assert_eq!(m.placed(1, Op::Jump { index: 299, rev: 1 }), None);
        assert_eq!(m.placed(2, Op::Move { from: 90, to: 299, rev: 1 }), None);
        assert_eq!(m.placed(3, Op::Remove { index: 299, rev: 1 }), None);
        let mut now = rows.clone();
        now[299].sequence = Some(301);
        m.page(3, 41, now[41..].to_vec(), None, None, 0);
        assert_eq!(m.released(), [(1, None), (2, None), (3, None)]);

        // Both copies survived, but traded places. Follow each end of the move.
        let mut m = refreshing();
        assert_eq!(m.placed(4, Op::Move { from: 60, to: 120, rev: 1 }), None);
        assert_eq!(m.placed(5, Op::Remove { index: 120, rev: 1 }), None);
        let mut now = rows.clone();
        (now[60].sequence, now[120].sequence) = (rows[120].sequence, rows[60].sequence);
        let edit = Edited { gone: vec![60, 120], came: vec![now[60].clone(), now[120].clone()] };
        m.page(3, 41, vec![now[41].clone()], Some(nori_remote::digest::digest(&now)), Some(&edit), 0);
        // One at a time: the removal goes by the rows' numbers after the move.
        let first = Op::Move { from: 120, to: 60, rev: 3 };
        assert_eq!(m.released(), [(4, Some(first.clone()))]);
        m.foresee(4, &first, 0);
        assert!(m.released().is_empty());
        now[60..=120].rotate_right(1);
        now.iter_mut().zip(0..).for_each(|(e, n)| (e.index, e.turn) = (n, n));
        m.heard(&DeviceState { entries: now[..41].to_vec(), obeyed: vec![Obeyed { from: "me".into(), id: 4 }], ..state(1, 4) }, 0, "me", None);
        m.page(4, 41, now[41..].to_vec(), None, None, 0);
        assert_eq!(m.released(), [(5, Some(Op::Remove { index: 61, rev: 4 }))]);

        // A restarted player can issue the same sequence again.
        let mut m = refreshing();
        assert_eq!(m.placed(6, Op::Remove { index: 90, rev: 1 }), None);
        m.heard(&state(2, 1), 0, "me", None);
        m.page(1, 41, rows[41..].to_vec(), None, None, 0);
        assert_eq!(m.released(), [(6, None)]);
    }

    /// Each device names the sources of a profile of several its own way: a queue with one id from two of them,
    /// and songs in it twice, is followed all the same. Where the names fall together, it is read as ever.
    #[test]
    fn an_edit_is_followed_whatever_the_sources_are_called_there() {
        let named = |member: &str, sources: &[(&str, &str)]| Naming { member: member.into(), sources: sources.iter().map(|&(a, b)| (a.into(), b.into())).collect() };
        let there = named("home", &[("home", "S1"), ("work", "S2")]);
        let row = |turn: u32, n: u32| {
            let source = Some(["home", "work", "alone"][n as usize % 3].to_string());
            let id = format!("s{}", n / 3 % 40);
            Entry { index: turn, turn, cover_art: Some(crate::ItemKey { id: id.clone(), source: source.clone() }.text().into_owned()), id, source, ..Default::default() }
        };
        let queue = |ns: &[u32]| ns.iter().enumerate().map(|(t, &n)| row(t as u32, n)).collect::<Vec<_>>();
        let one: Vec<u32> = (0..300).collect();
        // s16 of one source goes, and s16 of another comes elsewhere.
        let mut two: Vec<u32> = one.iter().copied().filter(|&n| n != 168).collect();
        two.insert(100, 169);
        let edit = Edited { gone: vec![168], came: vec![row(100, 169)] };
        for (what, here, follows) in [
            ("the same names", named("home", &[("home", "S1"), ("work", "S2")]), true),
            ("other names", named("a", &[("a", "S2"), ("b", "S1")]), true),
            ("one shared", named("a", &[("a", "S1")]), true),
            ("a name for two", named("a", &[("a", "S1"), ("alone", "S2")]), false),
        ] {
            let state = |rev: u64, ns: &[u32]| {
                let st = DeviceState { instance: Some(1), seq: rev, rev, index: Some(0), len: ns.len() as u32, entries: queue(&ns[..41]), ..Default::default() };
                let mut st = there.out_state(st);
                here.in_state(&mut st);
                st
            };
            let page = |m: &mut Mirrored, rev: u64, entries: Vec<Entry>, told: Option<(u64, Edited)>| {
                let (digest, edit) = told.unzip();
                let mut page = there.out_body(Body::Page { id: 1, rev, from: 41, entries, digest, edit, waits: true });
                here.in_page(&mut page);
                let Body::Page { entries, edit, .. } = page else { unreachable!() };
                m.page(rev, 41, entries, digest, edit.as_ref(), 0);
            };
            let read = |rev: u64, ns: &[u32]| {
                let mut m = Mirrored::new("desk".into(), 0);
                m.heard(&state(rev, ns), 0, "me", None);
                page(&mut m, rev, queue(ns)[41..].to_vec(), None);
                assert!(m.whole());
                m
            };
            let mut m = read(1, &one);
            m.heard(&state(2, &two), 0, "me", None);
            page(&mut m, 2, queue(&two)[41..42].to_vec(), Some((nori_remote::digest::digest(&queue(&two)), edit.clone())));
            assert_eq!(m.whole(), follows, "{what}");
            if follows {
                assert_eq!(m.pages, read(2, &two).pages, "{what}: as if read anew");
            }
        }
    }

    #[test]
    fn acknowledged_seeks_wait_for_the_latest_position() {
        let old = DeviceState { seq: 1, index: Some(0), position_ms: 10_000, playing: true, ..Default::default() };
        let mut m = Mirrored::new("phone".into(), 0);
        m.heard(&old, 0, "me", None);
        m.foresee(1, &Op::Seek { ms: 15_000 }, 0);
        m.foresee(2, &Op::Seek { ms: 20_000 }, 10_000);
        // The phone queues both commands on its main thread before the player reports either.
        let accepted = DeviceState { seq: 2, obeyed: vec![Obeyed { from: "me".into(), id: 2 }], ..old };
        m.heard(&accepted, 20_000, "me", None);
        assert_eq!(m.shown.as_ref().unwrap().position_ms, 20_000);
        m.heard(&DeviceState { seq: 3, position_ms: 15_030, ..accepted.clone() }, 30_000, "me", None);
        assert_eq!(m.shown.as_ref().unwrap().position_ms, 20_000);
        m.heard(&DeviceState { seq: 4, position_ms: 20_020, ..accepted.clone() }, 40_000, "me", None);
        assert!(m.foreseen.is_empty());
        assert_eq!(m.shown.as_ref().unwrap().position_ms, 20_020);

        m.foresee(3, &Op::Seek { ms: 5_000 }, 50_000);
        m.heard(&DeviceState { seq: 5, obeyed: vec![Obeyed { from: "me".into(), id: 3 }], ..accepted }, 60_000, "me", None);
        assert!(m.forget(None, FORESEEN_US + 50_000), "an unfulfilled seek expires");
    }

    #[test]
    fn mirrored_skips_wrap_only_across_the_whole_play_order() {
        // The shuffled queue starts at list index 1 and ends at index 0.
        let entries = |turns: Range<u32>| turns.map(|turn| Entry { turn, index: (turn + 1) % 100, ..Default::default() }).collect();
        for (op, from, to, window, after) in [(Op::Next, 0, 1, 89..100, 0..41), (Op::Previous, 1, 0, 0..41, 89..100)] {
            let old = DeviceState { seq: 1, playing: true, shuffle: true, repeat: nori_player::playlist::REPEAT_ALL, index: Some(from), len: 100, entries: entries(window), ..Default::default() };
            let wrapped = DeviceState { seq: 2, index: Some(to), entries: entries(after), obeyed: vec![Obeyed { from: "me".into(), id: 1 }], ..old.clone() };
            for whole in [false, true] {
                let mut m = Mirrored::new("desk".into(), 0);
                m.heard(&old, 0, "me", None);
                if whole {
                    m.page(old.rev, 0, entries(0..100), None, None, 0);
                }
                m.foresee(1, &op, 0);
                assert_eq!(m.shown.as_ref().unwrap().index, Some(if whole { to } else { from }));
                m.heard(&wrapped, 1, "me", None);
                assert_eq!(m.shown.as_ref().unwrap().index, Some(to), "a prediction cannot hide the song the player reached");
            }
        }
    }

    #[test]
    fn a_deferred_skip_supersedes_an_unheard_skip() {
        let entries = |turns: Range<u32>| turns.map(|index| Entry { index, turn: index, ..Default::default() }).collect();
        let old = DeviceState { seq: 1, index: Some(98), len: 100, entries: entries(88..100), playing: true, repeat: nori_player::playlist::REPEAT_ALL, ..Default::default() };
        let mut m = Mirrored::new("desk".into(), 0);
        m.heard(&old, 0, "me", None);
        m.foresee(1, &Op::Next, 0);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(99));
        m.foresee(2, &Op::Next, 10_000);
        // Both presses landed in one fade. The player never reported index 99.
        let wrapped = DeviceState { seq: 2, index: Some(0), entries: entries(0..41), obeyed: vec![Obeyed { from: "me".into(), id: 2 }], ..old };
        m.heard(&wrapped, 100_000, "me", None);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(0));
        assert!(m.foreseen.is_empty());
    }

    #[test]
    fn reversing_a_deferred_skip_uses_the_players_position() {
        let entries = (89..100).map(|index| Entry { index, turn: index, ..Default::default() }).collect();
        let old = DeviceState { seq: 1, index: Some(99), len: 100, entries, playing: true, repeat: nori_player::playlist::REPEAT_ALL, ..Default::default() };
        let mut m = Mirrored::new("desk".into(), 0);
        m.heard(&old, 0, "me", None);
        m.foresee(1, &Op::Next, 0);
        m.foresee(2, &Op::Previous, 10_000);
        // The player wrapped to zero and back in one fade, without ever reporting zero.
        let back = DeviceState { seq: 2, obeyed: vec![Obeyed { from: "me".into(), id: 2 }], ..old };
        m.heard(&back, 100_000, "me", None);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(99));
        assert!(m.foreseen.is_empty());
    }

    #[test]
    fn previous_can_leave_a_partial_window_without_repeat() {
        let entries = (50..100).map(|index| Entry { index, turn: index, ..Default::default() }).collect();
        let old = DeviceState { seq: 1, index: Some(60), len: 100, entries, playing: true, ..Default::default() };
        let mut m = Mirrored::new("desk".into(), 0);
        m.heard(&old, 0, "me", None);
        m.foresee(1, &Op::Jump { index: 50, rev: old.rev }, 0);
        m.foresee(2, &Op::Previous, 10_000);
        let entries = (39..90).map(|index| Entry { index, turn: index, ..Default::default() }).collect();
        let before = DeviceState { seq: 2, index: Some(49), entries, obeyed: vec![Obeyed { from: "me".into(), id: 2 }], ..old };
        m.heard(&before, 100_000, "me", None);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(49));
        assert!(m.foreseen.is_empty());
    }

    #[test]
    fn previous_can_skip_instead_of_restarting() {
        let entries = (0..2).map(|index| Entry { index, turn: index, ..Default::default() }).collect();
        let old = DeviceState { seq: 1, index: Some(1), position_ms: 10_000, len: 2, entries, playing: true, ..Default::default() };
        let mut m = Mirrored::new("desk".into(), 0);
        m.heard(&old, 0, "me", None);
        m.foresee(1, &Op::Previous, 0);
        // A plugin on the player can set queue.previousAlwaysSkips.
        let before = DeviceState { seq: 2, index: Some(0), position_ms: 0, obeyed: vec![Obeyed { from: "me".into(), id: 1 }], ..old };
        m.heard(&before, 100_000, "me", None);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(0));
        assert!(m.foreseen.is_empty());
    }

    #[test]
    fn a_skip_past_the_end_does_not_cancel_a_move_still_in_flight() {
        for (first, beyond, back, end) in [(Op::Next, Op::Next, Op::Previous, 2), (Op::Jump { index: 0, rev: 0 }, Op::Previous, Op::Next, 0)] {
            let entries = (0..3).map(|index| Entry { index, turn: index, ..Default::default() }).collect();
            let old = DeviceState { seq: 1, index: Some(1), len: 3, entries, playing: true, ..Default::default() };
            let mut m = Mirrored::new("desk".into(), 0);
            m.heard(&old, 0, "me", None);
            m.foresee(1, &first, 0);
            m.foresee(2, &beyond, 10_000);
            let early = DeviceState { seq: 2, obeyed: vec![Obeyed { from: "me".into(), id: 2 }], ..old };
            m.heard(&early, 20_000, "me", None);
            assert_eq!(m.shown.as_ref().unwrap().index, Some(end));
            m.foresee(3, &back, 30_000);
            let returned = DeviceState { seq: 3, obeyed: vec![Obeyed { from: "me".into(), id: 3 }], ..early.clone() };
            m.heard(&returned, 100_000, "me", None);
            assert!(!m.heard(&early, 110_000, "me", None));
            m.forget(None, FORESEEN_US * 2);
            assert_eq!(m.shown.as_ref().unwrap().index, Some(1));
            assert!(m.foreseen.is_empty());
        }
    }

    #[test]
    fn a_second_previous_can_follow_a_restart_in_transit() {
        let entries = (0..3).map(|index| Entry { index, turn: index, ..Default::default() }).collect();
        let old = DeviceState { seq: 1, index: Some(0), len: 3, entries, playing: true, repeat: nori_player::playlist::REPEAT_ALL, ..Default::default() };
        let mut m = Mirrored::new("desk".into(), 0);
        m.heard(&old, 0, "me", None);
        m.foresee(1, &Op::Previous, 2_950_000);
        m.foresee(2, &Op::Previous, 2_980_000);
        let restarted = DeviceState { seq: 2, position_ms: 20, obeyed: vec![Obeyed { from: "me".into(), id: 1 }], ..old };
        m.heard(&restarted, 3_050_000, "me", None);
        let before = DeviceState { seq: 3, index: Some(2), obeyed: vec![Obeyed { from: "me".into(), id: 2 }], ..restarted.clone() };
        m.heard(&before, 3_100_000, "me", None);
        assert!(!m.heard(&restarted, 3_110_000, "me", None));
        m.forget(None, FORESEEN_US * 3);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(2));
        assert!(m.foreseen.is_empty());
    }

    #[test]
    fn previous_can_cross_the_restart_threshold_in_transit() {
        let entries = (0..2).map(|index| Entry { index, turn: index, ..Default::default() }).collect();
        let old = DeviceState { seq: 1, index: Some(0), len: 2, entries, playing: true, repeat: nori_player::playlist::REPEAT_ALL, ..Default::default() };
        let mut m = Mirrored::new("desk".into(), 0);
        m.heard(&old, 0, "me", None);
        m.foresee(1, &Op::Previous, 2_950_000);
        let accepted = DeviceState { seq: 2, position_ms: 3_050, obeyed: vec![Obeyed { from: "me".into(), id: 1 }], ..old };
        m.heard(&accepted, 3_050_000, "me", None);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(1), "the player has yet to act");
        m.heard(&DeviceState { seq: 3, position_ms: 25, ..accepted }, 3_100_000, "me", None);
        let shown = m.shown.as_ref().unwrap();
        assert_eq!((shown.index, shown.position_ms), (Some(0), 25));
        assert!(m.foreseen.is_empty());
    }

    #[test]
    fn a_paused_mirror_waits_for_the_player_to_skip_on_repeat_one() {
        let entries = (0..2).map(|index| Entry { index, turn: index, ..Default::default() }).collect();
        let paused = DeviceState { seq: 1, index: Some(0), len: 2, entries, repeat: nori_player::playlist::REPEAT_ONE, ..Default::default() };
        let resumed = DeviceState { seq: 2, playing: true, obeyed: vec![Obeyed { from: "me".into(), id: 1 }], ..paused.clone() };
        for op in [Op::Next, Op::Previous] {
            let mut m = Mirrored::new("desk".into(), 0);
            m.heard(&paused, 0, "me", None);
            m.foresee(1, &op, 0);
            m.heard(&resumed, 1, "me", None);
            assert_eq!(m.shown.as_ref().unwrap().index, Some(0), "the player resumed the repeated song");
        }
    }

    #[test]
    fn previous_after_a_delayed_removal_wraps_in_the_edited_queue() {
        let mut rows: Vec<_> = (0..100).map(|index| Entry {
            index, turn: index, sequence: Some(u64::from(index) + 1), id: format!("s{index}"), ..Default::default()
        }).collect();
        rows[80].id = "s60".into();
        let old = DeviceState {
            instance: Some(1), seq: 1, rev: 1, index: Some(0), playing: true, repeat: nori_player::playlist::REPEAT_ALL,
            len: 100, entries: rows[..41].to_vec(), ..Default::default()
        };
        let mut m = Mirrored::new("desk".into(), 0);
        m.heard(&old, 0, "me", None);
        m.page(1, 41, rows[41..].to_vec(), None, None, 0);
        let refreshed = DeviceState { seq: 2, rev: 2, ..old };
        m.heard(&refreshed, 1, "me", None);
        assert_eq!(m.placed(1, Op::Remove { index: 60, rev: 1 }), None);
        m.page(2, 41, rows[41..].to_vec(), None, None, 2);
        assert_eq!(m.released(), [(1, Some(Op::Remove { index: 60, rev: 2 }))]);
        m.removed = Some((1, 2, 60));

        // Previous reaches the player after the removal, before the mirror sees the new queue.
        m.foresee(2, &Op::Previous, 3);
        let early = DeviceState {
            seq: 3, rev: 3, len: 99, obeyed: vec![Obeyed { from: "me".into(), id: 2 }], ..refreshed
        };
        m.heard(&early, 4, "me", None);
        let last = Entry { index: 98, turn: 98, ..rows[99].clone() };
        let wrapped = DeviceState { seq: 4, index: Some(98), entries: vec![last], ..early };
        m.heard(&wrapped, 5, "me", None);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(98));
        assert!(m.foreseen.is_empty());
    }

    #[test]
    fn a_skip_in_flight_cannot_predict_the_next_one_after_a_reorder() {
        let rows = |order: [u32; 3]| order.into_iter().enumerate().map(|(turn, index)| Entry {
            index, turn: turn as u32, id: format!("s{index}"), ..Default::default()
        }).collect();
        let old = DeviceState { seq: 1, rev: 1, playing: true, index: Some(0), len: 3, entries: rows([0, 1, 2]), ..Default::default() };
        let mut m = Mirrored::new("desk".into(), 0);
        m.heard(&old, 0, "me", None);
        m.foresee(1, &Op::Next, 1);
        let shuffled = DeviceState { seq: 2, rev: 2, shuffle: true, entries: rows([0, 2, 1]), ..old };
        m.heard(&shuffled, 2, "me", None);
        m.foresee(2, &Op::Next, 3);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(0), "wait for the player while the first skip is uncertain");
        let heard = DeviceState { seq: 3, index: Some(1), obeyed: vec![Obeyed { from: "me".into(), id: 2 }], ..shuffled };
        m.heard(&heard, 4, "me", None);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(1));
        assert!(m.foreseen.is_empty());

        m.foresee(3, &Op::Seek { ms: 20_000 }, 5);
        let replaced = DeviceState { seq: 4, rev: 3, entries: vec![Entry { index: 1, id: "new".into(), ..Default::default() }], ..heard };
        m.heard(&replaced, 6, "me", None);
        assert_eq!(m.shown.as_ref().unwrap().position_ms, 0, "a seek cannot follow the old index into another song");
    }

    #[test]
    fn an_edit_can_acknowledge_a_skip_before_the_player_moves() {
        // A report may acknowledge two skips while the player has only reached the first.
        // Removing the first song changes the playing entry's index, but not its sequence.
        for (remove_first, before, after, separate) in [
            (false, 1, 0, false), (true, 1, 0, false), (false, 2, 0, false), (true, 2, 0, false),
            (false, 1, 1, false), (true, 1, 1, false), (false, 2, 0, true), (true, 2, 0, true),
        ] {
            let entries = (0..6).map(|index| Entry {
                index, turn: index, sequence: remove_first.then_some(u64::from(index) + 1), id: format!("s{index}"), ..Default::default()
            }).collect();
            let mut st = DeviceState { seq: 1, rev: 1, index: Some(1), len: 6, entries, playing: true, ..Default::default() };
            let mut m = Mirrored::new("desk".into(), 0);
            m.heard(&st, 0, "me", None);
            for id in 1..=before {
                m.foresee(id, &Op::Next, 1);
            }
            let start = u32::from(!remove_first);
            st.entries.remove(if remove_first { 0 } else { 5 });
            for (i, e) in st.entries.iter_mut().enumerate() {
                e.turn = i as u32;
                e.index = i as u32;
            }
            st.len = 5;
            st.index = Some(start);
            st.rev += 1;
            st.seq += 1;
            if after > 0 {
                m.heard(&st, 2, "me", None);
                m.foresee(before + 1, &Op::Next, 3);
                st.seq += 1;
            }
            let presses = before + after;
            st.obeyed.push(Obeyed { from: "me".into(), id: presses });
            if separate {
                m.heard(&st, 3, "me", None);
                st.seq += 1;
            }
            st.index = Some(start + presses as u32 - 1);
            m.heard(&st, 4, "me", None);
            m.foresee(presses + 1, &Op::Next, 5);
            // The remaining skips land together, without a report of the intermediate song.
            st.seq += 1;
            st.index = Some(start + presses as u32 + 1);
            st.obeyed[0].id += 1;
            m.heard(&st, 6, "me", None);
            assert_eq!(m.shown.as_ref().unwrap().index, st.index);
            assert!(m.foreseen.is_empty());
        }
    }

    #[test]
    fn two_skips_can_wrap_to_the_same_entry_across_an_edit() {
        let entries = (0..3).map(|index| Entry { index, turn: index, ..Default::default() }).collect();
        let mut st = DeviceState { seq: 1, rev: 1, index: Some(0), len: 3, entries, playing: true, repeat: nori_player::playlist::REPEAT_ALL, ..Default::default() };
        let mut m = Mirrored::new("desk".into(), 0);
        m.heard(&st, 0, "me", None);
        m.foresee(1, &Op::Next, 1);
        st.entries.pop();
        st.len = 2;
        st.rev += 1;
        st.seq += 1;
        st.obeyed.push(Obeyed { from: "me".into(), id: 1 });
        m.heard(&st, 2, "me", None);
        m.foresee(2, &Op::Next, FORESEEN_US + 3);
        st.seq += 1;
        st.obeyed[0].id = 2;
        m.heard(&st, FORESEEN_US + 4, "me", None);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(0));
        assert!(m.foreseen.is_empty());

        st.seq += 1;
        st.index = Some(1);
        m.heard(&st, FORESEEN_US + 500_000, "me", None);
        m.foresee(3, &Op::Next, 2 * FORESEEN_US + 500_001);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(0), "predict again after a quiet window and a fresh report");
    }

    #[test]
    fn a_retried_skip_is_still_pending_after_an_edit() {
        let entries = (0..4).map(|index| Entry { index, turn: index, ..Default::default() }).collect();
        let mut st = DeviceState { seq: 1, rev: 1, index: Some(0), len: 4, entries, playing: true, ..Default::default() };
        let mut i = Inner { active: Active::There(Mirrored::new("desk".into(), 0)), ..Default::default() };
        let m = i.active.mirror_mut().unwrap();
        m.heard(&st, 0, "me", None);
        m.foresee(1, &Op::Next, 1);
        assert!(i.keep_unanswered("desk", 1, Some(&Link::Group("player".into())), &Op::Next, None, 1));
        st.entries.pop();
        st.rev += 1;
        st.seq += 1;
        st.len -= 1;
        i.active.mirror_mut().unwrap().heard(&st, 2, "me", None);
        i.set_away(["desk".into()], 3);

        let back = FORESEEN_US + 1_000_000;
        assert_eq!(i.again("desk", back).len(), 1);
        let m = i.active.mirror_mut().unwrap();
        st.seq += 1;
        m.heard(&st, back, "me", None);
        m.foresee(2, &Op::Next, back + 1);
        st.seq += 1;
        st.index = Some(2);
        st.obeyed.push(Obeyed { from: "me".into(), id: 2 });
        m.heard(&st, back + 2, "me", None);
        assert_eq!(m.shown.as_ref().unwrap().index, Some(2));
        assert!(m.foreseen.is_empty());
    }

    #[test]
    fn acknowledged_skip_waits_for_the_heard_song() {
        let entries = (0..3).map(|index| Entry { index, turn: index, duration: 300, ..Default::default() }).collect();
        let old = DeviceState { seq: 1, index: Some(0), len: 3, entries, mix_out: Some(wire::MixRange { start_ms: 290_000, length_ms: 10_000 }), ..Default::default() };
        for refused in [false, true] {
            let mut m = Mirrored::new("desk".into(), clock::now_us());
            m.heard(&old, 0, "me", None);
            m.foresee(1, &Op::Next, clock::now_us());
            assert_eq!(m.shown.as_ref().unwrap().index, Some(1));
            let accepted = DeviceState { seq: 2, obeyed: vec![Obeyed { from: "me".into(), id: 1 }], ..old.clone() };
            m.heard(&accepted, 1, "me", None);
            assert_eq!(m.shown.as_ref().unwrap().index, Some(1), "accepting the command keeps the next song");
            assert_eq!(m.shown.as_ref().unwrap().mix_out, None, "it does not inherit the previous ending");
            assert!(!m.forget(None, clock::now_us() + FORESEEN_US * 2), "an accepted skip waits for the player");
            assert_eq!(m.shown.as_ref().unwrap().index, Some(1));
            if refused {
                assert!(m.forget(Some(1), clock::now_us()));
            } else {
                m.heard(&DeviceState { seq: 3, index: Some(1), ..accepted }, 2, "me", None);
            }
            assert!(m.foreseen.is_empty(), "the heard song or a refusal settles the skip");
            assert_eq!(m.shown.as_ref().unwrap().index, Some(if refused { 0 } else { 1 }));
        }
        let mut unanswered = Mirrored::new("legacy".into(), clock::now_us());
        unanswered.heard(&old, 0, "me", None);
        unanswered.foresee(1, &Op::Next, clock::now_us());
        assert!(unanswered.forget(None, clock::now_us() + FORESEEN_US * 2));
        assert_eq!(unanswered.shown.as_ref().unwrap().index, Some(0), "an unanswered skip expires");
    }

    #[test]
    fn older_remote_state_cannot_undo_a_confirmed_command() {
        let old = DeviceState { seq: 2, playing: true, index: Some(0), len: 1, entries: vec![Entry { duration: 300, ..Default::default() }], ..Default::default() };
        let mut m = Mirrored::new("desk".into(), clock::now_us());
        m.heard(&old, 0, "me", None);
        m.foresee(1, &Op::Pause, clock::now_us());
        let paused = DeviceState { seq: 3, playing: false, obeyed: vec![Obeyed { from: "me".into(), id: 1 }], ..old.clone() };
        m.heard(&paused, 1, "me", None);
        assert!(m.foreseen.is_empty());
        assert!(!m.heard(&old, 2, "me", None), "a delayed relay answer cannot replace the newer direct answer");
        assert!(!m.shown.as_ref().unwrap().playing);
    }

    #[test]
    fn the_last_confirmed_command_replaces_earlier_ones() {
        for (ops, expected) in [
            ([Op::Next, Op::Next], [(1, true), (2, true)]),
            ([Op::Pause, Op::Play], [(0, false), (0, true)]),
        ] {
            let entries = (0..3).map(|index| Entry { index, turn: index, duration: 300, ..Default::default() }).collect();
            let old = DeviceState { seq: 1, index: Some(0), len: 3, entries, playing: true, ..Default::default() };
            let mut m = Mirrored::new("desk".into(), 0);
            m.heard(&old, 0, "me", None);
            for (k, op) in ops.iter().enumerate() {
                m.foresee(k as u64 + 1, op, k as i64 + 1);
                let shown = m.shown.as_ref().unwrap();
                assert_eq!((shown.index, shown.playing), (Some(expected[k].0), expected[k].1), "{op:?}");
            }
            let (index, playing) = expected[1];
            let confirmed = DeviceState { seq: 2, index: Some(index), playing, obeyed: vec![Obeyed { from: "me".into(), id: 2 }], ..old };
            m.heard(&confirmed, 3, "me", None);
            assert!(m.foreseen.is_empty());
            let shown = m.shown.as_ref().unwrap();
            assert_eq!((shown.index, shown.playing), (Some(index), playing));
        }
    }

    #[test]
    fn a_handed_device_shows_what_it_was_handed_until_it_says_more() {
        let entry = |index: u32| Entry { index, turn: index, id: format!("s{index}"), duration: 300, ..Default::default() };
        let mut before = DeviceState { seq: 5, index: Some(0), len: 4, entries: (0..4).map(entry).collect(), ..Default::default() };
        before.entries[0].id = "s2".into();
        let handed = DeviceState { seq: 9, index: Some(2), position_ms: 40_000, playing: true, ..before.clone() };
        let mut m = Mirrored { handed_at: Some((before.instance, before.seq)), ..Mirrored::new("desk".into(), clock::now_us()) };
        m.handed(1, Box::new(handed), clock::now_us(), None);
        assert!(!m.heard(&before, 0, "me", None), "its state from before the hand-off is old news");
        let shown = m.shown.as_ref().unwrap();
        assert_eq!((shown.index, shown.playing, shown.position_ms), (Some(2), true, 40_000));
        assert!(m.heard(&DeviceState { seq: 6, playing: true, ..before.clone() }, 1, "me", None));
        assert_eq!(m.shown.as_ref().unwrap().index, Some(2), "the same song at an earlier index is still the old queue");
        assert!(m.heard(&DeviceState { seq: 7, index: Some(2), position_ms: 40_100, playing: true, ..before }, 2, "me", None));
        assert_eq!(m.shown.as_ref().unwrap().position_ms, 40_100);
    }

    #[test]
    fn restarted_remote_replaces_its_old_process() {
        let old = DeviceState { instance: Some(1), seq: 80, playing: true, len: 2, rev: 1, ..Default::default() };
        let mut m = Mirrored::new("desk".into(), clock::now_us());
        m.heard(&old, 0, "me", None);
        m.foresee(1, &Op::Pause, clock::now_us());
        let restarted = DeviceState { instance: Some(2), seq: 1, len: 2, rev: 1, playing: true, ..Default::default() };
        assert!(m.heard(&restarted, 1, "me", None));
        assert!(m.foreseen.is_empty());
        assert!(m.shown.as_ref().unwrap().playing);
        assert!(!m.heard(&DeviceState { seq: 81, ..old }, 2, "me", None));
        assert!(!m.heard(&DeviceState { seq: 90, ..Default::default() }, 3, "me", None));
        assert_eq!(m.last().unwrap().instance, Some(2));
        let mut fresh = Mirrored::new("desk".into(), clock::now_us());
        fresh.heard(&restarted, 0, "me", None);
        assert!(!fresh.heard(&DeviceState { instance: Some(1), seq: 100, ..Default::default() }, 1, "me", None));
    }

    #[test]
    fn only_time_moving_is_not_news() {
        let last = DeviceState { playing: true, position_ms: 10_000, rev: 2, at_us: Some(1_000_000), ..Default::default() };
        let later = |position_ms: i64| DeviceState { position_ms, at_us: Some(6_000_000), ..last.clone() };
        assert!(same_but_time(&last, &later(15_003)));
        assert!(!same_but_time(&last, &later(15_020)), "a place 20 ms off is said again");
        assert!(!same_but_time(&last, &later(40_000)), "a seek");
        let planned = DeviceState { mix_out: Some(wire::MixRange { start_ms: 90_000, length_ms: 8_000 }), ..later(15_000) };
        assert!(!same_but_time(&last, &planned), "a plan arriving on its own is published");
        assert!(!same_but_time(&last, &DeviceState { rev: 3, ..later(15_000) }), "the queue changed");
        assert!(!same_but_time(&last, &DeviceState { playing: false, ..later(15_000) }), "paused");
        let paused = DeviceState { playing: false, ..later(15_000) };
        assert!(same_but_time(&paused, &paused));
        assert!(!same_but_time(&paused, &DeviceState { position_ms: 15_002, ..paused.clone() }), "the final card position replaces the estimate");
        let synced = DeviceState { sync_us: Some(50_000), ..last.clone() };
        assert!(!same_but_time(&synced, &DeviceState { sync_us: Some(52_000), ..later(15_000) }), "a clock correction reaches the controller");
        // At another speed: the place runs on at it, and a new speed is news at once.
        let fast = DeviceState { rate: Some(1.25), ..last.clone() };
        assert!(same_but_time(&fast, &DeviceState { position_ms: 16_250, ..DeviceState { at_us: Some(6_000_000), ..fast.clone() } }));
        assert!(!same_but_time(&fast, &DeviceState { rate: Some(1.0), position_ms: 16_250, at_us: Some(6_000_000), ..fast.clone() }), "the speed changed");
    }

    #[test]
    fn a_songs_star_is_read_as_the_mirrored_rows_have_it() {
        let entry = |index: u32, turn: u32, id: &str, starred: bool| Entry { index, turn, id: id.into(), starred, duration: 300, ..Default::default() };
        let window = vec![entry(1, 1, "b", true), entry(2, 2, "c", false)];
        let st = DeviceState { seq: 1, rev: 7, index: Some(1), len: 4, entries: window, ..Default::default() };
        let mut m = Mirrored::new("desk".into(), clock::now_us());
        m.heard(&st, 0, "me", None);
        let from_rows = |m: &mut Mirrored, id: &str| m.view("Desk".into(), DeviceKind::Desktop, None).map(|(m, rows)| m.with(&rows)).unwrap().rows.iter().find(|r| r.song.id == id).map(|r| r.song.starred);
        let ids = ["a", "b", "c", "d", "e"];
        for id in ids {
            assert_eq!(m.starred(&crate::ItemKey::own(id)), from_rows(&mut m, id), "{id}, the window only");
        }
        m.page(7, 0, vec![entry(0, 0, "a", true), entry(1, 1, "b", false), entry(2, 2, "c", true), entry(3, 3, "d", true)], None, None, 0);
        m.foresee(1, &Op::Star { id: "c".into(), on: true, source: None }, clock::now_us());
        for id in ids {
            assert_eq!(m.starred(&crate::ItemKey::own(id)), from_rows(&mut m, id), "{id}, every page in, the window over them");
        }
        let own = |id: &str| m.starred(&crate::ItemKey::own(id));
        assert_eq!((own("a"), own("b"), own("c")), (Some(true), Some(true), Some(true)));
        assert_eq!(m.starred(&crate::ItemKey { source: Some("acct2".into()), id: "a".into() }), None, "another source's song of the same id");
    }

    #[test]
    fn a_mirrored_playhead_runs_on_from_when_it_was_heard_there() {
        let entries = vec![Entry { index: 0, duration: 300, ..Default::default() }];
        let st = DeviceState { seq: 4, playing: true, position_ms: 10_000, index: Some(0), len: 1, entries, at_us: Some(50_000_000), ..Default::default() };
        let mut m = Mirrored::new("desk".into(), clock::now_us());
        let view = |m: &mut Mirrored| m.view("Desk".into(), DeviceKind::Desktop, None).map(|(m, rows)| m.with(&rows)).unwrap();
        // The sync server's clock not known here yet: as of when the state arrived.
        assert!(m.heard(&st, 2_000_000, "me", None));
        assert_eq!((view(&mut m).position_ms, view(&mut m).at_us), (10_000, 2_000_000));
        // The same state read again (every poll answer carries it) does not start the clock again.
        assert!(!m.heard(&st, 3_000_000, "me", None));
        assert_eq!(view(&mut m).at_us, 2_000_000);
        // The clock arrives after the state. The device is 49.2 s ahead, so it was heard at 0.8 s here.
        let here = Some(PlayerClock { here: 0, there: 49_200_000, rate: 1.0 });
        assert!(!m.heard(&st, 3_000_000, "me", here));
        let v = view(&mut m);
        assert_eq!(v.at_us, 800_000);
        assert_eq!(v.position_at(1_800_000), 11_000);
        assert_eq!(v.position_at(400_000_000), 300_000, "held at the song's end");
        // Playing at 1.25 times: a second there is a second and a quarter of the song.
        assert!(m.heard(&DeviceState { seq: 6, rate: Some(1.25), ..st.clone() }, 3_500_000, "me", here));
        assert_eq!(view(&mut m).position_at(1_800_000), 11_250);
        let stalled = DeviceState { seq: 7, buffering: true, ..st.clone() };
        assert!(m.heard(&stalled, 4_000_000, "me", here));
        assert_eq!(view(&mut m).position_at(9_000_000), 10_000, "waiting for audio holds the playhead");
        assert_eq!(view(&mut m).rate, 0.0, "client clocks hold while buffering");
        assert!(m.heard(&DeviceState { seq: 8, position_ms: 12_000, at_us: Some(55_000_000), ..st }, 6_000_000, "me", here));
        assert_eq!(view(&mut m).position_at(6_800_000), 13_000, "the playhead resumes from the next heard position");
        // A command foreseen here runs on from when it was sent.
        m.foresee(1, &Op::Pause, clock::now_us());
        assert!(!view(&mut m).playing && view(&mut m).position_at(900_000_000) == view(&mut m).position_ms);
    }

    #[test]
    fn a_browser_goes_by_its_name_and_system() {
        for (user_agent, name) in [
            ("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36", "Chrome (Mac)"),
            ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0", "Edge (Windows)"),
            ("Mozilla/5.0 (X11; Linux x86_64; rv:146.0) Gecko/20100101 Firefox/146.0", "Firefox (Linux)"),
            ("Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Mobile/15E148 Safari/604.1", "Safari (iPhone)"),
            ("Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/29.0 Chrome/136.0.0.0 Mobile Safari/537.36", "Samsung Internet (Android)"),
            ("", "Browser"),
        ] {
            assert_eq!(browser_name(user_agent), name);
        }
    }

    #[test]
    fn devices_of_one_name_are_told_apart() {
        use DeviceKind::*;
        let words = KindWords { phone: "phone".into(), desktop: "computer".into(), terminal: "terminal".into(), guest: "guest".into(), tv: "TV".into(), browser: "browser".into() };
        let me = RemoteMe { name: "Mac".into(), kind: Desktop };
        /// (name, kind, id) of each device.
        type Listed = &'static [(&'static str, DeviceKind, &'static str)];
        let cases: &[(Listed, &[&str])] = &[
            (&[("Pixel", Phone, "aa11")], &["Pixel"]),
            (&[("Mac", Terminal, "bb22")], &["Mac (terminal)"]),
            (&[("Mac", Desktop, "3fa29c01")], &["Mac (3fa2)"]),
            (&[("Pixel", Phone, "aa11"), ("Pixel", Terminal, "bb22"), ("Desk", Desktop, "cc33")], &["Pixel (phone)", "Pixel (terminal)", "Desk"]),
            (&[("Mac", Terminal, "1111ab"), ("Mac", Terminal, "2222cd")], &["Mac (1111)", "Mac (2222)"]),
            (&[("Mac", Browser, "bb22")], &["Mac (browser)"]),
            (&[("Living room", Tv, "dd44"), ("Living room", Phone, "ee55")], &["Living room (TV)", "Living room (phone)"]),
        ];
        for (devices, want) in cases {
            let listed = devices.iter().map(|&(name, kind, id)| RemoteDevice { id: id.into(), name: name.into(), kind, state: None, now: None, age_ms: 0, nearby: false, refused: None, elsewhere: false, page: None }).collect();
            assert_eq!(device_names(listed, me.clone(), words.clone()), *want);
            let group = devices.iter().map(|&(name, kind, id)| nori_sync::Seen { device: id.into(), name: name.into(), kind, last_ms: 0, online: false, own_name: name.into(), chosen_name: None }).collect();
            assert_eq!(group_devices(group, me.clone(), words.clone()).into_iter().map(|d| d.name).collect::<Vec<_>>(), *want);
        }
    }

    #[test]
    fn a_mix_survives_the_incoming_song_takeover() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile {
            url: "http://test".into(),
            ..Default::default()
        });
        let session = &client.core.session;
        session.settings.open("").unwrap();
        let mut prefs = session.settings.current().unwrap();
        prefs.crossfade_sec = 4;
        session.settings.put(prefs);
        let ids = ["a", "b", "a", "c"];
        session.register(ids.iter().map(|id| Song { id: id.to_string(), duration: 30, ..Default::default() }).collect());
        session.set(ids.into_iter().map(ItemKey::own).collect(), Some(0), false, None);
        session.window();
        let entries = session.playlist(|p| p.seqs().to_vec());
        let a = session.planner.plan_for(&ItemKey::own("a"), entries[0]).unwrap();
        session.planner.plan_for(&ItemKey::own("b"), entries[1]).unwrap();
        let remote = Remote::new(
            client,
            RemoteMe {
                name: "Test".into(),
                kind: DeviceKind::Desktop,
            },
            Arc::new(Quiet),
            Arc::new(Quiet),
            None,
            None,
        );
        for playing in [true, false] {
            remote.inner.lock().playing = Playing {
                index: Some(1),
                mix_from: Some(0),
                mixing: true,
                playing,
                ..Default::default()
            };
            let playing = remote.inner.lock().playing;
            let along = remote.along(Some(1), playing);
            assert_eq!(
                along.mix.map(|m| Mix {
                    position_ms: None,
                    rate: None,
                    ..m
                }),
                mix_of(0, &a),
                "the displayed song changed, the audible transition did not"
            );
        }
        // The decoder can plan the second copy of “a” while guests
        // are still hearing the first mix.
        let session = &remote.client.core.session;
        let next = session.planner.plan_for(&ItemKey::own("a"), entries[2]).unwrap();
        assert_eq!(remote.along(Some(0), Playing::default()).mix, mix_of(0, &a));
        assert_eq!(remote.along(Some(2), Playing::default()).mix, mix_of(2, &next));
        let (first, into) = session.transition_notes(Some(0), &ItemKey::own("a"), true);
        assert_eq!(first.unwrap().incoming_id, ItemKey::own("b"));
        assert!(into.is_none());
        let (second, into) = session.transition_notes(Some(2), &ItemKey::own("a"), true);
        assert_eq!(second.unwrap().incoming_id, ItemKey::own("c"));
        assert_eq!(into.unwrap().outgoing_id, ItemKey::own("b"));
        assert_eq!(session.transition_notes(Some(1), &ItemKey::own("a"), true), (None, None), "stale index");
        remote.stop();
    }

    /// A host past the start of a mix it did not make plays its song alone: a guest told of the mix would play it.
    #[test]
    fn a_mix_the_host_does_not_play_is_not_told() {
        let (client, _) = crate::client::tests::client(crate::client::NetProfile { url: "http://test".into(), ..Default::default() });
        let session = &client.core.session;
        session.settings.open("").unwrap();
        let mut prefs = session.settings.current().unwrap();
        prefs.crossfade_sec = 4;
        session.settings.put(prefs);
        let ids = ["a", "b"];
        session.register(ids.iter().map(|id| Song { id: id.to_string(), duration: 30, ..Default::default() }).collect());
        session.set(ids.into_iter().map(ItemKey::own).collect(), Some(0), false, None);
        session.window();
        let entry = session.playlist(|p| p.seqs()[0]);
        let plan = session.planner.plan_for(&ItemKey::own("a"), entry).unwrap();
        let start_ms = plan.mixer.out_start_ms;
        let remote = Remote::new(client, RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None);
        let past = Playing { playing: true, index: Some(0), position_ms: start_ms + 1_500, ..Default::default() };
        let told = |p: Playing| remote.along(Some(0), p).mix.is_some();
        assert!(told(Playing { position_ms: start_ms - 1_500, ..past }), "still to come");
        assert!(told(Playing { position_ms: start_ms + 100, ..past }), "about to be heard");
        assert!(!told(past), "the song went on alone");
        assert!(told(Playing { mixing: true, mix_from: Some(0), ..past }), "heard");
        assert!(told(Playing { rate: 0.0, ..past }), "a seek into it has not landed");
        remote.stop();
    }

    #[test]
    fn a_mirrored_mix_runs_on_without_extra_publications() {
        let plan = engine_plan(
            &nori_player::automix::plan::plan(None, None, 30_000, 30_000, &Default::default()),
            &ItemKey::own("b"),
        )
        .unwrap();
        let mut mix = mix_of(0, &plan).unwrap();
        mix.position_ms = Some(28_000);
        mix.rate = Some(1.0);
        let last = DeviceState {
            index: Some(1),
            len: 2,
            entries: vec![
                Entry {
                    id: "a".into(),
                    duration: 30,
                    ..Default::default()
                },
                Entry {
                    index: 1,
                    id: "b".into(),
                    duration: 30,
                    ..Default::default()
                },
            ],
            playing: true,
            mixing: true,
            position_ms: 2_000,
            rate: Some(1.04),
            at_us: Some(1_000_000),
            jam: Some(JamState {
                along: Some(Along {
                    speed: 1.0,
                    pitch: 1.0,
                    mix: Some(mix),
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut now = DeviceState {
            position_ms: 3_040,
            at_us: Some(2_000_000),
            ..last.clone()
        };
        now.jam
            .as_mut()
            .unwrap()
            .along
            .as_mut()
            .unwrap()
            .mix
            .as_mut()
            .unwrap()
            .position_ms = Some(29_000);
        assert!(same_but_time(&last, &now));
        let mut mirrored = Mirrored::new("host".into(), clock::now_us());
        mirrored.heard(&now, 2_000_000, "guest", None);
        assert!(
            mirrored
                .view("Host".into(), DeviceKind::Phone, None)
                .map(|(m, _)| m)
                .unwrap()
                .mixing
        );
        assert!(
            !same_but_time(
                &now,
                &DeviceState {
                    mixing: false,
                    ..now.clone()
                }
            ),
            "the mix ending must be published"
        );
        assert!(
            !same_but_time(
                &now,
                &DeviceState {
                    playing: false,
                    ..now.clone()
                }
            ),
            "a pause must be published"
        );
    }

    #[test]
    fn a_planned_mix_reaches_guests_whole() {
        use nori_player::types::{AutoMixSettings, InLoop, LoopPickup, TransitionKind};

        let settings = AutoMixSettings { max_transition_s: 8.0, ..Default::default() };
        let mut t = nori_player::automix::plan::plan(None, None, 200_000, 180_000, &settings);
        t.tempo_ratio = 1.03;
        t.tempo_ramp_ms = 2_500;
        let plan = engine_plan(&t, &ItemKey::own("s2")).expect("a mix");
        let entries = [Entry { index: 4, id: "s1".into(), ..Default::default() }, Entry { index: 5, id: "s2".into(), ..Default::default() }];
        let sent = |plan: &Plan| -> Mix {
            let mix = mix_of(4, plan).unwrap();
            serde_json::from_str(&serde_json::to_string(&mix).unwrap()).unwrap()
        };
        let wire = sent(&plan);
        // A plan from a device that knows of no old singer to take out has no such field, and one that does keeps it.
        assert!(!wire.plan.contains("unsung"));
        let open = Plan { parted: Some(Box::new(TransitionPlan { out_unsung_from_ms: Some(190_000), ..t })), ..plan.clone() };
        assert_eq!(mix_of(4, &open), None, "not settled yet");
        let swap = Plan { mixer: *open.parted.unwrap(), parted: None, ..open };
        assert_eq!(plan_of(&mix_of(4, &swap).unwrap(), &entries).unwrap().1, swap);
        assert_eq!(plan_of(&wire, &entries), Some((ItemKey::own("s1"), plan.clone())));
        assert_eq!(plan_of(&Mix { from: 9, ..wire }, &entries), None, "not in the queue window");

        // An older host sends the same repeats without the pickup control.
        let mut t = plan.mixer;
        t.kind = TransitionKind::BeatMatched;
        t.in_start_ms = 5_000;
        t.in_loop = Some(InLoop { ms: 2_000, repeats: 2 });
        let ordinary = sent(&engine_plan(&t, &plan.incoming_id).unwrap());
        assert!(!ordinary.plan.contains("loop_pickup"));
        assert_eq!(plan_of(&ordinary, &entries).unwrap().1.mixer, t);

        t.loop_pickup = Some(LoopPickup { cue_ms: t.in_start_ms, slice_ms: 2_000, tempo_ratio: t.tempo_ratio });
        let mut protected = sent(&engine_plan(&t, &plan.incoming_id).unwrap());
        assert_eq!(plan_of(&protected, &entries).unwrap().1.mixer, t);

        t.in_start_ms += 1;
        protected.plan = serde_json::to_string(&t).unwrap();
        assert_eq!(plan_of(&protected, &entries), None, "pickup checked for a different cue");
    }
}
