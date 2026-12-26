//! A [`Relay`] to a real sync server: one WebSocket per room, which the platform opens, reads and writes
//! ([`Sockets`]). The link turns the frames into [`Heard`], waits for a room's welcome before it sends
//! there, comes back quietly after a drop, after a random short wait that grows while connecting fails,
//! and holds a refusal as a state with the time to try again. Nothing here runs by itself: the owner
//! hands in what the sockets say and calls [`Link::tick`] at [`Link::due_at`], and sends keep-alives
//! when [`Link::ping_at`] says so.

mod budget;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::keys::{random, RoomName};
use crate::room::{self, Heard, Member, Refusal, Relay, Replaces, RoomKind, To};
use crate::wire::{room_url, Asked, Code, Down, Up};

/// A socket the link asked the platform to open; a room gets a new one each time it connects.
pub type SocketId = u64;

/// The platform's WebSockets. Every call returns at once and never calls back into sync before it
/// returns; the platform answers through [`crate::Syncing::frame`] and [`crate::Syncing::ended`], in the
/// order each socket's events happened.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait Sockets: Send + Sync {
    /// Opens a WebSocket to `url` as `id`.
    fn open(&self, id: SocketId, url: String);
    /// Sends `frame` as a binary frame.
    fn send(&self, id: SocketId, frame: Vec<u8>);
    /// A keep-alive: a WebSocket ping, or the text frame `ping` where only text can be sent (a browser).
    fn ping(&self, id: SocketId);
    /// Closes the socket normally; nothing more is told of it.
    fn close(&self, id: SocketId);
}

/// How a socket ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Ended {
    /// The server closed it with this close code.
    Closed { code: u16 },
    /// The network dropped it or it never opened: no close frame came.
    Dropped,
    /// The server answered the handshake with this HTTP status instead, and the start of its body: it
    /// cannot run now.
    Status { status: u16, body: String },
}

/// Where a room's connection stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RoomState {
    /// A busy group is spreading its first connections. No socket exists yet.
    Scheduled { until: i64 },
    /// Opening, before the welcome.
    Opening,
    Open,
    /// Waiting until `until` (the link's clock, µs) to connect again; `refused` says why when the server
    /// refused rather than the network dropping.
    Waiting { until: i64, refused: Option<Refusal> },
    /// Refused for good: not tried again until the room is joined again.
    Stopped(Refusal),
}

/// A keep-alive goes out after this long without traffic on a connection.
pub(crate) const PING_AFTER_US: i64 = 50 * 1_000_000;
/// Bound a silent connection even if the kernel still accepts writes.
const PONG_WAIT_US: i64 = 12_000_000;
/// An edit can tolerate some packet loss. Give a slow route more time.
const PROBE_MIN_US: i64 = 750_000;
/// A command already asks for an answer. Give it part of the probe budget before sending a ping.
const ANSWER_WAIT_US: i64 = 100_000;
const PROBE_MAX_US: i64 = 6_000_000;
/// Includes the WebSocket handshake and the relay's first frame.
const OPEN_TIMEOUT_US: i64 = 15_000_000;
/// The first wait before connecting again is random between these.
const RETRY_US: (i64, i64) = (1_000_000, 5_000_000);
/// The longest wait while connecting keeps failing: on a computer or a phone in use, where someone may
/// wait for it, and with the screen off or after a refusal.
const RETRY_IN_VIEW_US: i64 = 60 * 1_000_000;
const RETRY_MAX_US: i64 = 5 * 60 * 1_000_000;
/// A connection that held this long was a good one: lost to its route or to the server restarting, it is
/// tried again quickly, once, before the waits above. One that ends sooner may end every time.
const HELD_US: i64 = 30 * 1_000_000;
/// The wait before that quick try is random between these.
const QUICK_RETRY_US: (i64, i64) = (100_000, 600_000);
/// At 16 devices, four messages per ordered pair already make 960 on a simultaneous
/// reconnect, before clock and copy requests. Spread these over the usual retry window.
const SPREAD_GROUP_AT: usize = 16;
/// The wait after too many rooms were opened from this network address.
const ROOMS_WAIT_US: i64 = 60 * 1_000_000;
/// How much past midnight UTC a device tries again after the daily wall, at most: spread out, so the
/// devices do not all come at once.
const WALL_SPREAD_US: i64 = 30 * 60 * 1_000_000;
const DAY_US: i64 = 24 * 60 * 60 * 1_000_000;
/// The error number on the page Cloudflare answers with once a Worker's daily requests are spent.
const CLOUDFLARE_DAILY_LIMIT: &str = "1027";

struct Probe {
    sent_us: i64,
    due_us: i64,
    urgent: bool,
}

struct Awaiting {
    command: u64,
    since_us: i64,
}

struct Room {
    budget: Option<budget::Budget>,
    kind: RoomKind,
    socket: SocketId,
    state: RoomState,
    /// Only the first welcome drains these. After a drop, member numbers and keys may change.
    queued: Option<Vec<Queued>>,
    /// Connections in a row that failed, which the wait before the next grows with.
    failures: u32,
    /// The welcome time on the link's clock and our member number in that room.
    welcomed: Option<(i64, u16)>,
    members: BTreeSet<u16>,
    time_requests: Vec<i64>,
    /// The last traffic either way, on the link's clock.
    active_us: i64,
    heard_us: i64,
    probe: Option<Probe>,
    /// A fast answer to this command can save a probe. Never postpones an outstanding ping.
    awaiting: Option<Awaiting>,
    probe_wait_us: i64,
}

impl Room {
    fn close(&self, todo: &mut Vec<Do>) {
        if !matches!(self.state, RoomState::Scheduled { .. }) {
            todo.push(Do::Close(self.socket));
        }
    }

    fn send(&mut self, frame: Queued, now: i64, unix_us: i64) -> Do {
        let bytes = match frame {
            Queued::Frame(f) => f,
            Queued::Time => time_request(&mut self.time_requests, unix_us),
        };
        if let Some(budget) = &mut self.budget { budget.sent(now, bytes.len()); }
        Do::Send(self.socket, bytes)
    }

    fn ping_at(&self) -> i64 {
        // Sending on a dead route can keep succeeding locally for minutes.
        self.probe.as_ref().map_or_else(|| (self.active_us + PING_AFTER_US).min(self.heard_us + 2 * PING_AFTER_US), |p| p.due_us)
    }

    fn probe_now(&mut self, now: i64, todo: &mut Vec<Do>) {
        // A late timer (for example after sleep) still gives the ping time to come back.
        let waited = self.awaiting.take().map_or(0, |a| (now - a.since_us).clamp(0, ANSWER_WAIT_US));
        let deadline = now + self.probe_wait_us - waited;
        if let Some(probe) = &mut self.probe {
            probe.due_us = probe.due_us.min(deadline);
            probe.urgent = true;
        } else {
            self.probe = Some(Probe { sent_us: now, due_us: deadline, urgent: true });
            todo.push(Do::Ping(self.socket));
        }
    }

    /// The wait before the next try, `most` at the longest. Devices that lost the server together stay
    /// spread out at the longest wait too.
    fn retry_delay(&self, most: i64) -> i64 {
        let wait = between(RETRY_US.0, RETRY_US.1) << self.failures.min(8);
        if wait < most { wait } else { between(most / 2, most) }
    }

    fn wait(&mut self, until: i64, refused: Option<Refusal>) {
        self.failures = self.failures.saturating_add(1);
        self.state = RoomState::Waiting { until, refused };
    }
}

struct State {
    rooms: BTreeMap<RoomName, Room>,
    /// Where socket ids come from, unique among the links that share it.
    ids: Arc<AtomicU64>,
    heard: Vec<Received>,
}

/// Playback uses the offset at packet receipt, down to microseconds. The
/// pairing protocol still sees server time in whole Unix milliseconds.
pub(crate) enum Received {
    Event(Heard),
    Time { room: RoomName, offset_us: i64, at_us: i64, rtt_us: i64 },
}

/// A frame waiting for a room's welcome.
enum Queued {
    Frame(Vec<u8>),
    /// A time request, stamped as it leaves: the server's clock is told from the way there and back.
    Time,
}

impl Queued {
    fn bytes(&self) -> usize {
        match self {
            Queued::Frame(frame) => frame.len(),
            Queued::Time => 0,
        }
    }
}

/// What a call asks of the sockets, done once the state is let go, so a platform answering at once
/// does not find it held.
enum Do {
    Open(SocketId, String),
    Send(SocketId, Vec<u8>),
    Ping(SocketId),
    Close(SocketId),
}

/// A random wait between `low` and `high`.
fn between(low: i64, high: i64) -> i64 {
    low + (u32::from_be_bytes(random()) as i64 % (high - low).max(1))
}

/// Give each device its own part of the window. Independent random retries
/// can still bunch up when everyone loses the room together. Keep some jitter
/// for devices with different views of who else is in the group.
fn group_delay(first_us: i64, position: usize, total: usize) -> i64 {
    let width = (RETRY_US.1 - first_us) / total as i64;
    let start = first_us + position as i64 * width;
    between(start, start + width)
}

/// One sync server, as a [`Relay`]: its rooms, each on a socket of its own.
pub(crate) struct Link {
    server: String,
    /// What this device presents to a private server.
    access: Option<String>,
    sockets: Arc<dyn Sockets>,
    /// Add this to the link's monotonic clock to get Unix time in microseconds.
    unix_offset_us: i64,
    /// The link's clock now, as its owner last said.
    now: Mutex<i64>,
    /// Someone may be waiting for a lost connection, as the owner last said.
    in_view: AtomicBool,
    state: Mutex<State>,
}

impl Link {
    /// A link to `server`, presenting `access` if it is private, whose sockets take their ids from `ids`;
    /// `now_us` is the owner's clock and `unix_us` the Unix time at that moment.
    pub fn new(server: String, access: Option<String>, sockets: Arc<dyn Sockets>, ids: Arc<AtomicU64>, now_us: i64, unix_us: i64) -> Link {
        let state = State { rooms: BTreeMap::new(), ids, heard: Vec::new() };
        Link { server, access, sockets, unix_offset_us: unix_us - now_us, now: Mutex::new(now_us), in_view: AtomicBool::new(true), state: Mutex::new(state) }
    }

    /// The clock moved on to `now_us`: what the link does next is timed from there.
    pub fn at(&self, now_us: i64) {
        *self.now.lock().expect("not poisoned") = now_us;
    }

    /// Whether someone may be waiting for a lost connection: it is then tried more often.
    pub fn in_view(&self, on: bool) {
        self.in_view.store(on, Ordering::Relaxed);
    }

    fn now(&self) -> i64 {
        *self.now.lock().expect("not poisoned")
    }

    /// The longest wait before trying a lost connection again now.
    fn longest_wait(&self) -> i64 {
        if self.in_view.load(Ordering::Relaxed) { RETRY_IN_VIEW_US } else { RETRY_MAX_US }
    }

    fn run(&self, f: impl FnOnce(&mut State, i64, &mut Vec<Do>)) {
        let now = self.now();
        let mut todo = Vec::new();
        f(&mut self.state.lock().expect("not poisoned"), now, &mut todo);
        for d in todo {
            match d {
                Do::Open(id, url) => self.sockets.open(id, url),
                Do::Send(id, frame) => self.sockets.send(id, frame),
                Do::Ping(id) => self.sockets.ping(id),
                Do::Close(id) => self.sockets.close(id),
            }
        }
    }

    /// What the server said since the owner last asked, in order.
    pub fn heard(&self) -> Vec<Heard> {
        self.received().into_iter().map(|event| match event {
            Received::Event(h) => h,
            Received::Time { room, offset_us, at_us, rtt_us } => Heard::Time { room, ms: (at_us + offset_us) / 1_000, rtt_us },
        }).collect()
    }

    pub(crate) fn received(&self) -> Vec<Received> {
        std::mem::take(&mut self.state.lock().expect("not poisoned").heard)
    }

    /// Where `room`'s connection stands; None when it was not joined.
    pub fn room(&self, room: &RoomName) -> Option<RoomState> {
        self.state.lock().expect("not poisoned").rooms.get(room).map(|r| r.state)
    }

    /// Milliseconds before another catalog transfer fits this connection's allowance.
    pub(crate) fn page_wait(&self, room: &RoomName, now: i64, frames: usize, bytes: usize) -> Option<u32> {
        let state = self.state.lock().expect("not poisoned");
        let r = state.rooms.get(room).filter(|r| r.state == RoomState::Open)?;
        r.budget.as_ref()?.wait_ms(now, frames, bytes)
    }

    /// The network changed, or the user acts and waits: an open connection is checked now, and one
    /// waiting out a transport backoff connects at once. Server refusals, including the daily limit,
    /// keep their original deadlines.
    pub(crate) fn network_back(&self) {
        self.check_route(None);
    }

    /// A command can check an open socket itself. A second press shares the first deadline.
    pub(crate) fn check_route(&self, command: Option<u64>) {
        self.run(|s, now, todo| {
            let mut retry = Vec::new();
            for (name, room) in &mut s.rooms {
                match room.state {
                    // After a Wi-Fi handover the old socket can still look open.
                    RoomState::Open => {
                        if let Some(id) = command.filter(|_| room.probe.is_none()) {
                            room.awaiting.get_or_insert(Awaiting { command: id, since_us: now }).command = id;
                        } else {
                            room.probe_now(now, todo);
                        }
                    }
                    RoomState::Scheduled { .. } | RoomState::Waiting { refused: None, .. } => retry.push(name.clone()),
                    _ => {}
                }
            }
            for name in retry {
                s.connect(self, &name, now, todo);
            }
        });
    }

    /// The next welcome deadline or reconnect attempt; [`Link::tick`] then.
    pub fn due_at(&self) -> Option<i64> {
        let s = self.state.lock().expect("not poisoned");
        s.rooms.values().filter_map(|r| match r.state {
            RoomState::Opening => Some(r.active_us + OPEN_TIMEOUT_US),
            RoomState::Scheduled { until } | RoomState::Waiting { until, .. } => Some(until),
            _ => None,
        }).min()
    }

    /// Connects again the rooms whose wait is over.
    pub fn tick(&self) {
        let longest = self.longest_wait();
        self.run(|s, now, todo| {
            for room in s.rooms.values_mut() {
                if room.state == RoomState::Opening && now >= room.active_us + OPEN_TIMEOUT_US {
                    todo.push(Do::Close(room.socket));
                    room.wait(now + room.retry_delay(longest), None);
                }
            }
            let due: Vec<RoomName> = s.rooms.iter().filter(|(_, r)| matches!(r.state, RoomState::Scheduled { until } | RoomState::Waiting { until, .. } if until <= now)).map(|(n, _)| n.clone()).collect();
            for name in due {
                s.connect(self, &name, now, todo);
            }
        });
    }

    /// Only a response to the pending command proves that its outgoing path worked.
    pub(crate) fn answered(&self, command: u64) {
        for r in self.state.lock().expect("not poisoned").rooms.values_mut() {
            r.awaiting.take_if(|a| a.command == command);
        }
    }

    /// When a check the user waits for ([`Link::network_back`], [`Relay::probe`]) runs out. It is
    /// timed wherever the device stands, also where keep-alives ride on the audio's wakes or rest.
    pub fn urgent_at(&self) -> Option<i64> {
        let s = self.state.lock().expect("not poisoned");
        s.rooms.values().filter(|r| r.state == RoomState::Open).filter_map(|r| {
            r.awaiting.as_ref().map(|a| a.since_us + ANSWER_WAIT_US)
                .or_else(|| r.probe.as_ref().filter(|p| p.urgent).map(|p| p.due_us))
        }).min()
    }

    /// Ends the connections whose urgent check ran out unanswered: they connect again at once.
    pub fn check_urgent(&self) {
        let mut expired = Vec::new();
        self.run(|s, now, todo| {
            for r in s.rooms.values_mut().filter(|r| r.state == RoomState::Open) {
                if r.awaiting.as_ref().is_some_and(|a| now >= a.since_us + ANSWER_WAIT_US) {
                    r.probe_now(now, todo);
                } else if r.probe.as_ref().is_some_and(|p| p.urgent && now >= p.due_us) {
                    expired.push(r.socket);
                    todo.push(Do::Close(r.socket));
                }
            }
        });
        for id in expired {
            self.ended(id, Ended::Dropped);
        }
    }

    /// When an open connection has been quiet long enough for a keep-alive.
    pub fn ping_at(&self) -> Option<i64> {
        let s = self.state.lock().expect("not poisoned");
        s.rooms.values().filter(|r| r.state == RoomState::Open).map(Room::ping_at).min()
    }

    /// Reuse the normal reconnect path when the platform never reports a close.
    /// On a background phone this runs only on an existing audio wake.
    pub fn keep_alive(&self) {
        let mut expired = Vec::new();
        self.run(|s, now, todo| {
            for r in s.rooms.values_mut().filter(|r| r.state == RoomState::Open && now >= r.ping_at()) {
                if r.awaiting.is_some() {
                    r.probe_now(now, todo);
                } else if r.probe.is_some() {
                    expired.push(r.socket);
                    todo.push(Do::Close(r.socket));
                } else {
                    r.probe = Some(Probe { sent_us: now, due_us: now + PONG_WAIT_US, urgent: false });
                    todo.push(Do::Ping(r.socket));
                }
            }
        });
        for id in expired {
            self.ended(id, Ended::Dropped);
        }
    }

    pub fn pong(&self, id: SocketId) {
        self.run(|s, now, _| {
            if let Some(r) = s.rooms.values_mut().find(|r| r.socket == id && r.state == RoomState::Open) {
                let Some(probe) = r.probe.take() else { return };
                // Allow four round trips. Adapt up immediately and decay slowly after a spike.
                let budget = ((now - probe.sent_us) * 4).clamp(PROBE_MIN_US, PROBE_MAX_US);
                r.probe_wait_us = budget.max(r.probe_wait_us * 3 / 4);
                r.active_us = now;
                r.heard_us = now;
            }
        });
    }

    /// Leaves every room, as on [`Relay::leave`]; their members are told as having left.
    pub fn leave_all(&self) {
        self.run(|s, _, todo| {
            for (name, r) in std::mem::take(&mut s.rooms) {
                r.close(todo);
                s.lost(&name, r.members, None);
            }
        });
    }

    /// A frame from socket `id`.
    pub fn frame(&self, id: SocketId, frame: &[u8]) {
        let unix_offset = self.unix_offset_us;
        self.run(|s, now, todo| {
            let Some((name, r)) = s.rooms.iter_mut().find(|(_, r)| r.socket == id) else { return };
            let name = name.clone();
            if !matches!(r.state, RoomState::Open | RoomState::Opening) {
                return;
            }
            let down = match Down::decode(frame) {
                Ok(down) => down,
                Err(e) => {
                    nori_model::alog::info(&format!("sync: the server sent {}, a bug on one side", e.0));
                    todo.push(Do::Close(id));
                    r.state = RoomState::Stopped(Refusal::Invalid);
                    let members = std::mem::take(&mut r.members);
                    return s.lost(&name, members, Some((room::Asked::Join, Refusal::Invalid)));
                }
            };
            if matches!(down, Down::Welcome(_)) != (r.state == RoomState::Opening) {
                return;
            }
            if r.state == RoomState::Opening {
                // Until the first pong, use the whole connection setup as a conservative sample.
                r.probe_wait_us = ((now - r.active_us) * 2).clamp(PROBE_MIN_US, PROBE_MAX_US);
            }
            r.active_us = now;
            r.heard_us = now;
            let heard = match down {
                Down::Welcome(w) => {
                    r.state = RoomState::Open;
                    r.failures = 0;
                    r.welcomed = Some((now, w.you));
                    r.members = w.members.iter().copied().collect();
                    r.budget = (r.kind == RoomKind::Group).then(|| budget::Budget::new(w.messages_per_minute, w.bytes_per_minute));
                    for frame in r.queued.take().into_iter().flatten() {
                        todo.push(r.send(frame, now, now + unix_offset));
                    }
                    Heard::Joined { room: name, me: Member(w.you.into()), members: w.members.into_iter().map(|m| Member(m.into())).collect() }
                }
                Down::Joined(m) => {
                    r.members.insert(m);
                    Heard::Arrived { room: name, member: Member(m.into()) }
                }
                Down::Left(m) => {
                    r.members.remove(&m);
                    Heard::Left { room: name, member: Member(m.into()) }
                }
                Down::Message { from, alone, payload } => Heard::Message { room: name, from: Member(from.into()), alone, payload },
                Down::Time { t1, t2, t3 } => {
                    // As NTP: the server's clock less this one's, from the request's way out and back.
                    let t4 = now + unix_offset;
                    let Some(at) = r.time_requests.iter().position(|&sent| sent == t1) else { return };
                    r.time_requests.remove(at);
                    // The peer supplies all three timestamps. Only a plausible round trip
                    // can update playback timing or the pairing clock.
                    if t2 < 0 || t3 < t2 || t3 > 253_402_300_799_999_999 || t4 < t1 {
                        return;
                    }
                    let rtt_us = (t4 - t1) - (t3 - t2);
                    // The server clock can be coarser than the local one.
                    if rtt_us < -1_000 {
                        return;
                    }
                    let rtt_us = rtt_us.max(0);
                    return s.heard.push(Received::Time { room: name, offset_us: t3 + rtt_us / 2 - now, at_us: now, rtt_us });
                }
                Down::Retired(blob) => Heard::Retired { room: name, blob },
                Down::Off(marker) => Heard::OffMarker { room: name, marker },
                Down::Kept(blob) => Heard::Copy { room: name, blob },
                Down::Done(_) => return,
                Down::Refused { code: Code::Changed, .. } => Heard::CopyChanged { room: name },
                Down::Refused { code: Code::KeptOff, .. } => Heard::CopyOff { room: name },
                Down::Refused { asked, code, .. } => {
                    let Some(reason) = code.refusal() else { return };
                    Heard::Refused { room: name, asked: asked.into(), reason }
                }
            };
            s.heard.push(Received::Event(heard));
        });
    }

    /// Playback needs a shared clock only with another device in the room. More
    /// arrivals during the first round trip can use the same sample.
    pub(crate) fn sample_group_clock(&self, room: &RoomName, samples: u8) {
        self.run(|s, now, todo| {
            if s.rooms.get(room).is_some_and(|r| r.state == RoomState::Open && !r.members.is_empty() && r.time_requests.is_empty()) {
                for _ in 0..samples {
                    s.send(room, Queued::Time, now, now + self.unix_offset_us, todo);
                }
            }
        });
    }

    /// Sends `frame` to `room`, or keeps it for the room's welcome.
    fn queue(&self, room: &RoomName, frame: Queued) {
        let unix_offset = self.unix_offset_us;
        self.run(|s, now, todo| s.send(room, frame, now, now + unix_offset, todo));
    }

    /// Socket `id` ended.
    pub fn ended(&self, id: SocketId, how: Ended) {
        let unix_offset = self.unix_offset_us;
        let longest = self.longest_wait();
        self.run(|s, now, _| {
            let Some((name, r)) = s.rooms.iter_mut().find(|(_, r)| r.socket == id) else { return };
            let name = name.clone();
            if !matches!(r.state, RoomState::Open | RoomState::Opening) {
                return;
            }
            r.time_requests.clear();
            let held = r.welcomed.take().filter(|(at, _)| now - at >= HELD_US);
            let members = std::mem::take(&mut r.members);
            let kind = r.kind;
            let code = match &how {
                Ended::Closed { code } => Code::of(*code),
                Ended::Dropped => None,
                // Cloudflare's own page when a Worker's daily requests are spent, before the server runs.
                Ended::Status { body, .. } if body.contains(CLOUDFLARE_DAILY_LIMIT) => Some(Code::DailyLimit),
                Ended::Status { .. } => Some(Code::Unavailable),
            };
            if code == Some(Code::RoomClosed) {
                s.rooms.remove(&name);
                s.lost(&name, members, None);
                return s.heard.push(Received::Event(Heard::Closed { room: name }));
            }
            // A jam's guest needs no key, only the host in the room: out of it, the guest waits as for a server
            // that cannot be reached.
            let refused = code.and_then(Code::refusal).filter(|r| *r != Refusal::AuthKey || kind != RoomKind::Jam);
            let wait = match (code, refused, held) {
                (_, Some(stop @ (Refusal::Version | Refusal::Invalid | Refusal::AuthKey)), _) => {
                    r.state = RoomState::Stopped(stop);
                    return s.lost(&name, members, Some((room::Asked::Join, stop)));
                }
                (Some(Code::TooManyRooms), _, _) => ROOMS_WAIT_US + between(0, RETRY_US.1),
                (_, Some(Refusal::DailyWall), _) => {
                    let unix = now + unix_offset;
                    (unix.div_euclid(DAY_US) + 1) * DAY_US - unix + between(0, WALL_SPREAD_US)
                }
                // An urgent probe has already waited. Spread its first retry a little.
                // A failed new handshake has no outstanding probe and backs off normally.
                _ if matches!(how, Ended::Dropped) && r.probe.as_ref().is_some_and(|p| p.urgent && now >= p.due_us) => between(25_000, 125_000),
                // Losing a healthy connection does not count as a failed handshake.
                // Only paired groups introduce every device to every other device.
                (None, None, Some((_, me))) => {
                    let delay = if r.kind == RoomKind::Group && members.len() + 1 >= SPREAD_GROUP_AT {
                        group_delay(RETRY_US.0, members.range(..me).count(), members.len() + 1)
                    } else {
                        between(QUICK_RETRY_US.0, QUICK_RETRY_US.1)
                    };
                    r.state = RoomState::Waiting { until: now + delay, refused: None };
                    return s.lost(&name, members, None);
                }
                _ => r.retry_delay(if refused.is_some() { RETRY_MAX_US } else { longest }),
            };
            r.wait(now + wait, refused);
            s.lost(&name, members, refused.map(|reason| (room::Asked::Join, reason)));
        });
    }
}

/// Bound unanswered samples even on a connection that never replies.
fn time_request(pending: &mut Vec<i64>, now: i64) -> Vec<u8> {
    if pending.len() == 16 {
        pending.remove(0);
    }
    pending.push(now);
    Up::Time(now).encode()
}

impl State {
    /// Opens a socket for `name`, which was joined.
    fn connect(&mut self, link: &Link, name: &RoomName, now: i64, todo: &mut Vec<Do>) {
        let id = self.ids.fetch_add(1, Ordering::Relaxed);
        let r = self.rooms.get_mut(name).expect("joined");
        r.socket = id;
        r.probe = None;
        r.awaiting = None;
        match room_url(&link.server, name, r.kind, link.access.as_deref()) {
            Some(url) => {
                r.state = RoomState::Opening;
                r.active_us = now;
                todo.push(Do::Open(id, url));
            }
            None => {
                r.state = RoomState::Stopped(Refusal::Invalid);
                self.heard.push(Received::Event(Heard::Refused { room: name.clone(), asked: room::Asked::Join, reason: Refusal::Invalid }));
            }
        }
    }

    /// `name`'s connection is gone: its members left as this device sees it, and the refusal if any.
    fn lost(&mut self, name: &RoomName, members: BTreeSet<u16>, refused: Option<(room::Asked, Refusal)>) {
        self.heard.extend(members.into_iter().map(|m| Received::Event(Heard::Left { room: name.clone(), member: Member(m.into()) })));
        if let Some((asked, reason)) = refused {
            self.heard.push(Received::Event(Heard::Refused { room: name.clone(), asked, reason }));
        }
    }

    /// `frame` for `name`: sent while it is open, kept until its welcome otherwise. `unix_us` stamps a
    /// time request.
    fn send(&mut self, name: &RoomName, frame: Queued, now: i64, unix_us: i64, todo: &mut Vec<Do>) {
        let Some(r) = self.rooms.get_mut(name) else { return };
        if r.state != RoomState::Open {
            let Some(queue) = &mut r.queued else { return };
            if matches!(r.state, RoomState::Stopped(_)) {
                return;
            }
            // Bound both tiny requests and large encrypted copies while the relay is unreachable.
            if queue.len() < 128 && queue.iter().map(Queued::bytes).sum::<usize>() + frame.bytes() <= 4 << 20 {
                queue.push(frame);
            }
            return;
        }
        r.active_us = now;
        todo.push(r.send(frame, now, unix_us));
    }
}

impl From<Asked> for room::Asked {
    fn from(asked: Asked) -> room::Asked {
        match asked {
            Asked::SendAll | Asked::SendTo => room::Asked::Send,
            Asked::Time => room::Asked::Time,
            Asked::KeptGet => room::Asked::GetCopy,
            Asked::KeptSwap => room::Asked::PutCopy,
            Asked::KeptOff => room::Asked::CopyOff,
        }
    }
}

impl Link {
    /// A whole group can start together after a power or network outage. Only
    /// count devices seen in the last day, so old installations add no delay.
    pub(crate) fn restore_group(&self, room: &RoomName, me: &str, seen: &[crate::Seen], before_player: bool) {
        let now_ms = (self.now() + self.unix_offset_us) / 1000;
        let recent = seen.iter().filter(|d| d.device != me && d.last_ms.abs_diff(now_ms) <= (DAY_US / 1000) as u64);
        let total = recent.clone().count() + 1;
        // The browser replaces the startup worker as soon as the player is ready. Let the
        // player join once. If it never loads, the startup worker still syncs the profiles.
        let hold = before_player.then_some(750_000);
        let delay = if total >= SPREAD_GROUP_AT {
            Some(group_delay(hold.unwrap_or(QUICK_RETRY_US.0), recent.filter(|d| d.device.as_str() < me).count(), total))
        } else {
            hold
        };
        self.open_room(room, RoomKind::Group, delay);
    }

    fn open_room(&self, room: &RoomName, kind: RoomKind, delay: Option<i64>) {
        self.run(|s, now, todo| {
            let state = delay.map_or(RoomState::Opening, |d| RoomState::Scheduled { until: now + d });
            if let Some(old) = s
                .rooms
                .insert(room.clone(), Room { budget: None, kind, socket: 0, state, queued: Some(Vec::new()), failures: 0, welcomed: None, members: BTreeSet::new(), time_requests: Vec::new(), active_us: now, heard_us: now, probe: None, awaiting: None, probe_wait_us: PROBE_MAX_US })
            {
                old.close(todo);
            }
            if delay.is_none() {
                s.connect(self, room, now, todo);
            }
        });
    }
}

impl Relay for Link {
    fn join(&self, room: &RoomName, kind: RoomKind) {
        self.open_room(room, kind, None);
    }

    fn leave(&self, room: &RoomName) {
        self.run(|s, _, todo| {
            if let Some(r) = s.rooms.remove(room) {
                r.close(todo);
            }
        });
    }

    fn send(&self, room: &RoomName, to: To, payload: Vec<u8>) {
        let frame = match to {
            To::Everyone => Up::SendAll(&payload).encode(),
            To::Member(Member(m)) => Up::SendTo(m as u16, &payload).encode(),
        };
        self.queue(room, Queued::Frame(frame));
    }

    fn probe(&self, room: &RoomName) {
        self.run(|s, now, todo| {
            let Some(r) = s.rooms.get_mut(room).filter(|r| r.state == RoomState::Open) else { return };
            // Check before a potentially large upload. A probe proves connectivity
            // only. A removal still waits for the committed handoff.
            r.probe_now(now, todo);
        });
    }

    fn ask_time(&self, room: &RoomName) {
        self.queue(room, Queued::Time);
    }

    fn swap_copy(&self, room: &RoomName, secret: [u8; 32], replaces: Replaces, blob: Vec<u8>) {
        self.queue(room, Queued::Frame(Up::KeptSwap(&secret, replaces, &blob).encode()));
    }

    fn get_copy(&self, room: &RoomName) {
        self.queue(room, Queued::Frame(Up::KeptGet.encode()));
    }

    fn copy_off(&self, room: &RoomName, secret: [u8; 32], marker: [u8; 32], expected: Option<[u8; 32]>) {
        self.queue(room, Queued::Frame(Up::KeptOff(&secret, marker, expected).encode()));
    }
}

#[cfg(test)]
mod tests;
