//! A sync server in memory, for tests: rooms, members, the kept copy and the server's clock, which the
//! test moves. Each device's link keeps what it heard until the test takes it, so devices run in
//! turns, with no thread and no sleeping. [`HubSockets`] is a device's WebSockets to it, speaking the
//! protocol, for a whole [`crate::Syncing`].

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use nori_tasks::Tasks;

use crate::keys::{sha256, RoomName};
use crate::link::{Ended, SocketId, Sockets};
use crate::room::{Asked, Heard, Member, Refusal, Relay, Replaces, RoomKind, To, PAYLOAD_MOST};
use crate::session::COPY_BYTES;
use crate::wire::{read_up, Code, Down, Up, Welcome};
use crate::Syncing;

/// How long a meeting room stays open, and how long it then refuses connections.
pub const MEETING_MS: i64 = 5 * 60 * 1000;
const MEETING_CLOSED_MS: i64 = 60 * 60 * 1000;
/// How many connections a meeting room admits over its life, as the public server.
pub const MEETING_JOINS: u32 = 6;

struct Room {
    kind: RoomKind,
    opened_ms: i64,
    /// The number the next member gets: numbering starts again once the room empties, as the server's.
    next_member: u32,
    /// Each member and the link it is.
    members: Vec<(Member, usize)>,
    /// The connections admitted so far.
    joins: u32,
}

/// The server's clock.
enum Clock {
    /// Unix ms, moved by the test ([`Hub::advance`]).
    Moved(i64),
    /// The device's own, for a test that runs in real time.
    Real,
    /// A simulated executor's Unix time, moving as the test moves that executor.
    Of(Arc<dyn Tasks>),
}

impl Default for Clock {
    fn default() -> Self {
        Clock::Moved(0)
    }
}

/// The most one sealed message carries in a single frame of the server: more goes in parts.
pub const FRAME_BYTES: usize = crate::session::FRAME_BYTES;

/// Picks the messages the server loses, by their payload.
type Lost = dyn FnMut(&[u8]) -> bool + Send;

/// What a dishonest server does with a message from member `from`, by its payload.
type Misroute = dyn FnMut(u32, &[u8]) -> Misrouted + Send;

/// How a dishonest server passes a message on: as from member `from`, and to everyone in the room
/// whoever it was sent to when `to_everyone`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Misrouted {
    pub from: u32,
    pub to_everyone: bool,
}

#[derive(Clone)]
enum Stored {
    Retired(Vec<u8>),
    Copy(Vec<u8>),
    Off([u8; 32]),
}

impl Stored {
    fn blob(&self) -> Option<Vec<u8>> {
        match self {
            Self::Copy(bytes) => Some(bytes.clone()),
            Self::Off(_) | Self::Retired(_) => None,
        }
    }
}

#[derive(Default)]
struct State {
    clock: Clock,
    rooms: BTreeMap<RoomName, Room>,
    /// Meeting rooms whose time ran out, and when.
    closed: BTreeMap<RoomName, i64>,
    /// Each group room's write secret and copy or off marker.
    copies: BTreeMap<RoomName, ([u8; 32], Stored)>,
    inboxes: Vec<VecDeque<Heard>>,
    wall: bool,
    /// Every request for a kept copy is refused.
    busy: bool,
    /// Which messages the server loses, by their payload.
    losing: Option<Box<Lost>>,
    misrouting: Option<Box<Misroute>>,
    /// What a private server lets a connection in with.
    access: Option<String>,
    /// The devices whose sockets hand on what they hear by themselves.
    running: Vec<Weak<HubSockets>>,
}

impl State {
    fn now_ms(&self) -> i64 {
        match &self.clock {
            Clock::Moved(ms) => *ms,
            Clock::Real => nori_time::unix_ms(),
            Clock::Of(tasks) => tasks.unix_ms(),
        }
    }

    fn tell(&mut self, link: usize, heard: Heard) {
        self.inboxes[link].push_back(heard);
    }

    fn refuse(&mut self, link: usize, room: &RoomName, asked: Asked, reason: Refusal) {
        self.tell(link, Heard::Refused { room: room.clone(), asked, reason });
    }

    /// `link` leaves `room`; the others hear it, and an empty room closes.
    fn leave(&mut self, room: &RoomName, link: usize) {
        let Some(r) = self.rooms.get_mut(room) else { return };
        let Some(at) = r.members.iter().position(|(_, l)| *l == link) else { return };
        let (member, _) = r.members.remove(at);
        let others: Vec<usize> = r.members.iter().map(|(_, l)| *l).collect();
        // A meeting room lives its five minutes, empty or not, as the server's.
        if others.is_empty() && r.kind != RoomKind::Meeting {
            self.rooms.remove(room);
        }
        for other in others {
            self.tell(other, Heard::Left { room: room.clone(), member });
        }
    }
}

/// The server.
#[derive(Clone, Default)]
pub struct Hub(Arc<Mutex<State>>);

/// One device's connection to the [`Hub`].
pub struct HubLink {
    hub: Arc<Mutex<State>>,
    link: usize,
}

impl Hub {
    /// A server whose clock reads `now_ms` until the test moves it.
    pub fn new(now_ms: i64) -> Hub {
        Hub(Arc::new(Mutex::new(State { clock: Clock::Moved(now_ms), ..State::default() })))
    }

    /// A server whose clock is the device's, for a test that runs in real time.
    pub fn real_time() -> Hub {
        Hub(Arc::new(Mutex::new(State { clock: Clock::Real, ..State::default() })))
    }

    /// A server whose clock is `tasks`'s, so devices on that executor read time move as it moves.
    pub fn on(tasks: Arc<dyn Tasks>) -> Hub {
        Hub(Arc::new(Mutex::new(State { clock: Clock::Of(tasks), ..State::default() })))
    }

    /// The server loses each message `lost` picks by its payload from now on.
    pub fn lose(&self, lost: impl FnMut(&[u8]) -> bool + Send + 'static) {
        self.0.lock().unwrap().losing = Some(Box::new(lost));
    }

    /// The server passes each message on as `misroute` says from now on.
    pub fn misroute(&self, misroute: impl FnMut(u32, &[u8]) -> Misrouted + Send + 'static) {
        self.0.lock().unwrap().misrouting = Some(Box::new(misroute));
    }

    pub fn link(&self) -> HubLink {
        let mut s = self.0.lock().unwrap();
        s.inboxes.push(VecDeque::new());
        HubLink { hub: self.0.clone(), link: s.inboxes.len() - 1 }
    }

    /// Moves the clock on by `ms`; meeting rooms whose time ran out close.
    pub fn advance(&self, ms: i64) {
        self.advanced(ms);
        self.stir();
    }

    /// Has every device whose sockets run by themselves take what it heard, as a task of its own.
    fn stir(&self) {
        let running: Vec<Arc<HubSockets>> = self.0.lock().unwrap().running.iter().filter_map(Weak::upgrade).collect();
        running.iter().for_each(|n| n.due());
    }

    fn advanced(&self, ms: i64) {
        let mut s = self.0.lock().unwrap();
        if let Clock::Moved(now) = &mut s.clock {
            *now += ms;
        }
        let now = s.now_ms();
        let over: Vec<RoomName> = s.rooms.iter().filter(|(_, r)| r.kind == RoomKind::Meeting && now - r.opened_ms >= MEETING_MS).map(|(n, _)| n.clone()).collect();
        s.closed.retain(|_, at| now - *at < MEETING_CLOSED_MS);
        for name in over {
            s.closed.insert(name.clone(), now);
            let room = s.rooms.remove(&name).expect("listed");
            for (_, link) in room.members {
                s.tell(link, Heard::Closed { room: name.clone() });
            }
        }
    }

    /// The daily wall: while up, every request is refused.
    pub fn wall(&self, up: bool) {
        self.0.lock().unwrap().wall = up;
    }

    /// A limit reached for kept copies: while on, each request for one is refused and rooms go on.
    pub fn busy(&self, on: bool) {
        self.0.lock().unwrap().busy = on;
    }

    /// Every kept copy and off marker ran out.
    pub fn forget_copies(&self) {
        self.0.lock().unwrap().copies.clear();
    }

    /// The one of `room` did.
    pub fn forget_copy(&self, room: &RoomName) {
        self.0.lock().unwrap().copies.remove(room);
    }

    /// The server is private from now on: only devices that hold `auth_key` get in.
    pub fn private(&self, auth_key: &str) {
        self.0.lock().unwrap().access = Some(crate::keys::AuthKey::parse(auth_key).expect("an auth key").access());
    }

    /// Whether the server lets a connection with `query` into `room`: a private one lets a jam's guests in
    /// without its key.
    fn lets_in(&self, room: &RoomName, kind: RoomKind, query: &str) -> bool {
        let s = self.0.lock().unwrap();
        let jam = kind == RoomKind::Jam && s.rooms.get(room).is_some_and(|r| r.kind == RoomKind::Jam && !r.members.is_empty());
        jam || s.access.as_ref().is_none_or(|a| query.split('&').any(|part| part.strip_prefix("auth=") == Some(a)))
    }

    /// The kept copy of `room`, as stored.
    pub fn copy(&self, room: &RoomName) -> Option<Vec<u8>> {
        self.0.lock().unwrap().copies.get(room).and_then(|(_, stored)| stored.blob())
    }

    /// How many members `room` has.
    pub fn members(&self, room: &RoomName) -> usize {
        self.0.lock().unwrap().rooms.get(room).map_or(0, |r| r.members.len())
    }
}

impl HubLink {
    /// What this device heard since it last asked.
    pub fn heard(&self) -> Vec<Heard> {
        self.hub.lock().unwrap().inboxes[self.link].drain(..).collect()
    }

    /// The connection drops: it leaves every room.
    pub fn drop_connection(&self) {
        let mut s = self.hub.lock().unwrap();
        let rooms: Vec<RoomName> = s.rooms.iter().filter(|(_, r)| r.members.iter().any(|(_, l)| *l == self.link)).map(|(n, _)| n.clone()).collect();
        for room in rooms {
            s.leave(&room, self.link);
        }
    }

    /// The state, unless the wall refuses `asked` in `room`.
    fn open(&self, room: &RoomName, asked: Asked) -> Option<std::sync::MutexGuard<'_, State>> {
        let mut s = self.hub.lock().unwrap();
        if s.wall {
            s.refuse(self.link, room, asked, Refusal::DailyWall);
            return None;
        }
        if s.busy && matches!(asked, Asked::GetCopy | Asked::PutCopy | Asked::CopyOff) {
            s.refuse(self.link, room, asked, Refusal::Limit);
            return None;
        }
        // An offline device cannot read or write the server's copy.
        if asked != Asked::Join && !s.rooms.get(room)?.members.iter().any(|(_, link)| *link == self.link) {
            return None;
        }
        Some(s)
    }
}

impl Relay for HubLink {
    fn join(&self, room: &RoomName, kind: RoomKind) {
        let Some(mut s) = self.open(room, Asked::Join) else { return };
        if s.closed.contains_key(room) {
            return s.tell(self.link, Heard::Closed { room: room.clone() });
        }
        if let Some((_, Stored::Retired(blob))) = s.copies.get(room).cloned() {
            s.tell(self.link, Heard::Joined { room: room.clone(), me: Member(1), members: vec![] });
            return s.tell(self.link, Heard::Retired { room: room.clone(), blob });
        }
        let now = s.now_ms();
        let r = s.rooms.entry(room.clone()).or_insert(Room { kind, opened_ms: now, next_member: 0, members: Vec::new(), joins: 0 });
        let member = Member(r.next_member);
        if r.kind == RoomKind::Meeting && r.joins >= MEETING_JOINS {
            return s.tell(self.link, Heard::Closed { room: room.clone() });
        }
        if r.kind == RoomKind::Meeting && r.members.len() >= 2 {
            return s.refuse(self.link, room, Asked::Join, Refusal::Limit);
        }
        r.joins += 1;
        let others = r.members.clone();
        r.members.push((member, self.link));
        r.next_member += 1;
        s.tell(self.link, Heard::Joined { room: room.clone(), me: member, members: others.iter().map(|(m, _)| *m).collect() });
        for (_, link) in others {
            s.tell(link, Heard::Arrived { room: room.clone(), member });
        }
    }

    fn leave(&self, room: &RoomName) {
        self.hub.lock().unwrap().leave(room, self.link);
    }

    fn send(&self, room: &RoomName, to: To, payload: Vec<u8>) {
        let Some(mut s) = self.open(room, Asked::Send) else { return };
        if payload.len() > PAYLOAD_MOST {
            return s.refuse(self.link, room, Asked::Send, Refusal::Limit);
        }
        if s.losing.as_mut().is_some_and(|lost| lost(&payload)) {
            return;
        }
        let Some(r) = s.rooms.get(room) else { return };
        let Some(mut from) = r.members.iter().find(|(_, l)| *l == self.link).map(|(m, _)| *m) else { return };
        let mut to = to;
        if let Some(misroute) = s.misrouting.as_mut() {
            let m = misroute(from.0, &payload);
            from = Member(m.from);
            if m.to_everyone {
                to = To::Everyone;
            }
        }
        let Some(r) = s.rooms.get(room) else { return };
        let targets: Vec<usize> = r.members.iter().filter(|(m, l)| *l != self.link && (to == To::Everyone || to == To::Member(*m))).map(|(_, l)| *l).collect();
        for link in targets {
            s.tell(link, Heard::Message { room: room.clone(), from, alone: to != To::Everyone, payload: payload.clone() });
        }
    }

    fn ask_time(&self, room: &RoomName) {
        let Some(mut s) = self.open(room, Asked::Time) else { return };
        let ms = s.now_ms();
        s.tell(self.link, Heard::Time { room: room.clone(), ms, rtt_us: 0 });
    }

    fn swap_copy(&self, room: &RoomName, secret: [u8; 32], replaces: Replaces, blob: Vec<u8>) {
        let Some(mut s) = self.open(room, Asked::PutCopy) else { return };
        if s.rooms.get(room).is_some_and(|r| r.kind != RoomKind::Group) || blob.len() > COPY_BYTES {
            return s.refuse(self.link, room, Asked::PutCopy, Refusal::Limit);
        }
        let stored = s.copies.get(room).cloned();
        if stored.as_ref().is_some_and(|(set, _)| *set != secret) {
            return s.refuse(self.link, room, Asked::PutCopy, Refusal::WrongSecret);
        }
        if matches!(stored, Some((_, Stored::Retired(_)))) {
            return;
        }
        if let Replaces::Retire { keep } = replaces {
            if keep && matches!(stored, Some((_, Stored::Off(_)))) {
                return s.tell(self.link, Heard::CopyOff { room: room.clone() });
            }
            s.copies.insert(room.clone(), (secret, Stored::Retired(blob.clone())));
            if let Some(old) = s.rooms.remove(room) {
                for (_, peer) in old.members {
                    s.tell(peer, Heard::Retired { room: room.clone(), blob: blob.clone() });
                }
            }
            return;
        }
        let fits = match (replaces, stored.map(|(_, copy)| copy)) {
            (Replaces::Off(_) | Replaces::Nothing, None) => true,
            (Replaces::Off(marker), Some(Stored::Off(current))) if marker == current => true,
            (_, Some(Stored::Off(_))) => return s.tell(self.link, Heard::CopyOff { room: room.clone() }),
            (Replaces::Copy(hash), Some(Stored::Copy(copy))) => hash == sha256(&copy),
            _ => false,
        };
        if !fits {
            return s.tell(self.link, Heard::CopyChanged { room: room.clone() });
        }
        s.copies.insert(room.clone(), (secret, Stored::Copy(blob)));
    }

    fn get_copy(&self, room: &RoomName) {
        let Some(mut s) = self.open(room, Asked::GetCopy) else { return };
        let answer = match s.copies.get(room) {
            Some((_, Stored::Off(marker))) => Heard::OffMarker { room: room.clone(), marker: *marker },
            entry => Heard::Copy { room: room.clone(), blob: entry.and_then(|(_, stored)| stored.blob()) },
        };
        s.tell(self.link, answer);
    }

    fn copy_off(&self, room: &RoomName, secret: [u8; 32], marker: [u8; 32], expected: Option<[u8; 32]>) {
        let Some(mut s) = self.open(room, Asked::CopyOff) else { return };
        match s.copies.get(room) {
            Some((_, Stored::Retired(_))) => (),
            Some((set, _)) if *set != secret => s.refuse(self.link, room, Asked::CopyOff, Refusal::WrongSecret),
            entry if expected.is_some_and(|hash| !matches!(entry, Some((_, Stored::Copy(blob))) if sha256(blob) == hash)) => {
                s.tell(self.link, Heard::CopyChanged { room: room.clone() });
            }
            _ => {
                s.copies.insert(room.clone(), (secret, Stored::Off(marker)));
            }
        }
    }
}

/// One socket of the stand-in server: a hub link in one room.
struct Socket {
    link: HubLink,
    room: RoomName,
    /// The time requests waiting for their answer, as sent.
    times: VecDeque<i64>,
    pong: bool,
}

/// Where a device's deliveries run by themselves, and to whose sync.
struct Runs {
    tasks: Arc<dyn Tasks>,
    to: Mutex<Weak<Syncing>>,
}

/// A device's WebSockets to the [`Hub`], speaking the protocol. Made with an executor, what the server
/// says reaches the device's sync by itself, as tasks there; made without, the test hands it on with
/// [`HubSockets::deliver`].
pub struct HubSockets {
    hub: Hub,
    /// Servers at other addresses.
    elsewhere: Mutex<Vec<(String, Hub)>>,
    sockets: Mutex<HashMap<SocketId, Socket>>,
    /// Sockets that ended on the server's side or the network's, to be told.
    ended: Mutex<Vec<(SocketId, Ended)>>,
    /// Sockets opened so far.
    pub opened: AtomicUsize,
    /// Keep-alives sent so far.
    pub pings: AtomicUsize,
    /// Binary frames sent so far: what a server on Cloudflare bills.
    pub sent: AtomicUsize,
    runs: Option<Runs>,
    /// A delivery is on its way.
    pending: AtomicBool,
    blackhole: AtomicBool,
    asleep: AtomicBool,
    /// How late each frame sent reaches the server, by the frame's number and whether it asks the time.
    lag: Mutex<Option<Lag>>,
    /// What is on its way to the server, in the order sent, and when the last of it arrives (µs).
    on_the_way: Mutex<(VecDeque<Late>, i64)>,
    me: Weak<HubSockets>,
}

type Lag = Box<dyn Fn(usize, bool) -> std::time::Duration + Send + Sync>;

/// What a lagging device sent, still on its way to the server.
enum Late {
    Frame(SocketId, Vec<u8>),
    Close(SocketId),
}

impl HubSockets {
    /// Sockets to `hub`; with `runs`, delivering by themselves on it once [`HubSockets::tell`] names
    /// their sync.
    pub fn new(hub: &Hub, runs: Option<Arc<dyn Tasks>>) -> Arc<HubSockets> {
        let net = Arc::new_cyclic(|me| HubSockets { hub: hub.clone(), elsewhere: Mutex::default(), sockets: Mutex::default(), ended: Mutex::default(), opened: AtomicUsize::new(0), pings: AtomicUsize::new(0), sent: AtomicUsize::new(0), runs: runs.map(|tasks| Runs { tasks, to: Mutex::new(Weak::new()) }), pending: AtomicBool::new(false), blackhole: AtomicBool::new(false), asleep: AtomicBool::new(false), lag: Mutex::new(None), on_the_way: Mutex::default(), me: me.clone() });
        if net.runs.is_some() {
            hub.0.lock().unwrap().running.push(Arc::downgrade(&net));
        }
        net
    }

    /// The server at `address` (host and port) is `hub`.
    pub fn elsewhere(&self, address: &str, hub: &Hub) {
        self.elsewhere.lock().unwrap().push((address.into(), hub.clone()));
    }

    /// The sync these sockets deliver to by themselves.
    pub fn tell(&self, syncing: &Arc<Syncing>) {
        if let Some(runs) = &self.runs {
            *runs.to.lock().unwrap() = Arc::downgrade(syncing);
        }
    }

    /// A delivery runs soon, unless one is on its way.
    fn due(&self) {
        let Some(Runs { tasks, .. }) = &self.runs else { return };
        if self.pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = self.me.clone();
        tasks.spawn(Box::pin(async move {
            let Some(net) = me.upgrade() else { return };
            net.pending.store(false, Ordering::Release);
            let to = net.runs.as_ref().and_then(|r| r.to.lock().unwrap().upgrade());
            if let Some(syncing) = to {
                net.deliver(&syncing);
            }
        }));
    }

    /// What these sockets send reaches the server `late` (by the frame's number, and whether it asks
    /// the time), in the order sent, as over a slow network; closing waits behind it. Needs `runs`.
    pub fn lag(&self, late: impl Fn(usize, bool) -> std::time::Duration + Send + Sync + 'static) {
        assert!(self.runs.is_some(), "lag needs sockets that run by themselves");
        *self.lag.lock().unwrap() = Some(Box::new(late));
    }

    /// `late` reaches the server after `after`, behind whatever is on its way already; given back when
    /// nothing holds it up, to go at once.
    fn on_its_way(&self, late: Late, after: std::time::Duration) -> Result<(), Late> {
        let Some(Runs { tasks, .. }) = &self.runs else { return Err(late) };
        let now = tasks.now_us();
        let wait = {
            let mut way = self.on_the_way.lock().unwrap();
            if after.is_zero() && way.0.is_empty() {
                return Err(late);
            }
            let due = way.1.max(now + after.as_micros() as i64);
            way.0.push_back(late);
            way.1 = due;
            due - now
        };
        let me = self.me.clone();
        let sleep = tasks.sleep(std::time::Duration::from_micros(wait as u64));
        tasks.spawn(Box::pin(async move {
            sleep.await;
            let Some(net) = me.upgrade() else { return };
            let next = net.on_the_way.lock().unwrap().0.pop_front();
            match next {
                Some(Late::Frame(id, frame)) => net.arrive(id, &frame),
                Some(Late::Close(id)) => net.closed(id),
                None => {}
            }
        }));
        Ok(())
    }

    pub fn open_sockets(&self) -> usize {
        self.sockets.lock().unwrap().len()
    }

    /// A vanished network route. Neither endpoint gets a close event. Bytes already
    /// lost on this TCP connection cannot arrive on a replacement socket.
    pub fn blackhole(&self, on: bool) {
        self.blackhole.store(on, Ordering::Release);
    }

    /// The device sleeps with its sockets open: it says nothing, what is said to it waits until it
    /// wakes, and it does not miss the pings it did not send.
    pub fn sleep(&self, on: bool) {
        self.asleep.store(on, Ordering::Release);
        self.hub.stir();
    }

    /// The network drops every socket.
    pub fn drop_all(&self) {
        let gone: Vec<(SocketId, Socket)> = self.sockets.lock().unwrap().drain().collect();
        for (id, s) in gone {
            s.link.drop_connection();
            self.ended.lock().unwrap().push((id, Ended::Dropped));
        }
        self.hub.stir();
    }

    /// Hands `syncing` what its sockets heard; true when anything.
    pub fn deliver(&self, syncing: &Syncing) -> bool {
        let mut out: Vec<(SocketId, Result<Vec<u8>, Ended>)> = self.ended.lock().unwrap().drain(..).map(|(id, e)| (id, Err(e))).collect();
        let mut sockets = self.sockets.lock().unwrap();
        let mut closed = Vec::new();
        let mut pongs = Vec::new();
        for (&id, s) in sockets.iter_mut() {
            if self.blackhole.load(Ordering::Acquire) {
                s.link.heard();
                s.pong = false;
                continue;
            }
            if std::mem::take(&mut s.pong) {
                pongs.push(id);
            }
            if self.asleep.load(Ordering::Acquire) {
                continue;
            }
            for h in s.link.heard() {
                let said = match h {
                    Heard::Joined { me, members, .. } => {
                        let w = Welcome {
                            you: me.0 as u16,
                            max_frame: 65_536,
                            messages_per_minute: 240,
                            bytes_per_minute: 4 << 20,
                            max_members: 20,
                            closes_at: None,
                            members: members.iter().map(|m| m.0 as u16).collect(),
                        };
                        Ok(Down::Welcome(w))
                    }
                    Heard::Arrived { member, .. } => Ok(Down::Joined(member.0 as u16)),
                    Heard::Left { member, .. } => Ok(Down::Left(member.0 as u16)),
                    Heard::Message { from, alone, payload, .. } => Ok(Down::Message { from: from.0 as u16, alone, payload }),
                    Heard::Time { ms, .. } => Ok(Down::Time { t1: s.times.pop_front().expect("asked"), t2: ms * 1000, t3: ms * 1000 }),
                    Heard::Retired { blob, .. } => Ok(Down::Retired(blob)),
                    Heard::OffMarker { marker, .. } => Ok(Down::Off(marker)),
                    Heard::Copy { blob, .. } => Ok(Down::Kept(blob)),
                    Heard::CopyChanged { .. } => Ok(Down::Refused { asked: crate::wire::Asked::KeptSwap, code: Code::Changed, retry_after_ms: 0 }),
                    Heard::CopyOff { .. } => Ok(Down::Refused { asked: crate::wire::Asked::KeptSwap, code: Code::KeptOff, retry_after_ms: 0 }),
                    Heard::Closed { .. } => Err(Ended::Closed { code: Code::RoomClosed.number() }),
                    Heard::Refused { asked: crate::room::Asked::Join, reason, .. } => Err(Ended::Closed { code: refused(reason).number() }),
                    Heard::Refused { reason, .. } => Ok(Down::Refused { asked: crate::wire::Asked::KeptSwap, code: refused(reason), retry_after_ms: 0 }),
                };
                if said.is_err() {
                    closed.push(id);
                }
                out.push((id, said.map(|d| d.encode())));
            }
        }
        for id in closed {
            sockets.remove(&id);
        }
        drop(sockets);
        let any = !out.is_empty() || !pongs.is_empty();
        for id in pongs {
            syncing.pong(id);
        }
        for (id, said) in out {
            match said {
                Ok(frame) => syncing.frame(id, frame),
                Err(how) => syncing.ended(id, how),
            }
        }
        any
    }
}

fn refused(reason: Refusal) -> Code {
    match reason {
        Refusal::DailyWall => Code::DailyLimit,
        Refusal::Limit => Code::RoomFull,
        Refusal::Version => Code::VersionUnsupported,
        Refusal::WrongSecret => Code::WrongSecret,
        Refusal::Unavailable => Code::Unavailable,
        Refusal::Invalid => Code::BadRequest,
        Refusal::AuthKey => Code::AuthRequired,
    }
}

impl Sockets for HubSockets {
    fn open(&self, id: SocketId, url: String) {
        self.opened.fetch_add(1, Ordering::Relaxed);
        let (path, query) = url.split_once("/room/").expect("a room's address").1.split_once('?').expect("a query");
        let kind = match () {
            _ if query.contains("kind=meeting") => RoomKind::Meeting,
            _ if query.contains("kind=jam") => RoomKind::Jam,
            _ => RoomKind::Group,
        };
        let room = RoomName::parse(path).expect("a room's name");
        let hub = self.elsewhere.lock().unwrap().iter().find(|(address, _)| url.contains(&format!("//{address}/"))).map_or_else(|| self.hub.clone(), |(_, hub)| hub.clone());
        let link = hub.link();
        if hub.lets_in(&room, kind, query) {
            link.join(&room, kind);
        } else {
            hub.0.lock().unwrap().refuse(link.link, &room, Asked::Join, Refusal::AuthKey);
        }
        self.sockets.lock().unwrap().insert(id, Socket { link, room, times: VecDeque::new(), pong: false });
        self.hub.stir();
    }

    fn send(&self, id: SocketId, frame: Vec<u8>) {
        let n = self.sent.fetch_add(1, Ordering::Relaxed);
        let after = self.lag.lock().unwrap().as_ref().map_or(std::time::Duration::ZERO, |late| late(n, matches!(read_up(&frame), Up::Time(_))));
        if let Err(Late::Frame(id, frame)) = self.on_its_way(Late::Frame(id, frame), after) {
            self.arrive(id, &frame);
        }
    }

    fn ping(&self, id: SocketId) {
        self.pings.fetch_add(1, Ordering::Relaxed);
        if !self.blackhole.load(Ordering::Acquire) {
            if let Some(s) = self.sockets.lock().unwrap().get_mut(&id) {
                s.pong = true;
            }
            self.hub.stir();
        }
    }

    fn close(&self, id: SocketId) {
        if self.on_its_way(Late::Close(id), std::time::Duration::ZERO).is_err() {
            self.closed(id);
        }
    }
}

impl HubSockets {
    /// Frame `frame` of socket `id` reaches the server.
    fn arrive(&self, id: SocketId, frame: &[u8]) {
        if self.blackhole.load(Ordering::Acquire) || self.asleep.load(Ordering::Acquire) {
            return;
        }
        let mut sockets = self.sockets.lock().unwrap();
        let Some(s) = sockets.get_mut(&id) else { return };
        match read_up(frame) {
            Up::SendAll(p) => s.link.send(&s.room, To::Everyone, p.to_vec()),
            Up::SendTo(m, p) => s.link.send(&s.room, To::Member(Member(m.into())), p.to_vec()),
            Up::Time(t1) => {
                s.times.push_back(t1);
                s.link.ask_time(&s.room);
            }
            Up::KeptGet => s.link.get_copy(&s.room),
            Up::KeptSwap(secret, replaces, blob) => s.link.swap_copy(&s.room, *secret, replaces, blob.to_vec()),
            Up::KeptOff(secret, marker, expected) => s.link.copy_off(&s.room, *secret, marker, expected),
        }
        drop(sockets);
        self.hub.stir();
    }

    /// Socket `id`'s close reaches the server.
    fn closed(&self, id: SocketId) {
        let gone = self.sockets.lock().unwrap().remove(&id);
        if let Some(s) = gone {
            s.link.leave(&s.room);
        }
        self.hub.stir();
    }
}

/// What sync tells a test's device: nothing it acts on. It plays servers' and plugins' profiles.
struct Untold;

impl crate::SyncClient for Untold {
    fn here(&self) -> crate::Here {
        crate::Here { kind: Default::default(), plays: crate::Plays::ServersAndPlugins, copied: vec!["subsonic".into()], plugins: Vec::new() }
    }
    fn profiles(&self, _: crate::ProfilesSynced) {}
    fn event(&self, _: crate::SyncEvent) {}
    fn changed(&self) {}
}

/// Pairs the devices whose settings `devices` keep (sync on) into one group through `hub`, the first
/// making it, each a computer whose sync runs on `sim`; once every device holds every profile. A device
/// that brought none takes the others' as its own.
pub fn grouped(hub: &Hub, sim: &Arc<nori_tasks::Native>, devices: &[&Arc<nori_settings::settings_store::Settings>]) -> Vec<Arc<Syncing>> {
    let syncs: Vec<Arc<Syncing>> = devices.iter().map(|settings| {
        let net = HubSockets::new(hub, Some(sim.clone()));
        let runs = sim.clone();
        let syncing = Syncing::new((*settings).clone(), net.clone(), Arc::new(Untold), crate::Reach::Computer, Box::new(move || runs.clone() as Arc<dyn Tasks>));
        net.tell(&syncing);
        syncing
    }).collect();
    for new in &syncs[1..] {
        new.pair_show("New".into());
        let link = sim.until("a code", || match new.pairing() { crate::PairingView::Code { link, .. } => Some(link), _ => None });
        assert_eq!(syncs[0].pair_take(link, crate::Came::Camera, "First".into()), None);
        sim.until("what to confirm", || matches!(syncs[0].pairing(), crate::PairingView::Confirm { .. }).then_some(()));
        sim.until("the new device asks", || matches!(new.pairing(), crate::PairingView::Join { .. }).then_some(()));
        syncs[0].pair_confirm(false);
        new.pair_join();
        sim.until("paired", || (new.pairing() == crate::PairingView::Paired).then_some(()));
        new.pair_cancel();
        syncs[0].pair_cancel();
    }
    let all = |s: &Arc<nori_settings::settings_store::Settings>| s.with_prefs(|p| p.servers.iter().map(|s| s.id.clone()).collect::<Vec<_>>()).unwrap_or_default();
    let count = devices.iter().map(|s| all(s).len()).max().unwrap_or(0);
    sim.until("every profile on every device", || devices.iter().zip(&syncs).all(|(s, sync)| all(s).len() == count && all(s).into_iter().all(|id| sync.synced(id))).then_some(()));
    syncs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_hear_each_other_and_a_meeting_room_holds_two_for_five_minutes() {
        let hub = Hub::new(0);
        let (a, b, c) = (hub.link(), hub.link(), hub.link());
        let room = RoomName::random();
        a.join(&room, RoomKind::Meeting);
        b.join(&room, RoomKind::Meeting);
        c.join(&room, RoomKind::Meeting);
        assert_eq!(a.heard(), [Heard::Joined { room: room.clone(), me: Member(0), members: vec![] }, Heard::Arrived { room: room.clone(), member: Member(1) }]);
        assert_eq!(b.heard(), [Heard::Joined { room: room.clone(), me: Member(1), members: vec![Member(0)] }]);
        assert_eq!(c.heard(), [Heard::Refused { room: room.clone(), asked: Asked::Join, reason: Refusal::Limit }]);
        b.send(&room, To::Everyone, b"hi".to_vec());
        assert_eq!(a.heard(), [Heard::Message { room: room.clone(), from: Member(1), alone: false, payload: b"hi".to_vec() }]);
        hub.advance(5 * 60 * 1000 - 1);
        assert_eq!(hub.members(&room), 2);
        hub.advance(1);
        assert_eq!(a.heard(), [Heard::Closed { room: room.clone() }]);
        assert_eq!(hub.members(&room), 0);
        c.join(&room, RoomKind::Meeting);
        assert_eq!(c.heard(), [Heard::Closed { room: room.clone() }], "a closed meeting room refuses for an hour");
        hub.advance(60 * 60 * 1000 - 1);
        c.join(&room, RoomKind::Meeting);
        assert_eq!(c.heard(), [Heard::Closed { room: room.clone() }]);
        hub.advance(1);
        c.join(&room, RoomKind::Meeting);
        assert!(matches!(c.heard()[..], [Heard::Joined { .. }]), "then its name is free again");
    }

    #[test]
    fn the_first_put_sets_the_copy_secret_and_the_wall_refuses_everything() {
        let hub = Hub::new(7);
        let a = hub.link();
        let room = RoomName::random();
        a.join(&room, RoomKind::Group);
        a.swap_copy(&room, [1; 32], Replaces::Nothing, b"one".to_vec());
        a.swap_copy(&room, [2; 32], Replaces::Copy(sha256(b"one")), b"two".to_vec());
        a.copy_off(&room, [2; 32], [3; 32], None);
        a.get_copy(&room);
        let heard = a.heard();
        assert_eq!(heard[1..], [
            Heard::Refused { room: room.clone(), asked: Asked::PutCopy, reason: Refusal::WrongSecret },
            Heard::Refused { room: room.clone(), asked: Asked::CopyOff, reason: Refusal::WrongSecret },
            Heard::Copy { room: room.clone(), blob: Some(b"one".to_vec()) },
        ]);
        hub.wall(true);
        a.ask_time(&room);
        assert_eq!(a.heard(), [Heard::Refused { room: room.clone(), asked: Asked::Time, reason: Refusal::DailyWall }]);
        hub.wall(false);
        a.ask_time(&room);
        a.copy_off(&room, [1; 32], [3; 32], None);
        a.get_copy(&room);
        assert_eq!(a.heard(), [Heard::Time { room: room.clone(), ms: 7, rtt_us: 0 }, Heard::OffMarker { room: room.clone(), marker: [3; 32] }]);
        // Off, a save that did not hear refuses; one turning it on goes.
        a.swap_copy(&room, [1; 32], Replaces::Nothing, b"late".to_vec());
        a.swap_copy(&room, [1; 32], Replaces::Off([3; 32]), b"on".to_vec());
        a.swap_copy(&room, [1; 32], Replaces::Copy(sha256(b"late")), b"stale".to_vec());
        assert_eq!(a.heard(), [Heard::CopyOff { room: room.clone() }, Heard::CopyChanged { room: room.clone() }]);
        assert_eq!(hub.copy(&room), Some(b"on".to_vec()));
    }
}
