//! A controllable device's door: the listener and its connections, native only.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use nori_tasks::{Deadline, Tasks};
use nori_time::{Duration, Instant};

use parking_lot::{Mutex, MutexGuard};

use super::{pair_key, query, verified, ROOM};
use crate::wire::{Answer, Body, DeviceState, Event, HostPage, HostRead, HostSource, Member, Outgoing, Room, HOLD_MS};

/// Connections a door serves at once; later ones are closed unread. Held polls from a few controllers and jam guests fit.
const MAX_CONNECTIONS: usize = 32;

/// Bytes of a request's line and headers; a longer head is not a command.
const HEAD_MOST: u64 = 16 << 10;

/// Replies a door keeps for controllers that have not polled them yet.
const KEPT_EVENTS: usize = 64;

/// What a door does with a command that came through it: (the sending device's id, the body).
pub type Handler = Box<dyn Fn(&str, Body) + Send + Sync>;

/// Who may control this device through its door.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// The account's devices, all signing with its proof.
    Account(String),
    /// Devices paired one by one, each signing with its own key: (device id, key). A device showing
    /// this one's code pairs with `invite`.
    Paired { invite: String, keys: Vec<(String, String)> },
}

impl Access {
    /// Whether device `dev` signed `target` as this access admits at `now_ms`.
    fn admits(&self, dev: &str, method: &str, target: &str, body: &[u8], now_ms: i64) -> bool {
        match self {
            Access::Account(secret) => verified(secret, method, target, body, now_ms),
            Access::Paired { keys, .. } => keys.iter().any(|(id, key)| id == dev && verified(key, method, target, body, now_ms)),
        }
    }
}

/// A pairing made or ended at the door, for the device to keep.
#[derive(Debug, Clone, PartialEq)]
pub enum PairChange {
    /// Device `id` paired with this one's code; it signs with `key`.
    Paired { id: String, name: String, kind: crate::wire::DeviceKind, key: String },
    /// Device `id` forgot this one.
    Forgot { id: String },
}

/// What a door does with a [`PairChange`].
pub type Pairs = Box<dyn Fn(PairChange) + Send + Sync>;

/// What a jam's guest asks of its host's provider through the door.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    Read(HostRead),
    /// Where song `id` streams from at most `kbps` (0: as it is); `anew` when the last URL was refused.
    Source { id: String, kbps: u32, anew: bool },
}

/// The host's answer to an [`Ask`].
#[derive(Debug, Clone, PartialEq)]
pub enum Told {
    Page(Box<HostPage>),
    Source(HostSource),
}

/// Why the host did not answer an [`Ask`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unanswered {
    /// A guest may not ask it (a song the jam does not play).
    NotAllowed,
    /// The host's provider could not answer.
    Failed,
}

/// What a door answers a jam guest's [`Ask`] with; called on the asking connection's thread, so it may
/// block.
pub type Asker = Box<dyn Fn(Ask) -> Result<Told, Unanswered> + Send + Sync>;

struct Inside {
    seq: u64,
    me: Member,
    /// Replies by sequence, each to one controller.
    events: VecDeque<(u64, String, Body)>,
    /// The polls held now, by hold number; the next change rings and drops them.
    holds: HashMap<u64, Hold>,
    holds_opened: u64,
}

/// A held poll's bell, with its [`Tasks::waiting`] guard.
type Hold = (Bell, Option<Box<dyn Send>>);

impl Inside {
    /// Wakes every held poll.
    fn ring(&mut self) {
        self.holds.drain().for_each(|(_, hold)| ring_hold(hold));
    }
}

/// Wakes a held poll, its outside work over first: a simulated clock waits for its answer.
fn ring_hold((bell, waiting): Hold) {
    drop(waiting);
    ring(&bell);
}

struct Shared {
    access: Mutex<Access>,
    pairing: Mutex<Vec<Arc<(String, String)>>>,
    pairs: Pairs,
    closed: AtomicBool,
    /// Connections being served, at most [`MAX_CONNECTIONS`].
    live: AtomicUsize,
    inside: Mutex<Inside>,
    handler: Handler,
    jam: Mutex<Option<LanJam>>,
    /// Keeps this device's clock ([`crate::clock::now_us`] but where a test simulates it), the wall
    /// clock requests are signed by, and the deadlines of the door's threads.
    tasks: Arc<dyn Tasks>,
}

impl Shared {
    fn admits(&self, dev: &str, method: &str, target: &str, body: &[u8], poll: bool) -> bool {
        let access = self.access.lock();
        access.admits(dev, method, target, body, self.tasks.unix_ms())
            || poll && matches!(*access, Access::Paired { .. }) && self.pairing.lock().iter().any(|pair| {
                let (id, key) = pair.as_ref();
                id == dev && verified(key, method, target, body, self.tasks.unix_ms())
            })
    }

    /// Whether `target` was signed with `secret` within the signature's window of now.
    fn signed_with(&self, secret: &str, method: &str, target: &str, body: &[u8]) -> bool {
        verified(secret, method, target, body, self.tasks.unix_ms())
    }
}

/// The device whose code was scanned can poll while its pairing response is on the way.
pub struct Pairing {
    shared: Arc<Shared>,
    pair: Arc<(String, String)>,
}

impl Drop for Pairing {
    fn drop(&mut self) {
        self.shared.pairing.lock().retain(|p| !Arc::ptr_eq(p, &self.pair));
        self.shared.inside.lock().ring();
    }
}

struct LanJam {
    invite: String,
    revoked: HashSet<String>,
    members: Vec<(String, Member)>,
    handler: Arc<Handler>,
    changed: Arc<dyn Fn(Vec<Member>) + Send + Sync>,
    asker: Arc<Asker>,
}

/// A controllable device's listener. Its thread blocks in `accept` (no wakeups); each connection gets a
/// thread of its own while it lasts, up to [`MAX_CONNECTIONS`].
pub struct Door {
    port: u16,
    /// Where a connection wakes the accepting thread: the door's own port.
    wake: SocketAddr,
    shared: Arc<Shared>,
}

impl Door {
    /// Listens on every interface, on a port the system picks; stamps time exchanges, checks signatures
    /// and keeps its threads' deadlines on `tasks`' clocks.
    pub fn open(me: Member, access: Access, handler: Handler, pairs: Pairs, tasks: Arc<dyn Tasks>) -> std::io::Result<Door> {
        let listener = TcpListener::bind(("0.0.0.0", 0))?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared { access: Mutex::new(access), pairing: Mutex::default(), pairs, closed: AtomicBool::new(false), live: AtomicUsize::new(0), inside: Mutex::new(Inside { seq: 1, me, events: VecDeque::new(), holds: HashMap::new(), holds_opened: 0 }), handler, jam: Mutex::new(None), tasks });
        let s = shared.clone();
        std::thread::Builder::new().name("nori-door".into()).spawn(move || accept_each(&s, listener.incoming()))?;
        Ok(Door { port, wake: SocketAddr::from((Ipv4Addr::LOCALHOST, port)), shared })
    }

    /// Who may control this device from now on; a jam's credentials stay as they are.
    pub fn set_access(&self, access: Access) {
        *self.shared.access.lock() = access;
        self.change(|_| {});
    }

    pub fn pairing(&self, id: String, key: String) -> Pairing {
        let pair = Arc::new((id, key));
        self.shared.pairing.lock().push(pair.clone());
        Pairing { shared: self.shared.clone(), pair }
    }

    /// Opens a room whose invite and member credentials cannot control paired devices; its members'
    /// asks of the host's provider go to `asker`.
    pub fn open_jam(&self, invite: String, handler: Handler, changed: Box<dyn Fn(Vec<Member>) + Send + Sync>, asker: Asker) {
        *self.shared.jam.lock() = Some(LanJam { invite, revoked: HashSet::new(), members: Vec::new(), handler: Arc::new(handler), changed: Arc::from(changed), asker: Arc::new(asker) });
        self.change(|_| {});
    }

    pub fn close_jam(&self) {
        *self.shared.jam.lock() = None;
        self.change(|_| {});
    }

    pub fn kick(&self, member: &str) {
        let mut jam = self.shared.jam.lock();
        if let Some(jam) = jam.as_mut() {
            let revoked: Vec<_> = jam.members.iter().filter(|(_, m)| m.id == member).map(|(key, _)| key.clone()).collect();
            jam.revoked.extend(revoked);
            jam.members.retain(|(_, m)| m.id != member);
        }
        drop(jam);
        self.change(|_| {});
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    fn change(&self, f: impl FnOnce(&mut Inside)) {
        let mut i = self.shared.inside.lock();
        i.seq += 1;
        f(&mut i);
        i.ring();
    }

    /// This device's state, as polls answer it from now on.
    pub fn publish(&self, state: DeviceState) {
        self.change(|i| i.me.state = Some(state));
    }

    /// Sends `body` to controller `to` with its next poll.
    pub fn reply(&self, to: &str, body: Body) {
        self.change(|i| {
            let seq = i.seq;
            i.events.push_back((seq, to.to_string(), body));
            if i.events.len() > KEPT_EVENTS {
                i.events.pop_front();
            }
        });
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        self.shared.inside.lock().ring();
        // Wakes the accepting thread so it sees the door closed. Whoever closes it (a session ending, on
        // the window's thread) waits no longer than WAKE_WAIT, though a firewall holds the connection.
        let _ = TcpStream::connect_timeout(&self.wake, WAKE_WAIT);
    }
}

/// How long a closing door waits to reach its own port.
const WAKE_WAIT: Duration = Duration::from_secs(1);

/// How long the door waits, on its tasks' clock, after an accept that failed without taking a connection
/// (the process is out of descriptors): accepting again at once would fail the same way.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// Serves each accepted connection on a thread of its own, until the door closes.
fn accept_each(s: &Arc<Shared>, accepted: impl Iterator<Item = std::io::Result<TcpStream>>) {
    use std::io::ErrorKind::{ConnectionAborted, ConnectionReset, Interrupted};
    for conn in accepted {
        if s.closed.load(Ordering::Acquire) {
            break;
        }
        let conn = match conn {
            Ok(conn) => conn,
            // That connection is gone; the next is accepted at once.
            Err(e) if matches!(e.kind(), ConnectionAborted | ConnectionReset | Interrupted) => continue,
            Err(_) => {
                pause(s.tasks.as_ref(), ACCEPT_PAUSE);
                continue;
            }
        };
        // Over the cap, the connection is closed unread.
        let Some(serving) = Serving::of(s) else { continue };
        // A thread that fails to start, or a `serve` that panics, drops `serving` with it.
        let _ = std::thread::Builder::new().name("nori-door-in".into()).spawn(move || serve(&serving.0, conn));
    }
}

/// A connection counted in [`Shared::live`] while it lives.
struct Serving(Arc<Shared>);

impl Serving {
    /// None when [`MAX_CONNECTIONS`] are served already.
    fn of(s: &Arc<Shared>) -> Option<Serving> {
        let serving = Serving(s.clone());
        // Over the cap, the guard dropped takes its count back.
        (s.live.fetch_add(1, Ordering::AcqRel) < MAX_CONNECTIONS).then_some(serving)
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.0.live.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Waits `after` on `tasks`' clock, which no task of theirs holds up.
fn pause(tasks: &dyn Tasks, after: Duration) {
    let (ring, rung) = std::sync::mpsc::sync_channel(1);
    match tasks.deadline(after, Box::new(move || {
        let _ = ring.send(());
    })) {
        Deadline::At(at) => std::thread::sleep(at.saturating_duration_since(Instant::now())),
        Deadline::Simulated(_pending) => drop(rung.recv()),
    }
}

fn serve(s: &Arc<Shared>, conn: TcpStream) {
    // An idle kept-alive connection ends rather than holding its thread.
    let _ = conn.set_read_timeout(Some(Duration::from_millis(HOLD_MS as u64 * 2)));
    let Ok(mut out) = conn.try_clone() else { return };
    let mut reader = BufReader::new(conn);
    while !s.closed.load(Ordering::Acquire) {
        let Some((method, target, body)) = read_request(&mut reader) else { break };
        let received_us = s.tasks.now_us();
        // None: the controller hung up during a held poll.
        let Some((status, json)) = answer(s, &out, &method, &target, &body, received_us) else { break };
        let head = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", json.len());
        if out.write_all(head.as_bytes()).and_then(|_| out.write_all(json.as_bytes())).is_err() {
            break;
        }
    }
    let _ = out.shutdown(Shutdown::Both);
}

/// Method, target and body of the next request on a connection; None at its end or when its head
/// outgrows [`HEAD_MOST`].
fn read_request(r: &mut impl BufRead) -> Option<(String, String, Vec<u8>)> {
    let mut head = (&mut *r).take(HEAD_MOST);
    let mut line = String::new();
    let mut next_line = |line: &mut String| {
        line.clear();
        // A line the budget cut short has no newline.
        head.read_line(line).ok().filter(|_| line.ends_with('\n')).map(|_| ())
    };
    next_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next()?.to_string(), parts.next()?.to_string());
    let mut length = 0usize;
    loop {
        next_line(&mut line)?;
        let h = line.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse().ok()?;
            }
        }
    }
    // A command is small; anything larger is not one.
    if length > 1 << 20 {
        return None;
    }
    let mut body = vec![0; length];
    r.read_exact(&mut body).ok()?;
    Some((method, target, body))
}

/// The answer to a request read at `received_us` (the device's clock) from `conn`; None when the
/// controller hung up while its poll was held.
fn answer(s: &Arc<Shared>, conn: &TcpStream, method: &str, target: &str, body: &[u8], received_us: i64) -> Option<(&'static str, String)> {
    let path = target.split('?').next().unwrap_or_default();
    if path == "/rest/noriRemote.join" {
        let mut jams = s.jam.lock();
        let Some(jam) = jams.as_mut() else { return Some(("401 Unauthorized", "{}".into())) };
        if !s.signed_with(&jam.invite, method, target, body) || jam.members.len() >= 32 {
            return Some(("401 Unauthorized", "{}".into()));
        }
        let Some(nonce) = query(target, "nonce").filter(|nonce| nonce.len() == 64 && nonce.bytes().all(|b| b.is_ascii_hexdigit())) else { return Some(("400 Bad Request", "{}".into())) };
        let secret = super::member_secret(&jam.invite, nonce);
        if jam.revoked.contains(&secret) { return Some(("401 Unauthorized", "{}".into())); }
        if jam.members.iter().any(|(key, _)| key == &secret) { return Some(("200 OK", "{}".into())); }
        let id = super::account_tag("guest", &secret);
        let name = query(target, "name").and_then(crate::decode).unwrap_or_default();
        jam.members.push((secret.clone(), Member { id, name, kind: crate::wire::DeviceKind::Guest, state: None }));
        let changed = jam.changed.clone();
        let members = jam.members.iter().map(|(_, m)| m.clone()).collect();
        drop(jams);
        changed(members);
        return Some(("200 OK", "{}".into()));
    }
    if path == "/rest/noriRemote.pair" && method == "POST" {
        return Some(pair(s, target, body));
    }
    let dev = query(target, "dev");
    let poll = path == "/rest/noriRemote.poll" && method == "GET";
    let owner = dev.is_some_and(|dev| s.admits(dev, method, target, body, poll));
    let guest = if owner { None } else {
        let jam = s.jam.lock();
        let member = jam.as_ref().and_then(|j| j.members.iter().find(|(key, _)| s.signed_with(key, method, target, body))).map(|(_, m)| m.id.clone());
        match member { Some(id) => Some(id), None => return Some(("401 Unauthorized", "{}".into())) }
    };
    let Some(dev) = guest.clone().or_else(|| dev.map(str::to_string)) else { return Some(("400 Bad Request", "{}".into())) };
    match path {
        "/rest/noriRemote.poll" => {
            let since = query(target, "since").and_then(|v| v.parse::<u64>().ok());
            let hold = query(target, "hold") == Some("1");
            let mut i = s.inside.lock();
            if let (Some(since), true) = (since, hold) {
                hold_poll(s, &mut i, conn, since)?;
            }
            // A device forgotten or a revoked membership can wake a held poll.
            if guest.is_none() && !s.admits(&dev, method, target, body, poll) {
                return Some(("401 Unauthorized", "{}".into()));
            }
            let events = i
                .events
                .iter()
                .filter(|(seq, to, _)| since.is_some_and(|since| *seq > since) && *to == dev)
                .map(|(seq, _, body)| Event { seq: *seq, room: if guest.is_some() { "lan-jam".into() } else { ROOM.into() }, from: i.me.id.clone(), body: body.clone() })
                .collect();
            let (room, members) = if guest.is_some() {
                let jam = s.jam.lock();
                let Some(jam) = jam.as_ref() else { return Some(("401 Unauthorized", "{}".into())) };
                if !jam.members.iter().any(|(key, member)| member.id == dev && s.signed_with(key, method, target, body)) {
                    return Some(("401 Unauthorized", "{}".into()));
                }
                ("lan-jam", std::iter::once(i.me.clone()).chain(jam.members.iter().map(|(_, m)| m.clone())).collect())
            } else { (ROOM, vec![i.me.clone()]) };
            let a = Answer { seq: i.seq, you: dev.clone(), rooms: vec![Room { room: room.into(), jam: guest.is_some(), members }], events, along: guest.is_some(), ..Default::default() };
            Some(("200 OK", serde_json::to_string(&a).unwrap_or_default()))
        }
        "/rest/noriRemote.unpair" if guest.is_none() && method == "POST" => {
            let forgot = match &mut *s.access.lock() {
                Access::Paired { keys, .. } => keys.iter().position(|(id, _)| *id == dev).map(|at| keys.remove(at)).is_some(),
                Access::Account(_) => false,
            };
            if forgot {
                (s.pairs)(PairChange::Forgot { id: dev });
            }
            Some(("200 OK", "{}".into()))
        }
        "/rest/noriRemote.leave" if guest.is_some() => {
            let mut jams = s.jam.lock();
            if let Some(jam) = jams.as_mut() {
                jam.members.retain(|(_, m)| m.id != dev);
                let changed = jam.changed.clone();
                let members = jam.members.iter().map(|(_, m)| m.clone()).collect();
                drop(jams);
                changed(members);
            }
            Some(("200 OK", "{}".into()))
        }
        // A time exchange (`crate::clock`), answered at once, stamped as near the socket as this gets.
        "/rest/noriRemote.time" => {
            let Some(t1) = query(target, "t1").and_then(|v| v.parse().ok()) else { return Some(("400 Bad Request", "{}".into())) };
            let times = Body::Clock { t1, t2: received_us, t3: s.tasks.now_us() };
            Some(("200 OK", serde_json::to_string(&times).unwrap_or_default()))
        }
        "/rest/noriRemote.send" if method == "POST" => {
            let Ok(out) = serde_json::from_slice::<Outgoing>(body) else { return Some(("400 Bad Request", "{}".into())) };
            if let Some(b) = out.body {
                if guest.is_some() {
                    let handler = s.jam.lock().as_ref().map(|jam| jam.handler.clone());
                    if let Some(handler) = handler { handler(&dev, b); }
                } else { (s.handler)(&dev, b); }
            }
            let seq = s.inside.lock().seq;
            Some(("200 OK", format!(r#"{{"seq":{seq}}}"#)))
        }
        "/rest/noriRemote.read" if guest.is_some() && method == "POST" => {
            let Ok(read) = serde_json::from_slice::<HostRead>(body) else { return Some(("400 Bad Request", "{}".into())) };
            Some(asked(s, Ask::Read(read)))
        }
        "/rest/noriRemote.source" if guest.is_some() => {
            let Some(id) = query(target, "id").and_then(crate::decode) else { return Some(("400 Bad Request", "{}".into())) };
            let kbps = query(target, "kbps").and_then(|v| v.parse().ok()).unwrap_or(0);
            Some(asked(s, Ask::Source { id, kbps, anew: query(target, "anew") == Some("1") }))
        }
        _ => Some(("404 Not Found", "{}".into())),
    }
}

/// The answer to a device pairing with this one's code: it is signed with the invite and sends itself
/// (a [`Member`]) and a nonce the key is made from; this device answers with itself.
fn pair(s: &Shared, target: &str, body: &[u8]) -> (&'static str, String) {
    let me = Member { state: None, ..s.inside.lock().me.clone() };
    let mut access = s.access.lock();
    let Access::Paired { invite, keys } = &mut *access else { return ("404 Not Found", "{}".into()) };
    if !s.signed_with(invite, "POST", target, body) {
        return ("401 Unauthorized", "{}".into());
    }
    let nonce = query(target, "nonce").filter(|nonce| nonce.len() == 64 && nonce.bytes().all(|b| b.is_ascii_hexdigit()));
    let device = serde_json::from_slice::<Member>(body).ok().filter(|d| !d.id.is_empty() && d.id != me.id);
    let (Some(nonce), Some(device)) = (nonce, device) else { return ("400 Bad Request", "{}".into()) };
    let key = pair_key(invite, nonce);
    keys.retain(|(id, _)| *id != device.id);
    keys.push((device.id.clone(), key.clone()));
    drop(access);
    (s.pairs)(PairChange::Paired { id: device.id, name: device.name, kind: device.kind, key });
    ("200 OK", serde_json::to_string(&me).unwrap_or_default())
}

/// The jam's answer to a guest's `ask`, as the door sends it.
fn asked(s: &Shared, ask: Ask) -> (&'static str, String) {
    let asker = s.jam.lock().as_ref().map(|jam| jam.asker.clone());
    let Some(asker) = asker else { return ("401 Unauthorized", "{}".into()) };
    match asker(ask) {
        Ok(Told::Page(page)) => ("200 OK", serde_json::to_string(&page).unwrap_or_default()),
        Ok(Told::Source(source)) => ("200 OK", serde_json::to_string(&source).unwrap_or_default()),
        Err(Unanswered::NotAllowed) => ("403 Forbidden", "{}".into()),
        Err(Unanswered::Failed) => ("502 Bad Gateway", "{}".into()),
    }
}

/// Holds a poll while the door has nothing past `since`, until it changes, closes, [`HOLD_MS`] pass on
/// its tasks' clock or the controller speaks again; None when it hung up. The hold's thread ends it at
/// its time itself, whatever the tasks' executor is doing.
fn hold_poll(s: &Arc<Shared>, i: &mut MutexGuard<Inside>, conn: &TcpStream, since: u64) -> Option<()> {
    // Checked and held under one lock, so a change or close after this rings the hold.
    if i.seq > since || s.closed.load(Ordering::Acquire) {
        return Some(());
    }
    let Ok((bell, ear)) = alarm() else { return Some(()) };
    let hold = i.holds_opened;
    i.holds_opened += 1;
    i.holds.insert(hold, (bell, s.tasks.waiting()));
    let door = Arc::downgrade(s);
    // A simulated clock rings the hold as a change does.
    let deadline = s.tasks.deadline(Duration::from_millis(HOLD_MS as u64), Box::new(move || {
        let held = door.upgrade().and_then(|s| s.inside.lock().holds.remove(&hold));
        if let Some(held) = held {
            ring_hold(held);
        }
    }));
    let until = match deadline {
        Deadline::At(at) => Some(at),
        Deadline::Simulated(_) => None,
    };
    let mut woke = Woke::Interrupted;
    while woke == Woke::Interrupted {
        woke = MutexGuard::unlocked(i, || wait(conn, &ear, until));
    }
    i.holds.remove(&hold);
    // Cancelled while the door's lock is held, so it cannot ring a later hold.
    drop(deadline);
    (woke != Woke::HungUp).then_some(())
}

/// Why a held poll woke.
#[derive(PartialEq)]
enum Woke {
    /// The door changed or closed, or the hold's time passed: a ring drops the hold's bell, so it is
    /// heard once.
    Rung,
    /// A signal cut the wait short: waited again.
    #[cfg_attr(not(unix), allow(dead_code))]
    Interrupted,
    /// The controller sent more: answered now.
    Spoke,
    HungUp,
}

/// Rings a held poll's ear: a loopback socket that only hears itself, written without blocking (a full
/// buffer has already rung).
type Bell = Arc<UdpSocket>;
type Ear = Arc<UdpSocket>;

fn alarm() -> std::io::Result<(Bell, Ear)> {
    let ear = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    ear.connect(ear.local_addr()?)?;
    ear.set_nonblocking(true)?;
    let ear = Arc::new(ear);
    Ok((ear.clone(), ear))
}

fn ring(bell: &Bell) {
    let _ = bell.send(&[1]);
}

/// Waits until the ear rings, `conn` becomes readable (more sent, or hung up) or `until` passes; with
/// no `until`, only a ring ends the hold's time.
fn wait(conn: &TcpStream, ear: &Ear, until: Option<Instant>) -> Woke {
    // Rounded up, so the hold is not answered a moment before its time.
    let timeout = until.map_or(-1, |until| until.saturating_duration_since(Instant::now()).as_micros().div_ceil(1_000).min(i32::MAX as u128) as i32);
    let (conn_ready, ear_ready) = match readable(conn, ear, timeout) {
        Ok(ready) => ready,
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => return Woke::Interrupted,
        Err(_) => return Woke::HungUp,
    };
    if conn_ready {
        return match conn.peek(&mut [0]) {
            Ok(n) if n > 0 => Woke::Spoke,
            _ => Woke::HungUp,
        };
    }
    if ear_ready {
        while ear.recv(&mut [0; 16]).is_ok() {}
    }
    Woke::Rung
}

/// Which of `conn` and `ear` became readable within `timeout_ms` (-1: no limit); neither when it passed.
#[cfg(unix)]
fn readable(conn: &TcpStream, ear: &UdpSocket, timeout_ms: i32) -> std::io::Result<(bool, bool)> {
    use std::os::fd::AsRawFd;
    let mut fds = [conn.as_raw_fd(), ear.as_raw_fd()].map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
    // SAFETY: `fds` is a valid array of two pollfds for the call's length.
    if unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout_ms) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((fds[0].revents != 0, fds[1].revents != 0))
}

#[cfg(windows)]
fn readable(conn: &TcpStream, ear: &UdpSocket, timeout_ms: i32) -> std::io::Result<(bool, bool)> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{WSAGetLastError, WSAPoll, POLLRDNORM, SOCKET_ERROR, WSAPOLLFD};
    let mut fds = [conn.as_raw_socket(), ear.as_raw_socket()].map(|fd| WSAPOLLFD { fd: fd as usize, events: POLLRDNORM, revents: 0 });
    // SAFETY: `fds` is a valid array of two WSAPOLLFDs for the call's length.
    if unsafe { WSAPoll(fds.as_mut_ptr(), 2, timeout_ms) } == SOCKET_ERROR {
        // SAFETY: reads this thread's last socket error.
        return Err(std::io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
    }
    Ok((fds[0].revents != 0, fds[1].revents != 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::signed;
    use crate::wire::Op;
    use nori_tasks::{Busy, Native};
    use std::io::Read;

    /// The wall clock the tests sign requests by, where their doors' simulated clocks stand.
    const WALL_MS: i64 = 1_700_000_000_000;

    /// A door's clock for a test, standing at [`WALL_MS`] until the test moves it.
    fn clock() -> Arc<Native> {
        Arc::new(Native::simulated("door-test", WALL_MS * 1_000).unwrap())
    }

    /// A test's door: its timers (a hold's end) on a clock that stands still, the test's requests
    /// counted as work the door hears of.
    struct Opened {
        door: Door,
        sim: Arc<Native>,
        _requests: Busy,
    }

    impl std::ops::Deref for Opened {
        type Target = Door;

        fn deref(&self) -> &Door {
            &self.door
        }
    }

    fn opened_with(me: Member, access: Access, handler: Handler, pairs: Pairs) -> Opened {
        let sim = clock();
        let door = Door::open(me, access, handler, pairs, sim.clone()).unwrap();
        Opened { door, _requests: sim.busy(), sim }
    }

    fn opened(me: Member, access: Access, handler: Handler) -> Opened {
        opened_with(me, access, handler, Box::new(|_| {}))
    }

    /// Waits until `ready`, which another thread makes so.
    fn eventually(what: &str, ready: impl Fn() -> bool) {
        let until = std::time::Instant::now() + nori_testdir::STUCK;
        while !ready() {
            assert!(std::time::Instant::now() < until, "{what}");
            std::thread::yield_now();
        }
    }

    /// Waits until `holds` polls are held at `door`.
    fn held(door: &Door, holds: usize) {
        eventually(&format!("{holds} polls reached their holds"), || door.shared.inside.lock().holds.len() >= holds);
    }

    fn request(port: u16, secret: &str, method: &str, path_query: &str, body: &str) -> (u16, String) {
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let target = signed(secret, method, path_query, body.as_bytes(), WALL_MS);
        write!(c, "{method} {target} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut r = BufReader::new(c);
        let mut status = String::new();
        r.read_line(&mut status).unwrap();
        let mut length = 0;
        loop {
            let mut h = String::new();
            r.read_line(&mut h).unwrap();
            if h.trim().is_empty() {
                break;
            }
            if let Some(v) = h.strip_prefix("Content-Length: ") {
                length = v.trim().parse().unwrap();
            }
        }
        let mut b = vec![0; length];
        r.read_exact(&mut b).unwrap();
        (status.split_whitespace().nth(1).unwrap().parse().unwrap(), String::from_utf8(b).unwrap())
    }

    #[test]
    fn a_request_head_past_its_budget_is_refused() {
        let mut huge = b"GET /rest/noriRemote.poll HTTP/1.1\r\nX-Pad: ".to_vec();
        huge.extend(std::iter::repeat_n(b'a', 1 << 20));
        huge.extend_from_slice(b"\r\n\r\n");
        assert!(read_request(&mut std::io::Cursor::new(huge)).is_none());
        let small = b"POST /x?a=b HTTP/1.1\r\nContent-Length: 2\r\n\r\nhi".to_vec();
        assert_eq!(read_request(&mut std::io::Cursor::new(small)), Some(("POST".into(), "/x?a=b".into(), b"hi".to_vec())));
    }

    #[test]
    fn connections_past_the_cap_are_closed_at_once() {
        let door = opened(Member { id: "host".into(), ..Default::default() }, Access::Account("pw".into()), Box::new(|_, _| {}));
        // Every place taken by a poll held until the door changes, each the door's outside work.
        let target = signed("pw", "GET", &format!("/rest/noriRemote.poll?dev=phone&since={}&hold=1", u64::MAX), b"", WALL_MS);
        let polls: Vec<_> = (0..MAX_CONNECTIONS)
            .map(|_| {
                let mut c = TcpStream::connect(("127.0.0.1", door.port())).unwrap();
                write!(c, "GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
                (c, door.sim.busy())
            })
            .collect();
        held(&door, MAX_CONNECTIONS);
        let mut over = TcpStream::connect(("127.0.0.1", door.port())).unwrap();
        over.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        assert_eq!(over.read(&mut [0; 1]).map_err(|e| e.kind()), Ok(0));
        // The holds end before the work they were counted as.
        door.publish(DeviceState::default());
        drop(polls);
    }

    #[test]
    fn held_polls_recheck_access() {
        for guest in [false, true] {
            let door = opened(Member { id: "host".into(), ..Default::default() }, Access::Account("paired-secret".into()), Box::new(|_, _| {}));
            let secret = if guest {
                door.open_jam("invite-secret".into(), Box::new(|_, _| {}), Box::new(|_| {}), Box::new(|_| Err(Unanswered::Failed)));
                let nonce = "a".repeat(64);
                let join = format!("/rest/noriRemote.join?name=Guest&nonce={nonce}");
                assert_eq!(request(door.port(), "invite-secret", "GET", &join, "").0, 200);
                super::super::member_secret("invite-secret", &nonce)
            } else { "paired-secret".into() };
            let (_, body) = request(door.port(), &secret, "GET", "/rest/noriRemote.poll?dev=own", "");
            let first: Answer = serde_json::from_str(&body).unwrap();
            let port = door.port();
            let polled = std::thread::spawn(move || request(port, &secret, "GET", &format!("/rest/noriRemote.poll?dev=own&since={}&hold=1", first.seq), ""));
            held(&door, 1);
            if guest { door.kick(&first.you); } else { door.set_access(Access::Account("new-paired-secret".into())); }
            assert_eq!(polled.join().unwrap().0, 401, "held poll is revoked, guest={guest}");
        }
    }

    /// A door that can't reach its own port to wake its thread still closes at once.
    #[test]
    fn a_door_closes_though_its_wake_never_connects() {
        let mut door = Door::open(Member::default(), Access::Account("pw".into()), Box::new(|_, _| {}), Box::new(|_| {}), clock()).unwrap();
        // TEST-NET-1: nothing answers there.
        door.wake = SocketAddr::from(([192, 0, 2, 1], door.port));
        let (closed, gone) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(door);
            let _ = closed.send(());
        });
        assert_eq!(gone.recv_timeout(WAKE_WAIT * 5), Ok(()));
    }

    #[test]
    fn failing_accepts_wait_and_end_with_the_door() {
        let sim = clock();
        let door = Door::open(Member::default(), Access::Account("pw".into()), Box::new(|_, _| {}), Box::new(|_| {}), sim.clone()).unwrap();
        let shared = door.shared.clone();
        let tries = Arc::new(AtomicUsize::new(0));
        let counted = tries.clone();
        let out_of_files = std::iter::from_fn(move || {
            counted.fetch_add(1, Ordering::Relaxed);
            Some(Err(std::io::Error::other("too many open files")))
        });
        let accepting = std::thread::spawn(move || accept_each(&shared, out_of_files));
        // Each failed accept waits its pause on the door's clock before the next.
        let waiting_after = |accepts: usize| {
            eventually("the accept loop waits", || !sim.waits().is_empty());
            assert_eq!((tries.load(Ordering::Relaxed), sim.waits()), (accepts, vec![ACCEPT_PAUSE]));
        };
        waiting_after(1);
        sim.pass(ACCEPT_PAUSE);
        waiting_after(2);
        drop(door);
        sim.pass(ACCEPT_PAUSE);
        accepting.join().unwrap();
        assert_eq!(tries.load(Ordering::Relaxed), 3, "the door closed: no accept after the pause");
    }

    #[test]
    fn a_held_poll_ends_at_the_next_change() {
        let door = opened(Member { id: "desk".into(), ..Default::default() }, Access::Account("pw".into()), Box::new(|_, _| {}));
        let port = door.port();
        // A cursor past the door's own: no change reaches it.
        let (answered, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || answered.send(request(port, "pw", "GET", &format!("/rest/noriRemote.poll?dev=phone&since={}&hold=1", u64::MAX), "").0));
        held(&door, 1);
        eventually("the hold's end is timed", || !door.sim.waits().is_empty());
        assert_eq!(door.sim.waits(), [Duration::from_millis(HOLD_MS as u64)], "held until the door's clock says");
        door.publish(DeviceState { playing: true, ..Default::default() });
        assert_eq!(answer.recv_timeout(nori_testdir::STUCK), Ok(200), "answered at the change");
        assert!(door.sim.waits().is_empty(), "the hold's timer went with it");
    }

    /// A held poll with no change answers once [`HOLD_MS`] pass on the door's clock, and that clock
    /// waits for the answer: the poll is the door's outside work again until it is answered.
    #[test]
    fn a_held_poll_ends_when_its_time_passes() {
        let sim = clock();
        let door = Door::open(Member { id: "desk".into(), ..Default::default() }, Access::Account("pw".into()), Box::new(|_, _| {}), Box::new(|_| {}), sim.clone()).unwrap();
        let (port, request_work) = (door.port(), sim.busy());
        let (answered, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let status = request(port, "pw", "GET", &format!("/rest/noriRemote.poll?dev=phone&since={}&hold=1", u64::MAX), "").0;
            answered.send(status).unwrap();
            drop(request_work);
        });
        held(&door, 1);
        eventually("the hold's end is timed", || !sim.waits().is_empty());
        sim.pass(Duration::from_millis(HOLD_MS as u64));
        assert_eq!(answer.try_recv(), Ok(200), "answered before the clock settled");
    }

    /// A held poll ends at its time while a task blocks the door's executor: the hold's thread keeps its
    /// own time.
    #[test]
    fn a_held_poll_ends_at_its_time_while_the_executor_is_blocked() {
        let door = opened(Member { id: "desk".into(), ..Default::default() }, Access::Account("pw".into()), Box::new(|_, _| {}));
        let (started, blocking) = std::sync::mpsc::channel();
        let (unblock, blocked) = std::sync::mpsc::channel::<()>();
        door.sim.spawn(Box::pin(async move {
            started.send(()).unwrap();
            let _ = blocked.recv();
        }));
        blocking.recv_timeout(nori_testdir::STUCK).unwrap();
        let port = door.port();
        let (answered, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || answered.send(request(port, "pw", "GET", &format!("/rest/noriRemote.poll?dev=phone&since={}&hold=1", u64::MAX), "").0));
        held(&door, 1);
        eventually("the hold's end is timed", || !door.sim.waits().is_empty());
        assert_eq!(door.sim.waits(), [Duration::from_millis(HOLD_MS as u64)]);
        assert!(door.sim.advance());
        assert_eq!(answer.recv_timeout(nori_testdir::STUCK), Ok(200), "answered at its time");
        unblock.send(()).unwrap();
    }

    /// A connection whose serving panics gives its place back: the cap's places are not used up.
    #[test]
    fn a_connection_that_panics_gives_its_place_back() {
        let door = opened(Member { id: "desk".into(), ..Default::default() }, Access::Account("pw".into()), Box::new(|_, _| panic!("the handler fails")));
        let send = serde_json::to_string(&Outgoing { body: Some(Body::Command { id: 1, op: Box::new(Op::Pause) }), ..Default::default() }).unwrap();
        let target = signed("pw", "POST", "/rest/noriRemote.send?dev=phone", send.as_bytes(), WALL_MS);
        for _ in 0..MAX_CONNECTIONS {
            let mut c = TcpStream::connect(("127.0.0.1", door.port())).unwrap();
            write!(c, "POST {target} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{send}", send.len()).unwrap();
            c.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
            let mut rest = Vec::new();
            assert_eq!(c.read_to_end(&mut rest).map_err(|e| e.kind()), Ok(0), "closed unanswered");
        }
        eventually("every place is given back", || door.shared.live.load(Ordering::Acquire) == 0);
        assert_eq!(request(door.port(), "pw", "GET", "/rest/noriRemote.poll?dev=phone", "").0, 200);
    }

    #[test]
    fn jam_credentials_are_scoped_and_revoked() {
        let device_commands = Arc::new(Mutex::new(Vec::new()));
        let jam_commands = Arc::new(Mutex::new(Vec::new()));
        let members = Arc::new(Mutex::new(Vec::new()));
        let got = device_commands.clone();
        let door = opened(Member { id: "host".into(), ..Default::default() }, Access::Account("paired-secret".into()), Box::new(move |from, body| got.lock().push((from.to_owned(), body))));
        let got = jam_commands.clone();
        let listed = members.clone();
        door.open_jam("invite-secret".into(), Box::new(move |from, body| got.lock().push((from.to_owned(), body))), Box::new(move |m| *listed.lock() = m), Box::new(|_| Err(Unanswered::Failed)));
        let nonce = "a".repeat(64);
        let join = format!("/rest/noriRemote.join?name=Guest&nonce={nonce}");
        assert_eq!(request(door.port(), "wrong", "GET", &join, "").0, 401);
        let (status, body) = request(door.port(), "invite-secret", "GET", &join, "");
        assert_eq!(status, 200);
        let secret = super::super::member_secret("invite-secret", &nonce);
        assert!(!body.contains(&secret), "member credentials are derived, never sent");
        assert_eq!(request(door.port(), "invite-secret", "GET", "/rest/noriRemote.poll?dev=pretender", "").0, 401, "invite cannot control devices or poll");
        let (_, body) = request(door.port(), &secret, "GET", "/rest/noriRemote.poll?dev=host", "");
        let answer: Answer = serde_json::from_str(&body).unwrap();
        assert!(answer.rooms[0].jam && answer.along);
        assert_ne!(answer.you, "host", "identity comes from the credential");
        assert_eq!(members.lock().len(), 1);
        let command = serde_json::to_string(&Outgoing { body: Some(Body::Command { id: 1, op: Box::new(Op::Pause) }), ..Default::default() }).unwrap();
        assert_eq!(request(door.port(), &secret, "POST", "/rest/noriRemote.send?dev=host", &command).0, 200);
        assert!(device_commands.lock().is_empty(), "guests only reach the jam permission boundary");
        assert_eq!(jam_commands.lock()[0].0, answer.you);
        door.set_access(Access::Account("new-paired-secret".into()));
        assert_eq!(request(door.port(), "paired-secret", "GET", "/rest/noriRemote.poll?dev=own", "").0, 401);
        assert_eq!(request(door.port(), &secret, "GET", "/rest/noriRemote.poll?dev=guest", "").0, 200, "pair rotation preserves the separate jam");
        door.kick(&answer.you);
        assert_eq!(request(door.port(), &secret, "GET", "/rest/noriRemote.poll?dev=guest", "").0, 401);
        assert_eq!(request(door.port(), "invite-secret", "GET", &join, "").0, 401, "replaying the join cannot revive a revoked member");
        door.close_jam();
        assert_eq!(request(door.port(), &secret, "GET", "/rest/noriRemote.poll?dev=guest", "").0, 401);
        assert_eq!(request(door.port(), "invite-secret", "GET", &join, "").0, 401);
        assert_eq!(request(door.port(), "new-paired-secret", "GET", "/rest/noriRemote.poll?dev=own", "").0, 200);
    }

    #[test]
    fn only_jam_members_ask_the_hosts_provider() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = asked.clone();
        let door = opened(Member { id: "host".into(), ..Default::default() }, Access::Account("paired-secret".into()), Box::new(|_, _| {}));
        let source = HostSource { url: "https://cdn.example/a".into(), parts: Some(crate::wire::SourceParts { len: 9, most: 4 }) };
        let told = source.clone();
        door.open_jam("invite-secret".into(), Box::new(|_, _| {}), Box::new(|_| {}), Box::new(move |ask| {
            heard.lock().push(ask.clone());
            match ask {
                Ask::Read(_) => Ok(Told::Page(Box::new(HostPage::Song { song: None }))),
                Ask::Source { id, .. } if id == "a b" => Ok(Told::Source(told.clone())),
                Ask::Source { .. } => Err(Unanswered::NotAllowed),
            }
        }));
        let port = door.port();
        let nonce = "b".repeat(64);
        assert_eq!(request(port, "invite-secret", "GET", &format!("/rest/noriRemote.join?name=Guest&nonce={nonce}"), "").0, 200);
        let member = super::super::member_secret("invite-secret", &nonce);
        let read = serde_json::to_string(&HostRead::Song { id: "s".into() }).unwrap();
        let of = |id: &str| super::super::target("noriRemote.source", &[("id".into(), id.into()), ("kbps".into(), "160".into())]);
        for outsider in ["invite-secret", "paired-secret", "wrong"] {
            assert_ne!(request(port, outsider, "POST", "/rest/noriRemote.read?dev=host", &read).0, 200, "{outsider} reads");
            assert_ne!(request(port, outsider, "GET", &format!("{}&dev=host", of("a b")), "").0, 200, "{outsider} asks for a source");
        }
        assert!(asked.lock().is_empty(), "only members reach the host's provider");
        let (status, page) = request(port, &member, "POST", "/rest/noriRemote.read", &read);
        assert_eq!((status, serde_json::from_str::<HostPage>(&page).unwrap()), (200, HostPage::Song { song: None }));
        let (status, got) = request(port, &member, "GET", &of("a b"), "");
        assert_eq!((status, serde_json::from_str::<HostSource>(&got).unwrap()), (200, source));
        assert_eq!(request(port, &member, "GET", &of("elsewhere"), "").0, 403, "the host's refusal");
        assert_eq!(asked.lock()[..2], [Ask::Read(HostRead::Song { id: "s".into() }), Ask::Source { id: "a b".into(), kbps: 160, anew: false }]);
        door.close_jam();
        assert_eq!(request(port, &member, "POST", "/rest/noriRemote.read", &read).0, 401, "the jam is over");
    }

    #[test]
    fn a_pending_pair_can_only_poll() {
        let access = Access::Paired { invite: "invite".into(), keys: Vec::new() };
        let door = opened(Member::default(), access, Box::new(|_, _| panic!("a command got through")));
        let key = "pair-key";
        let poll = |dev| request(door.port(), key, "GET", &format!("/rest/noriRemote.poll?dev={dev}"), "").0;
        let pairing = door.pairing("phone".into(), key.into());
        assert_eq!((poll("phone"), poll("tablet")), (200, 401));
        assert_eq!(request(door.port(), key, "POST", "/rest/noriRemote.send?dev=phone", "{}").0, 401);
        drop(pairing);
        assert_eq!(poll("phone"), 401);
    }

    #[test]
    fn a_code_pairs_each_device_with_its_own_key() {
        let changes = Arc::new(Mutex::new(Vec::new()));
        let heard = changes.clone();
        let invite = "c".repeat(64);
        let me = Member { id: "desk".into(), name: "Desk".into(), state: Some(DeviceState::default()), ..Default::default() };
        let door = opened_with(me, Access::Paired { invite: invite.clone(), keys: Vec::new() }, Box::new(|_, _| {}), Box::new(move |c| heard.lock().push(c)));
        let port = door.port();
        let paired = |id: &str, nonce: &str| {
            let device = Member { id: id.into(), name: id.to_uppercase(), kind: crate::wire::DeviceKind::Phone, state: None };
            let (status, answer) = request(port, &invite, "POST", &format!("/rest/noriRemote.pair?nonce={nonce}"), &serde_json::to_string(&device).unwrap());
            assert_eq!(status, 200, "{id} pairs");
            let key = pair_key(&invite, nonce);
            assert!(!answer.contains(&key), "the key is made on both devices, never sent");
            assert_eq!(serde_json::from_str::<Member>(&answer).unwrap(), Member { id: "desk".into(), name: "Desk".into(), ..Default::default() });
            assert_eq!(changes.lock().last(), Some(&PairChange::Paired { id: device.id, name: device.name, kind: device.kind, key: key.clone() }));
            key
        };
        let nonce = "1".repeat(64);
        let phone = Member { id: "phone".into(), ..Default::default() };
        assert_eq!(request(port, "wrong", "POST", &format!("/rest/noriRemote.pair?nonce={nonce}"), &serde_json::to_string(&phone).unwrap()).0, 401, "only with the code");
        assert_eq!(request(port, &invite, "POST", "/rest/noriRemote.pair?nonce=short", &serde_json::to_string(&phone).unwrap()).0, 400);
        let phone = paired("phone", &nonce);
        let tablet = paired("tablet", &"2".repeat(64));
        let poll = |key: &str, dev: &str| request(port, key, "GET", &format!("/rest/noriRemote.poll?dev={dev}"), "").0;
        assert_eq!((poll(&phone, "phone"), poll(&tablet, "tablet")), (200, 200));
        assert_eq!(poll(&phone, "tablet"), 401, "a key is its own device's");
        assert_eq!(poll(&invite, "phone"), 401, "the code itself controls nothing");
        assert_eq!(request(port, &phone, "POST", "/rest/noriRemote.unpair?dev=phone", "").0, 200);
        assert_eq!(changes.lock().last(), Some(&PairChange::Forgot { id: "phone".into() }));
        assert_eq!((poll(&phone, "phone"), poll(&tablet, "tablet")), (401, 200), "only the device that forgot this one is gone");
        door.set_access(Access::Paired { invite: invite.clone(), keys: Vec::new() });
        assert_eq!(poll(&tablet, "tablet"), 401, "forgotten here");
        door.set_access(Access::Account("pw".into()));
        let device = serde_json::to_string(&Member { id: "other".into(), ..Default::default() }).unwrap();
        assert_eq!(request(port, &invite, "POST", &format!("/rest/noriRemote.pair?nonce={nonce}"), &device).0, 404, "an account's devices do not pair");
    }

    #[test]
    fn a_door_takes_commands_and_answers_polls() {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let me = Member { id: "desk".into(), name: "Desk".into(), ..Default::default() };
        let door = opened(me, Access::Account("pw".into()), Box::new(move |from, body| g.lock().push((from.to_string(), body))));
        door.publish(DeviceState { playing: true, rev: 3, ..Default::default() });
        door.reply("tablet", Body::Ack { id: 9, refusal: None });

        let send = serde_json::to_string(&Outgoing { body: Some(Body::Command { id: 1, op: Box::new(Op::Pause) }), ..Default::default() }).unwrap();
        assert_eq!(request(door.port(), "wrong", "POST", "/rest/noriRemote.send?dev=phone", &send).0, 401);
        assert!(got.lock().is_empty());
        assert_eq!(request(door.port(), "pw", "POST", "/rest/noriRemote.send?dev=phone", &send).0, 200);
        assert_eq!(*got.lock(), [("phone".to_string(), Body::Command { id: 1, op: Box::new(Op::Pause) })]);

        let (_, first) = request(door.port(), "pw", "GET", "/rest/noriRemote.poll?dev=phone", "");
        let first: Answer = serde_json::from_str(&first).unwrap();
        assert_eq!(first.rooms[0].members[0].state.as_ref().map(|s| s.rev), Some(3));

        // A held poll comes back with the reply as soon as there is one.
        let port = door.port();
        let since = first.seq;
        let polled = std::thread::spawn(move || request(port, "pw", "GET", &format!("/rest/noriRemote.poll?dev=phone&since={since}&hold=1"), "").1);
        held(&door, 1);
        door.reply("phone", Body::Ack { id: 1, refusal: None });
        let a: Answer = serde_json::from_str(&polled.join().unwrap()).unwrap();
        let bodies: Vec<&Body> = a.events.iter().map(|e| &e.body).collect();
        assert_eq!(bodies, [&Body::Ack { id: 1, refusal: None }], "only its own replies");

        // A controller hanging up ends its held poll at once: the door closes its end without answering.
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let target = signed("pw", "GET", &format!("/rest/noriRemote.poll?dev=phone&since={}&hold=1", a.seq), b"", WALL_MS);
        write!(c, "GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        held(&door, 1);
        c.shutdown(Shutdown::Write).unwrap();
        c.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        let mut rest = Vec::new();
        assert_eq!(c.read_to_end(&mut rest).map_err(|e| e.kind()), Ok(0), "closed unanswered, before the hold's end");

        // A time exchange is stamped on the door's clock.
        let (status, times) = request(door.port(), "pw", "GET", "/rest/noriRemote.time?dev=phone&t1=17", "");
        let now = door.sim.now_us();
        assert_eq!((status, serde_json::from_str::<Body>(&times).unwrap()), (200, Body::Clock { t1: 17, t2: now, t3: now }));
    }
}
