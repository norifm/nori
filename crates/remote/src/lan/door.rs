//! A controllable device's door: the listener and its connections, native only.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use nori_tasks::{Deadline, Tasks};
use nori_time::{Duration, Instant};

use parking_lot::{Mutex, MutexGuard};

use super::{pack_frames, query, read_body, unpack_frames, verified, ROOM};
use crate::wire::{Answer, Body, DeviceState, Event, HostPage, HostRead, HostSource, Member, Outgoing, Room, HOLD_MS};

/// Connections a door serves at once; later ones are closed unread. Held polls from a few controllers and jam guests fit.
const MAX_CONNECTIONS: usize = 32;

/// Bytes of a request's line and headers; a longer head is not a command.
const HEAD_MOST: u64 = 16 << 10;

/// Replies a door keeps for controllers that have not polled them yet.
const KEPT_EVENTS: usize = 64;

/// What a door does with a command that came through it: (the sending device's id, the body, when it was
/// said by that device's wall clock). It may have waited at the door of an app that was frozen.
pub type Handler = Box<dyn Fn(&str, Body, i64) + Send + Sync>;

/// What a door does with profile sync's sealed messages from one of my devices: what to answer.
pub type Carry = Box<dyn Fn(Vec<Vec<u8>>) -> Vec<Vec<u8>> + Send + Sync>;

/// What a jam's guest asks of its host's provider through the door.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    Read(HostRead),
    /// Where song `id` streams from at most `kbps` (0: as it is); `anew` when the last URL was refused.
    Source { id: String, kbps: u32, anew: bool },
    /// Song `id`'s bytes from `from`, to `to` (inclusive) or its end, served by the host's device.
    Audio { id: String, from: u64, to: Option<u64> },
}

/// The host's answer to an [`Ask`].
#[derive(Debug, Clone, PartialEq)]
pub enum Told {
    Page(Box<HostPage>),
    Source(HostSource),
    Audio(Audio),
}

use super::Audio;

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
    /// My devices holding a poll here now, with how many each holds.
    holding: HashMap<String, usize>,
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

type Library = dyn Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync;

struct Shared {
    /// What my devices with the profile open sign with: the key the group gives it.
    secret: Mutex<String>,
    closed: AtomicBool,
    /// Connections being served, at most [`MAX_CONNECTIONS`].
    live: AtomicUsize,
    inside: Mutex<Inside>,
    handler: Handler,
    carry: Mutex<Option<Arc<Carry>>>,
    /// See [`Door::asked_first`].
    fresh: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    library: Mutex<Option<Arc<Library>>>,
    /// The keys a library read may be signed with besides `secret`.
    readers: Mutex<Vec<String>>,
    jam: Mutex<Option<LanJam>>,
    /// Keeps this device's clock ([`crate::clock::now_us`] but where a test simulates it), the wall
    /// clock requests are signed by, and the deadlines of the door's threads.
    tasks: Arc<dyn Tasks>,
}

impl Shared {
    /// Whether `target` was signed with `secret` within the signature's window of now.
    fn signed_with(&self, secret: &str, method: &str, target: &str, body: &[u8]) -> bool {
        self.signed_by(self.tasks.unix_ms(), secret, method, target, body)
    }

    /// [`Shared::signed_with`] for a request that arrived at `came_ms`: one held since is no older for it.
    fn signed_by(&self, came_ms: i64, secret: &str, method: &str, target: &str, body: &[u8]) -> bool {
        verified(secret, method, target, body, came_ms)
    }
}

struct LanJam {
    /// A LAN jam's invite; a sync-server jam's door secret, which only the host holds.
    invite: String,
    revoked: HashSet<String>,
    members: Vec<(String, Member)>,
    /// The members waiting to be let in: they see only that they wait, and ask nothing.
    outside: HashSet<String>,
    /// A signed join is not admission. The host must finish applying its admission policy first.
    joining: HashSet<String>,
    handler: Arc<Handler>,
    changed: Arc<dyn Fn(Vec<Member>) + Send + Sync>,
    asker: Arc<Asker>,
    /// A sync-server jam's: who is in it is the room's, so a guest joins as its member id there, while
    /// this says that id is in the jam. None in a LAN jam, whose door names its members.
    admits: Option<Arc<Admits>>,
}

/// Whether a sync-server jam's member, by its id in the room, may join its host's door.
pub type Admits = dyn Fn(&str) -> bool + Send + Sync;

/// A controllable device's listener. Its thread blocks in `accept` (no wakeups); each connection gets a
/// thread of its own while it lasts, up to [`MAX_CONNECTIONS`].
pub struct Door {
    port: u16,
    /// Where a connection wakes the accepting thread: the door's own port.
    wake: SocketAddr,
    shared: Arc<Shared>,
}

impl Door {
    /// Listens on every interface, on a port the system picks, admitting the devices that sign with
    /// `secret`; stamps time exchanges, checks signatures and keeps its threads' deadlines on `tasks'`
    /// clocks.
    pub fn open(me: Member, secret: String, handler: Handler, tasks: Arc<dyn Tasks>) -> std::io::Result<Door> {
        let listener = TcpListener::bind(("0.0.0.0", 0))?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared { secret: Mutex::new(secret), closed: AtomicBool::new(false), live: AtomicUsize::new(0), inside: Mutex::new(Inside { seq: 1, me, events: VecDeque::new(), holds: HashMap::new(), holds_opened: 0, holding: HashMap::new() }), handler, carry: Mutex::new(None), fresh: Mutex::new(None), library: Mutex::new(None), readers: Mutex::default(), jam: Mutex::new(None), tasks });
        let s = shared.clone();
        std::thread::Builder::new().name("nori-door".into()).spawn(move || accept_each(&s, listener.incoming()))?;
        Ok(Door { port, wake: SocketAddr::from((Ipv4Addr::LOCALHOST, port)), shared })
    }

    /// The key that may control this device from now on; a jam's credentials stay as they are.
    pub fn set_secret(&self, secret: String) {
        *self.shared.secret.lock() = secret;
        self.change(|_| {});
    }

    /// Opens a room whose invite and member credentials cannot control paired devices; its members'
    /// asks of the host's provider go to `asker`.
    pub fn open_jam(&self, invite: String, handler: Handler, changed: Box<dyn Fn(Vec<Member>) + Send + Sync>, asker: Asker) {
        *self.shared.jam.lock() = Some(LanJam { invite, revoked: HashSet::new(), members: Vec::new(), outside: HashSet::new(), joining: HashSet::new(), handler: Arc::new(handler), changed: Arc::from(changed), asker: Arc::new(asker), admits: None });
        self.change(|_| {});
    }

    /// Opens the door to a sync-server jam's guests on this network, who only ask through it: each joins
    /// as its id in the jam's room, signed with that id's [`Door::guest_key`], while `admits` it, so
    /// [`Door::kick`] by that id shuts it out.
    pub fn open_room_jam(&self, secret: String, admits: Box<Admits>, changed: Box<dyn Fn(Vec<Member>) + Send + Sync>, asker: Asker) {
        *self.shared.jam.lock() = Some(LanJam { invite: secret, revoked: HashSet::new(), members: Vec::new(), outside: HashSet::new(), joining: HashSet::new(), handler: Arc::new(Box::new(|_, _, _| {})), changed: Arc::from(changed), asker: Arc::new(asker), admits: Some(Arc::from(admits)) });
        self.change(|_| {});
    }

    /// What the sync-server jam's guest `member` joins with, for the host to tell that guest alone; None
    /// without such a jam.
    pub fn guest_key(&self, member: &str) -> Option<String> {
        self.shared.jam.lock().as_ref().filter(|j| j.admits.is_some()).map(|j| super::door_key(&j.invite, member))
    }

    pub fn close_jam(&self) {
        *self.shared.jam.lock() = None;
        self.change(|_| {});
    }

    pub fn kick(&self, member: &str) {
        let mut jam = self.shared.jam.lock();
        if let Some(jam) = jam.as_mut() {
            // Admission runs unlocked. A guest can be removed before its first key is registered.
            jam.revoked.insert(member.to_string());
            jam.members.retain(|(_, m)| m.id != member);
        }
        drop(jam);
        self.change(|_| {});
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// A read-only local library. Unlike Jam requests this requires the paired profile's key.
    pub fn library(&self, read: impl Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync + 'static) {
        *self.shared.library.lock() = Some(Arc::new(read));
    }

    /// The keys that may read the library besides the one that controls this device: those of its other
    /// profiles.
    pub fn library_readers(&self, secrets: Vec<String>) {
        *self.shared.readers.lock() = secrets;
    }

    /// Where profile sync's messages from my devices go; None refuses them.
    pub fn carry(&self, carry: Option<Carry>) {
        *self.shared.carry.lock() = carry.map(Arc::new);
    }

    /// My devices holding a poll at this door now: what this device says next reaches them through it,
    /// as the poll answers with it. A device between two polls asks with what it last heard, so it
    /// misses nothing.
    pub fn polling(&self) -> Vec<String> {
        self.shared.inside.lock().holding.keys().cloned().collect()
    }

    fn change(&self, f: impl FnOnce(&mut Inside)) {
        let mut i = self.shared.inside.lock();
        i.seq += 1;
        f(&mut i);
        i.ring();
    }

    /// Called before one of my devices' polls is answered, with no lock held: a state nobody read is only
    /// made once somebody asks.
    pub fn asked_first(&self, fresh: impl Fn() + Send + Sync + 'static) {
        *self.shared.fresh.lock() = Some(Arc::new(fresh));
    }

    /// Wake controllers that can only hear this device through their polls.
    pub fn rename(&self, name: String) {
        let mut i = self.shared.inside.lock();
        if i.me.name != name {
            i.me.name = name;
            i.seq += 1;
            i.ring();
        }
    }

    /// This device's state, as polls answer it from now on.
    pub fn publish(&self, state: DeviceState) {
        self.change(|i| i.me.state = Some(state));
    }

    /// The jam's members waiting to be let in, by id.
    pub fn jam_outside(&self, members: HashSet<String>) {
        if let Some(jam) = self.shared.jam.lock().as_mut() {
            jam.outside = members;
        }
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
        wake(&self.wake);
    }
}

/// How long a closing door waits to reach its own port.
const WAKE_WAIT: Duration = Duration::from_secs(1);
/// The tries it makes in that time. On macOS a connection to the computer itself now and then takes a whole
/// second, as if its first packet was lost, while another try gets through at once.
const WAKE_TRIES: u32 = 4;

/// Connects to a closed door's own port, `at`, so its accepting thread sees it closed.
pub(super) fn wake(at: &SocketAddr) {
    let _ = (0..WAKE_TRIES).any(|_| TcpStream::connect_timeout(at, WAKE_WAIT / WAKE_TRIES).is_ok());
}

/// How long the door waits, on its tasks' clock, after an accept that failed without taking a connection
/// (the process is out of descriptors): accepting again at once would fail the same way.
pub(super) const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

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
        let Some((method, target, body, range)) = read_request(&mut reader) else { break };
        let path = target.split('?').next().unwrap_or_default();
        if path == "/rest/noriRemote.library" {
            let handler = s.library.lock().clone();
            let reads = || s.signed_with(&s.secret.lock(), &method, &target, &body) || s.readers.lock().iter().any(|k| s.signed_with(k, &method, &target, &body));
            let reply = handler.filter(|_| method == "POST" && body.len() <= super::LIBRARY_REQUEST_MAX && reads())
                .and_then(|read| read(&body))
                .filter(|_| !s.closed.load(Ordering::Acquire) && reads());
            let (status, bytes) = reply.map_or(FORBIDDEN, |b| ("200 OK", b));
            let head = format!("HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\nContent-Length: {}\r\n\r\n", bytes.len());
            if out.write_all(head.as_bytes()).and_then(|_| out.write_all(&bytes)).is_err() {
                break;
            }
            continue;
        }
        if path == "/rest/noriRemote.audio" {
            if audio(s, &method, &target, range, &mut out).is_err() {
                break;
            }
            continue;
        }
        let received_us = s.tasks.now_us();
        // None: the controller hung up during a held poll.
        let Some((status, bytes)) = answer(s, &out, &method, &target, &body, received_us) else { break };
        let kind = if path == "/rest/noriRemote.join" { "application/octet-stream" } else { "application/msgpack" };
        let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n", bytes.len());
        if out.write_all(head.as_bytes()).and_then(|_| out.write_all(&bytes)).is_err() {
            break;
        }
    }
    let _ = out.shutdown(Shutdown::Both);
}

/// The bytes a request's `Range` asks for: its first, and its last if said.
type Range = (u64, Option<u64>);

/// Method, target, body and the `Range` asked of the next request on a connection; None at its end or
/// when its head outgrows [`HEAD_MOST`].
pub(super) fn read_request(r: &mut impl BufRead) -> Option<(String, String, Vec<u8>, Option<Range>)> {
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
    let mut range = None;
    loop {
        next_line(&mut line)?;
        let h = line.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse().ok()?;
            } else if k.eq_ignore_ascii_case("range") {
                range = v.trim().strip_prefix("bytes=").and_then(|r| r.split_once('-')).and_then(|(from, to)| Some((from.parse().ok()?, to.parse().ok())));
            }
        }
    }
    // A command is small; anything larger is not one.
    if length > 1 << 20 {
        return None;
    }
    let mut body = vec![0; length];
    r.read_exact(&mut body).ok()?;
    Some((method, target, body, range))
}

/// The jam member whose key signed a request, by id.
fn member(s: &Shared, method: &str, target: &str, body: &[u8]) -> Option<String> {
    let jam = s.jam.lock();
    let jam = jam.as_ref()?;
    jam.members.iter().find(|(key, _)| !jam.joining.contains(key) && s.signed_with(key, method, target, body)).map(|(_, m)| m.id.clone())
}

/// One bounded read from the host, including the guest check for each part.
fn audio_part(s: &Shared, came_ms: i64, method: &str, target: &str, from: u64, to: Option<u64>) -> Result<Audio, &'static str> {
    let asker = {
        let jam = s.jam.lock();
        let jam = jam.as_ref().ok_or("401 Unauthorized")?;
        // A slow stream can outlive its signature. Check membership on each part
        // using the time this one request arrived.
        let (_, member) = jam.members.iter().find(|(key, _)| {
            !jam.joining.contains(key) && s.signed_by(came_ms, key, method, target, b"")
        }).ok_or("401 Unauthorized")?;
        if jam.outside.contains(&member.id) {
            return Err("403 Forbidden");
        }
        jam.asker.clone()
    };
    let id = query(target, "id").and_then(crate::decode).ok_or("403 Forbidden")?;
    match asker(Ask::Audio { id, from, to }) {
        Ok(Told::Audio(a)) => Ok(a),
        Err(Unanswered::NotAllowed) => Err("403 Forbidden"),
        _ => Err("502 Bad Gateway"),
    }
}

/// A guest without a song size opens one stream. The host still reads in parts, but the
/// first part's Content-Range can tell us how much to send before closing the body.
fn audio(s: &Shared, method: &str, target: &str, range: Option<Range>, out: &mut impl Write) -> std::io::Result<()> {
    let (from, to) = range.unwrap_or((0, None));
    let came_ms = s.tasks.unix_ms();
    let mut a = match audio_part(s, came_ms, method, target, from, to) {
        Ok(a) => a,
        Err(status) => return write!(out, "HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n"),
    };
    let mut at = a.start;
    let first_end = at.checked_add(a.bytes.len() as u64).ok_or_else(|| std::io::Error::other("invalid audio range"))?;
    let limit = match (method, to, a.total) {
        ("GET", None, Some(total)) if at == from && total > first_end => total,
        _ => first_end,
    };
    let end = limit.saturating_sub(1);
    let total = a.total.map_or_else(|| "*".to_string(), |t| t.to_string());
    let status = match range {
        Some(_) => format!("206 Partial Content\r\nContent-Range: bytes {}-{end}/{total}", a.start),
        None => "200 OK".to_string(),
    };
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: {}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n\r\n", a.content_type, limit - at);
    out.write_all(head.as_bytes())?;
    loop {
        out.write_all(&a.bytes)?;
        at += a.bytes.len() as u64;
        if at == limit {
            return Ok(());
        }
        // Once the headers are sent, close on failure so the guest can resume a short body.
        if a.bytes.is_empty() || s.closed.load(Ordering::Acquire) {
            return Err(std::io::Error::other("audio stream stopped"));
        }
        drop(a);
        a = audio_part(s, came_ms, method, target, at, Some(end)).map_err(std::io::Error::other)?;
        if a.start != at || a.total.is_some_and(|n| n != limit) || a.bytes.len() as u64 > limit - at {
            return Err(std::io::Error::other("audio range changed"));
        }
    }
}

type Reply = (&'static str, Vec<u8>);
const BAD_REQUEST: Reply = ("400 Bad Request", Vec::new());
const UNAUTHORIZED: Reply = ("401 Unauthorized", Vec::new());
const FORBIDDEN: Reply = ("403 Forbidden", Vec::new());

fn encoded(body: Result<Vec<u8>, rmp_serde::encode::Error>) -> Reply {
    match body {
        Ok(bytes) => ("200 OK", bytes),
        Err(_) => ("500 Internal Server Error", Vec::new()),
    }
}

/// The answer to a request read at `received_us` (the device's clock) from `conn`; None when the
/// controller hung up while its poll was held.
fn answer(s: &Arc<Shared>, conn: &TcpStream, method: &str, target: &str, body: &[u8], received_us: i64) -> Option<Reply> {
    let path = target.split('?').next().unwrap_or_default();
    if path == "/rest/noriRemote.join" {
        let mut jams = s.jam.lock();
        let Some(jam) = jams.as_mut() else { return Some(UNAUTHORIZED) };
        // A sync-server jam's guest joins as its id in the room, with the key only it was told.
        let member = match jam.admits {
            Some(_) => match query(target, "member").and_then(crate::decode) {
                Some(id) => Some(id),
                None => return Some(BAD_REQUEST),
            },
            None => None,
        };
        let joins_with = |jam: &LanJam| member.as_ref().map_or_else(|| jam.invite.clone(), |id| super::door_key(&jam.invite, id));
        if !s.signed_with(&joins_with(jam), method, target, body) {
            return Some(UNAUTHORIZED);
        }
        let Some(nonce) = query(target, "nonce").filter(|nonce| nonce.len() == 64 && nonce.bytes().all(|b| b.is_ascii_hexdigit())) else { return Some(BAD_REQUEST) };
        let secret = super::member_secret(&joins_with(jam), nonce);
        let reply = if member.is_some() { super::join_reply(&secret, target).into_bytes() } else { Vec::new() };
        if jam.members.iter().any(|(key, _)| key == &secret) { return Some(("200 OK", reply)); }
        let id = match (jam.admits.clone(), member.clone()) {
            (Some(admits), Some(id)) => {
                // Asked unlocked: the host holds its own lock while it tells the door.
                drop(jams);
                if !admits(&id) { return Some(UNAUTHORIZED); }
                jams = s.jam.lock();
                id
            }
            _ => super::tag("guest", &secret),
        };
        // The jam may have closed, opened anew or sent the member out meanwhile.
        let Some(jam) = jams.as_mut().filter(|j| super::member_secret(&joins_with(j), nonce) == secret && !j.revoked.contains(&id)) else { return Some(UNAUTHORIZED) };
        if jam.members.iter().any(|(key, _)| key == &secret) { return Some(("200 OK", reply)); }
        if jam.members.len() >= 32 { return Some(UNAUTHORIZED); }
        let name = query(target, "name").and_then(crate::decode).unwrap_or_default();
        jam.joining.insert(secret.clone());
        jam.members.push((secret.clone(), Member { id, name, kind: crate::wire::DeviceKind::Guest, state: None }));
        let changed = jam.changed.clone();
        let members = jam.members.iter().map(|(_, m)| m.clone()).collect();
        drop(jams);
        changed(members);
        if let Some(jam) = s.jam.lock().as_mut() {
            jam.joining.remove(&secret);
        }
        return Some(("200 OK", reply));
    }
    let dev = query(target, "dev");
    let owner = dev.is_some() && s.signed_with(&s.secret.lock(), method, target, body);
    let guest = if owner { None } else {
        match member(s, method, target, body) { Some(id) => Some(id), None => return Some(UNAUTHORIZED) }
    };
    let Some(dev) = guest.clone().or_else(|| dev.map(str::to_string)) else { return Some(BAD_REQUEST) };
    match path {
        "/rest/noriRemote.poll" => {
            let since = query(target, "since").and_then(|v| v.parse::<u64>().ok());
            let hold = query(target, "hold") == Some("1");
            let came_ms = s.tasks.unix_ms();
            // Count the reader before refreshing. Otherwise a change just after the refresh
            // can be deferred as unread while this poll goes to sleep on the old sequence.
            let waiting = since.filter(|_| hold);
            let mine = guest.is_none() && waiting.is_some();
            if mine {
                *s.inside.lock().holding.entry(dev.clone()).or_default() += 1;
            }
            if guest.is_none() {
                let fresh = s.fresh.lock().clone();
                if let Some(fresh) = fresh {
                    fresh();
                }
            }
            let mut i = s.inside.lock();
            if let Some(since) = waiting {
                let result = hold_poll(s, &mut i, conn, since);
                if mine {
                    if let Some(n) = i.holding.get_mut(&dev) {
                        *n -= 1;
                        if *n == 0 {
                            i.holding.remove(&dev);
                        }
                    }
                }
                result?;
            }
            // A new key or a revoked membership can wake a held poll.
            if guest.is_none() && !s.signed_by(came_ms, &s.secret.lock(), method, target, body) {
                return Some(UNAUTHORIZED);
            }
            let events = i
                .events
                .iter()
                .filter(|(seq, to, _)| since.is_some_and(|since| *seq > since) && *to == dev)
                .map(|(seq, _, body)| Event { seq: *seq, room: if guest.is_some() { "lan-jam".into() } else { ROOM.into() }, from: i.me.id.clone(), body: body.clone() })
                .collect();
            let (room, members) = if guest.is_some() {
                let jam = s.jam.lock();
                let Some(jam) = jam.as_ref() else { return Some(UNAUTHORIZED) };
                if !jam.members.iter().any(|(key, member)| member.id == dev && s.signed_by(came_ms, key, method, target, body)) {
                    return Some(UNAUTHORIZED);
                }
                let mut host = i.me.clone();
                let members = if jam.outside.contains(&dev) {
                    host.state = i.me.state.as_ref().map(crate::jam::seen_waiting);
                    vec![host]
                } else {
                    if let Some(state) = &mut host.state {
                        crate::jam::for_guest(state);
                    }
                    std::iter::once(host).chain(jam.members.iter().map(|(_, m)| m.clone())).collect()
                };
                ("lan-jam", members)
            } else { (ROOM, vec![i.me.clone()]) };
            let timing_us = guest.is_none().then(|| (received_us, s.tasks.now_us()));
            let a = Answer { seq: i.seq, timing_us, you: dev.clone(), rooms: vec![Room { room: room.into(), jam: guest.is_some(), members }], events, along: guest.is_some(), ..Default::default() };
            Some(encoded(rmp_serde::to_vec_named(&a)))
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
            Some(("200 OK", Vec::new()))
        }
        // A time exchange (`crate::clock`), answered at once, stamped as near the socket as this gets.
        "/rest/noriRemote.time" => {
            let Some(t1) = query(target, "t1").and_then(|v| v.parse().ok()) else { return Some(BAD_REQUEST) };
            let times = Body::Clock { t1, t2: received_us, t3: s.tasks.now_us() };
            Some(encoded(rmp_serde::to_vec_named(&times)))
        }
        "/rest/noriRemote.send" if method == "POST" => {
            let Ok(out) = read_body::<Outgoing>(body) else { return Some(BAD_REQUEST) };
            let at = query(target, "ts").and_then(|t| t.parse().ok()).unwrap_or_default();
            if let Some(b) = out.body {
                if guest.is_some() {
                    let handler = s.jam.lock().as_ref().map(|jam| jam.handler.clone());
                    if let Some(handler) = handler { handler(&dev, b, at); }
                } else { (s.handler)(&dev, b, at); }
            }
            #[derive(serde::Serialize)]
            struct Sent { seq: u64 }
            let seq = s.inside.lock().seq;
            Some(encoded(rmp_serde::to_vec_named(&Sent { seq })))
        }
        "/rest/noriRemote.sync" if guest.is_none() && method == "POST" => {
            let (Ok(said), Some(carry)) = (unpack_frames(body), s.carry.lock().clone()) else { return Some(BAD_REQUEST) };
            Some(encoded(pack_frames(&carry(said))))
        }
        "/rest/noriRemote.read" | "/rest/noriRemote.source" if s.jam.lock().as_ref().is_some_and(|j| j.outside.contains(&dev)) => Some(FORBIDDEN),
        "/rest/noriRemote.read" if guest.is_some() && method == "POST" => {
            let Ok(read) = read_body::<HostRead>(body) else { return Some(BAD_REQUEST) };
            Some(asked(s, Ask::Read(read)))
        }
        "/rest/noriRemote.source" if guest.is_some() => {
            let Some(id) = query(target, "id").and_then(crate::decode) else { return Some(BAD_REQUEST) };
            let kbps = query(target, "kbps").and_then(|v| v.parse().ok()).unwrap_or(0);
            Some(asked(s, Ask::Source { id, kbps, anew: query(target, "anew") == Some("1") }))
        }
        _ => Some(("404 Not Found", Vec::new())),
    }
}

/// The jam's answer to a guest's `ask`, as the door sends it.
fn asked(s: &Shared, ask: Ask) -> Reply {
    let asker = s.jam.lock().as_ref().map(|jam| jam.asker.clone());
    let Some(asker) = asker else { return UNAUTHORIZED };
    match asker(ask) {
        Ok(Told::Page(page)) => encoded(rmp_serde::to_vec_named(&page)),
        Ok(Told::Source(source)) => encoded(rmp_serde::to_vec_named(&source)),
        // Bytes go through noriRemote.audio alone.
        Ok(Told::Audio(_)) => ("502 Bad Gateway", Vec::new()),
        Err(Unanswered::NotAllowed) => FORBIDDEN,
        Err(Unanswered::Failed) => ("502 Bad Gateway", Vec::new()),
    }
}

/// Holds a poll while the door has nothing past `since`, until it changes, closes, [`HOLD_MS`] pass on
/// its tasks' clock or the controller speaks again. None when it hung up. The hold's thread ends it
/// at its time itself, whatever the tasks' executor is doing.
fn hold_poll(s: &Arc<Shared>, i: &mut MutexGuard<Inside>, conn: &TcpStream, since: u64) -> Option<()> {
    // Checked and held under one lock, so a change or close after this rings the hold.
    if i.seq > since || s.closed.load(Ordering::Acquire) {
        return Some(());
    }
    // Out of descriptors: hung up on, so the controller waits before it asks again.
    let (bell, ear) = alarm().ok()?;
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

    fn opened(me: Member, secret: &str, handler: Handler) -> Opened {
        let sim = clock();
        let door = Door::open(me, secret.into(), handler, sim.clone()).unwrap();
        Opened { door, _requests: sim.busy(), sim }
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

    fn request(port: u16, secret: &str, method: &str, path_query: &str, body: &[u8]) -> (u16, Vec<u8>) {
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        c.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        let target = signed(secret, method, path_query, body, WALL_MS);
        write!(c, "{method} {target} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
        c.write_all(body).unwrap();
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
        (status.split_whitespace().nth(1).unwrap().parse().unwrap(), b)
    }

    #[test]
    fn a_request_head_past_its_budget_is_refused() {
        let mut huge = b"GET /rest/noriRemote.poll HTTP/1.1\r\nX-Pad: ".to_vec();
        huge.extend(std::iter::repeat_n(b'a', 1 << 20));
        huge.extend_from_slice(b"\r\n\r\n");
        assert!(read_request(&mut std::io::Cursor::new(huge)).is_none());
        let small = b"POST /x?a=b HTTP/1.1\r\nContent-Length: 2\r\n\r\nhi".to_vec();
        assert_eq!(read_request(&mut std::io::Cursor::new(small)), Some(("POST".into(), "/x?a=b".into(), b"hi".to_vec(), None)));
        let ranged = b"GET /x HTTP/1.1\r\nRange: bytes=5-\r\n\r\n".to_vec();
        assert_eq!(read_request(&mut std::io::Cursor::new(ranged)).map(|r| r.3), Some(Some((5, None))));
    }

    #[test]
    fn my_devices_carry_profile_sync_and_are_known_as_polling() {
        let door = opened(Member { id: "desk".into(), ..Default::default() }, "pw", Box::new(|_, _, _| {}));
        let said = pack_frames(&[vec![1, 255], vec![]]).unwrap();
        assert_eq!(said, [0x92, 0xc4, 2, 1, 255, 0xc4, 0], "two binary frames");
        assert_eq!(request(door.port(), "pw", "POST", "/rest/noriRemote.sync?dev=phone", &said).0, 400, "nothing carries it yet");
        door.carry(Some(Box::new(|said| said.into_iter().map(|mut m| { m.reverse(); m }).collect())));
        assert_eq!(request(door.port(), "pw", "POST", "/rest/noriRemote.sync?dev=phone", &said[..said.len() - 1]).0, 400, "truncated batch");
        assert_eq!(request(door.port(), "pw", "POST", "/rest/noriRemote.sync?dev=phone", &said), (200, pack_frames(&[vec![255, 1], vec![]]).unwrap()));
        assert_eq!(request(door.port(), "other", "POST", "/rest/noriRemote.sync?dev=phone", &said).0, 401, "another group's key");
        let port = door.port();
        let (status, first) = request(port, "pw", "GET", "/rest/noriRemote.poll?dev=phone", b"");
        assert_eq!(status, 200);
        let seq = read_body::<Answer>(&first).unwrap().seq;
        assert!(door.polling().is_empty(), "a poll answered at once holds nothing");
        let shared = Arc::downgrade(&door.shared);
        let (send, seen) = std::sync::mpsc::channel();
        door.asked_first(move || {
            send.send(shared.upgrade().unwrap().inside.lock().holding.contains_key("phone")).unwrap();
        });
        let poll = std::thread::spawn(move || request(port, "pw", "GET", &format!("/rest/noriRemote.poll?dev=phone&since={seq}&hold=1"), b""));
        held(&door, 1);
        assert!(seen.try_recv().unwrap(), "the reader already counts when playback is refreshed");
        assert_eq!(door.polling(), ["phone"]);
        door.publish(DeviceState { playing: true, ..Default::default() });
        let (status, body) = poll.join().unwrap();
        assert_eq!(status, 200);
        let answer: Answer = read_body(&body).unwrap();
        assert!(answer.seq > seq && answer.rooms[0].members[0].state.as_ref().unwrap().playing);
        assert!(door.polling().is_empty(), "answered, it holds no poll");
    }

    #[test]
    fn connections_past_the_cap_are_closed_at_once() {
        let door = opened(Member { id: "host".into(), ..Default::default() }, "pw", Box::new(|_, _, _| {}));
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
            let door = opened(Member { id: "host".into(), ..Default::default() }, "paired-secret", Box::new(|_, _, _| {}));
            let secret = if guest {
                door.open_jam("invite-secret".into(), Box::new(|_, _, _| {}), Box::new(|_| {}), Box::new(|_| Err(Unanswered::Failed)));
                let nonce = "a".repeat(64);
                let join = format!("/rest/noriRemote.join?name=Guest&nonce={nonce}");
                assert_eq!(request(door.port(), "invite-secret", "GET", &join, b"").0, 200);
                super::super::member_secret("invite-secret", &nonce)
            } else { "paired-secret".into() };
            let (_, body) = request(door.port(), &secret, "GET", "/rest/noriRemote.poll?dev=own", b"");
            let first: Answer = read_body(&body).unwrap();
            let port = door.port();
            let polled = std::thread::spawn(move || request(port, &secret, "GET", &format!("/rest/noriRemote.poll?dev=own&since={}&hold=1", first.seq), b""));
            held(&door, 1);
            if guest { door.kick(&first.you); } else { door.set_secret("new-paired-secret".into()); }
            assert_eq!(polled.join().unwrap().0, 401, "held poll is revoked, guest={guest}");
        }
    }

    /// A door that can't reach its own port to wake its thread still closes at once.
    #[test]
    fn a_door_closes_though_its_wake_never_connects() {
        let mut door = Door::open(Member::default(), "pw".into(), Box::new(|_, _, _| {}), clock()).unwrap();
        let listener = door.wake;
        // TEST-NET-1: nothing answers there.
        door.wake = SocketAddr::from(([192, 0, 2, 1], door.port));
        let (closed, gone) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(door);
            let _ = closed.send(());
        });
        let result = gone.recv_timeout(WAKE_WAIT * 5);
        // Release the listener we deliberately left blocked in accept.
        wake(&listener);
        assert_eq!(result, Ok(()));
    }

    #[test]
    fn failing_accepts_wait_and_end_with_the_door() {
        let sim = clock();
        let door = Door::open(Member::default(), "pw".into(), Box::new(|_, _, _| {}), sim.clone()).unwrap();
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
        let door = opened(Member { id: "desk".into(), ..Default::default() }, "pw", Box::new(|_, _, _| {}));
        let port = door.port();
        // A cursor past the door's own: no change reaches it.
        let (answered, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || answered.send(request(port, "pw", "GET", &format!("/rest/noriRemote.poll?dev=phone&since={}&hold=1", u64::MAX), b"").0));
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
        let door = Door::open(Member { id: "desk".into(), ..Default::default() }, "pw".into(), Box::new(|_, _, _| {}), sim.clone()).unwrap();
        let (port, request_work) = (door.port(), sim.busy());
        let (answered, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let status = request(port, "pw", "GET", &format!("/rest/noriRemote.poll?dev=phone&since={}&hold=1", u64::MAX), b"").0;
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
        let door = opened(Member { id: "desk".into(), ..Default::default() }, "pw", Box::new(|_, _, _| {}));
        let (started, blocking) = std::sync::mpsc::channel();
        let (unblock, blocked) = std::sync::mpsc::channel::<()>();
        door.sim.spawn(Box::pin(async move {
            started.send(()).unwrap();
            let _ = blocked.recv();
        }));
        blocking.recv_timeout(nori_testdir::STUCK).unwrap();
        let port = door.port();
        let (answered, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || answered.send(request(port, "pw", "GET", &format!("/rest/noriRemote.poll?dev=phone&since={}&hold=1", u64::MAX), b"").0));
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
        let door = opened(Member { id: "desk".into(), ..Default::default() }, "pw", Box::new(|_, _, _| panic!("the handler fails")));
        let send = rmp_serde::to_vec_named(&Outgoing { body: Some(Body::Command { id: 1, jam: None, op: Box::new(Op::Pause) }), ..Default::default() }).unwrap();
        let target = signed("pw", "POST", "/rest/noriRemote.send?dev=phone", &send, WALL_MS);
        for _ in 0..MAX_CONNECTIONS {
            let mut c = TcpStream::connect(("127.0.0.1", door.port())).unwrap();
            write!(c, "POST {target} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n", send.len()).unwrap();
            c.write_all(&send).unwrap();
            c.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
            let mut rest = Vec::new();
            assert_eq!(c.read_to_end(&mut rest).map_err(|e| e.kind()), Ok(0), "closed unanswered");
        }
        eventually("every place is given back", || door.shared.live.load(Ordering::Acquire) == 0);
        assert_eq!(request(door.port(), "pw", "GET", "/rest/noriRemote.poll?dev=phone", b"").0, 200);
    }

    #[test]
    fn jam_credentials_are_scoped_and_revoked() {
        let device_commands = Arc::new(Mutex::new(Vec::new()));
        let jam_commands = Arc::new(Mutex::new(Vec::new()));
        let members = Arc::new(Mutex::new(Vec::new()));
        let got = device_commands.clone();
        let door = opened(Member { id: "host".into(), ..Default::default() }, "paired-secret", Box::new(move |from, body, _| got.lock().push((from.to_owned(), body))));
        let got = jam_commands.clone();
        let listed = members.clone();
        door.open_jam("invite-secret".into(), Box::new(move |from, body, _| got.lock().push((from.to_owned(), body))), Box::new(move |m| *listed.lock() = m), Box::new(|_| Err(Unanswered::Failed)));
        let nonce = "a".repeat(64);
        let join = format!("/rest/noriRemote.join?name=Guest&nonce={nonce}");
        assert_eq!(request(door.port(), "wrong", "GET", &join, b"").0, 401);
        let (status, body) = request(door.port(), "invite-secret", "GET", &join, b"");
        assert_eq!(status, 200);
        let secret = super::super::member_secret("invite-secret", &nonce);
        assert!(body.is_empty(), "member credentials are derived, never sent");
        assert_eq!(request(door.port(), "invite-secret", "GET", "/rest/noriRemote.poll?dev=pretender", b"").0, 401, "invite cannot control devices or poll");
        let (_, body) = request(door.port(), &secret, "GET", "/rest/noriRemote.poll?dev=host", b"");
        let answer: Answer = read_body(&body).unwrap();
        assert!(answer.rooms[0].jam && answer.along);
        assert_ne!(answer.you, "host", "identity comes from the credential");
        assert_eq!(members.lock().len(), 1);
        let command = rmp_serde::to_vec_named(&Outgoing { body: Some(Body::Command { id: 1, jam: None, op: Box::new(Op::Pause) }), ..Default::default() }).unwrap();
        assert_eq!(request(door.port(), &secret, "POST", "/rest/noriRemote.send?dev=host", &command).0, 200);
        assert!(device_commands.lock().is_empty(), "guests only reach the jam permission boundary");
        assert_eq!(jam_commands.lock()[0].0, answer.you);
        door.set_secret("new-paired-secret".into());
        assert_eq!(request(door.port(), "paired-secret", "GET", "/rest/noriRemote.poll?dev=own", b"").0, 401);
        assert_eq!(request(door.port(), &secret, "GET", "/rest/noriRemote.poll?dev=guest", b"").0, 200, "pair rotation preserves the separate jam");
        door.kick(&answer.you);
        assert_eq!(request(door.port(), &secret, "GET", "/rest/noriRemote.poll?dev=guest", b"").0, 401);
        assert_eq!(request(door.port(), "invite-secret", "GET", &join, b"").0, 401, "replaying the join cannot revive a revoked member");
        door.close_jam();
        assert_eq!(request(door.port(), &secret, "GET", "/rest/noriRemote.poll?dev=guest", b"").0, 401);
        assert_eq!(request(door.port(), "invite-secret", "GET", &join, b"").0, 401);
        assert_eq!(request(door.port(), "new-paired-secret", "GET", "/rest/noriRemote.poll?dev=own", b"").0, 200);
    }

    #[test]
    fn only_jam_members_ask_the_hosts_provider() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = asked.clone();
        let door = opened(Member { id: "host".into(), ..Default::default() }, "paired-secret", Box::new(|_, _, _| {}));
        let source = HostSource { url: "https://cdn.example/a".into(), parts: Some(crate::wire::SourceParts { len: 9, most: 4 }) };
        let told = source.clone();
        door.open_jam("invite-secret".into(), Box::new(|_, _, _| {}), Box::new(|_| {}), Box::new(move |ask| {
            heard.lock().push(ask.clone());
            match ask {
                Ask::Read(_) => Ok(Told::Page(Box::new(HostPage::Song { song: None }))),
                Ask::Source { id, .. } if id == "a b" => Ok(Told::Source(told.clone())),
                Ask::Source { .. } | Ask::Audio { .. } => Err(Unanswered::NotAllowed),
            }
        }));
        let port = door.port();
        let nonce = "b".repeat(64);
        assert_eq!(request(port, "invite-secret", "GET", &format!("/rest/noriRemote.join?name=Guest&nonce={nonce}"), b"").0, 200);
        let member = super::super::member_secret("invite-secret", &nonce);
        let read = rmp_serde::to_vec_named(&HostRead::Song { id: "s".into() }).unwrap();
        let of = |id: &str| super::super::target("noriRemote.source", &[("id".into(), id.into()), ("kbps".into(), "160".into())]);
        for outsider in ["invite-secret", "paired-secret", "wrong"] {
            assert_ne!(request(port, outsider, "POST", "/rest/noriRemote.read?dev=host", &read).0, 200, "{outsider} reads");
            assert_ne!(request(port, outsider, "GET", &format!("{}&dev=host", of("a b")), b"").0, 200, "{outsider} asks for a source");
        }
        assert!(asked.lock().is_empty(), "only members reach the host's provider");
        let (status, page) = request(port, &member, "POST", "/rest/noriRemote.read", &read);
        assert_eq!((status, read_body::<HostPage>(&page).unwrap()), (200, HostPage::Song { song: None }));
        let (status, got) = request(port, &member, "GET", &of("a b"), b"");
        assert_eq!((status, read_body::<HostSource>(&got).unwrap()), (200, source));
        assert_eq!(request(port, &member, "GET", &of("elsewhere"), b"").0, 403, "the host's refusal");
        assert_eq!(asked.lock()[..2], [Ask::Read(HostRead::Song { id: "s".into() }), Ask::Source { id: "a b".into(), kbps: 160, anew: false }]);
        door.close_jam();
        assert_eq!(request(port, &member, "POST", "/rest/noriRemote.read", &read).0, 401, "the jam is over");
    }

    #[test]
    fn kicking_during_admission_cancels_the_join() {
        let door = Arc::new(opened(Member::default(), "paired", Box::new(|_, _, _| {})));
        let weak = Arc::downgrade(&door);
        door.open_room_jam("room".into(), Box::new(move |id| {
            weak.upgrade().unwrap().kick(id);
            true
        }), Box::new(|_| {}), Box::new(|_| Err(Unanswered::NotAllowed)));
        let key = door.guest_key("ann").unwrap();
        let join = format!("/rest/noriRemote.join?member=ann&nonce={}", "a".repeat(64));
        assert_eq!(request(door.port(), &key, "GET", &join, b"").0, 401);
    }

    /// A sync-server jam's guest joins its host's door as its id in the room, only while it is in the
    /// jam; sent out, its key no longer works and it cannot join again.
    #[test]
    fn a_room_jams_guest_sent_out_is_shut_out_of_the_door() {
        let door = opened(Member { id: "host".into(), ..Default::default() }, "paired-secret", Box::new(|_, _, _| {}));
        let in_jam = Arc::new(Mutex::new(HashSet::from(["ann".to_string()])));
        let at_door = Arc::new(Mutex::new(Vec::new()));
        let (admits, listed) = (in_jam.clone(), at_door.clone());
        let source = HostSource { url: "https://cdn.example/a".into(), parts: None };
        let told = source.clone();
        door.open_room_jam("invite-secret".into(), Box::new(move |id| admits.lock().contains(id)), Box::new(move |m| *listed.lock() = m), Box::new(move |_| Ok(Told::Source(told.clone()))));
        let port = door.port();
        let signed_join = |with: &str, member: &str, nonce: &str| request(port, with, "GET", &format!("/rest/noriRemote.join?name=Guest&member={member}&nonce={nonce}"), b"").0;
        let guest_key = |member: &str| door.guest_key(member).unwrap();
        let join = |member: &str, nonce: &str| signed_join(&guest_key(member), member, nonce);
        let ask = |key: &str| request(port, key, "GET", &super::super::target("noriRemote.source", &[("id".into(), "a".into())]), b"").0;
        let (first, again) = ("d".repeat(64), "e".repeat(64));
        assert_eq!(join("bob", &first), 401, "not in the jam");
        assert_eq!(signed_join("invite-secret", "ann", &first), 401, "only with the key its host told it");
        assert_eq!(join("ann", &first), 200);
        assert_eq!(at_door.lock().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["ann"], "known by its id in the room");
        let key = super::super::member_secret(&guest_key("ann"), &first);
        assert_eq!(ask(&key), 200);
        let join_again = format!("/rest/noriRemote.join?name=Guest&member=ann&nonce={first}");
        let (_, proof) = request(port, &guest_key("ann"), "GET", &join_again, b"");
        let target = signed(&guest_key("ann"), "GET", &join_again, b"", WALL_MS);
        assert!(super::super::joined(&key, &target, &proof));
        assert!(!super::super::joined(&key, &format!("{target}x"), &proof));
        assert!(!super::super::joined(&guest_key("bob"), &target, &proof));
        assert_eq!(at_door.lock().len(), 1);
        in_jam.lock().extend(["bob".to_string(), "cy".to_string()]);
        in_jam.lock().remove("ann");
        door.kick("ann");
        assert_eq!(ask(&key), 401, "its key is revoked");
        assert_eq!(join("ann", &again), 401, "out of the jam, it cannot join anew");
        assert_eq!(signed_join(&guest_key("ann"), "bob", &again), 401, "nor as another member, with its own key");
        assert_eq!(signed_join(&guest_key("cy"), "bob", &again), 401, "a key opens the door to its own member alone");
        assert_eq!(join("bob", &again), 200);
    }

    #[test]
    fn a_member_waiting_to_be_let_in_sees_and_asks_nothing() {
        let asked = Arc::new(Mutex::new(0));
        let heard = asked.clone();
        let door = opened(Member { id: "host".into(), ..Default::default() }, "paired-secret", Box::new(|_, _, _| {}));
        door.open_jam("invite-secret".into(), Box::new(|_, _, _| {}), Box::new(|_| {}), Box::new(move |_| {
            *heard.lock() += 1;
            Ok(Told::Page(Box::new(HostPage::Song { song: None })))
        }));
        let host = crate::wire::JamMember { id: "host".into(), name: "Host".into(), role: crate::wire::Role::Host };
        let jam = crate::wire::JamState { members: vec![host], ask_first: true, ..Default::default() };
        let entry = crate::wire::Entry::of(0, 0, &nori_model::Song { id: "s1".into(), ..Default::default() }, None);
        door.publish(DeviceState { playing: true, index: Some(0), len: 1, entries: vec![entry], jam: Some(jam), ..Default::default() });
        let port = door.port();
        let nonce = "c".repeat(64);
        assert_eq!(request(port, "invite-secret", "GET", &format!("/rest/noriRemote.join?name=Guest&nonce={nonce}"), b"").0, 200);
        let member = super::super::member_secret("invite-secret", &nonce);
        let other_nonce = "d".repeat(64);
        assert_eq!(request(port, "invite-secret", "GET", &format!("/rest/noriRemote.join?name=Other&nonce={other_nonce}"), b"").0, 200);
        let polled = || {
            let answer: Answer = read_body(&request(port, &member, "GET", "/rest/noriRemote.poll", b"").1).unwrap();
            let state = answer.rooms[0].members[0].state.clone().unwrap();
            (answer.you, state.playing, state.entries.len())
        };
        let (you, ..) = polled();
        door.jam_outside(HashSet::from([you.clone()]));
        let waiting: Answer = read_body(&request(port, &member, "GET", "/rest/noriRemote.poll", b"").1).unwrap();
        assert_eq!(waiting.rooms[0].members.len(), 1, "only the host appears before admission");
        assert_eq!(polled(), (you.clone(), false, 0), "waiting, it sees nothing of the jam");
        let read = rmp_serde::to_vec_named(&HostRead::Song { id: "s".into() }).unwrap();
        assert_eq!(request(port, &member, "POST", "/rest/noriRemote.read", &read).0, 403);
        let source = super::super::target("noriRemote.source", &[("id".into(), "s1".into())]);
        assert_eq!(request(port, &member, "GET", &source, b"").0, 403);
        assert_eq!(*asked.lock(), 0, "nothing reaches the host's provider");
        door.jam_outside(HashSet::new());
        assert_eq!(polled(), (you, true, 1), "let in, it sees the jam");
        assert_eq!(request(port, &member, "POST", "/rest/noriRemote.read", &read).0, 200);
    }

    /// A member gets a song's bytes from the host's device, a range at a time; no one else does.
    #[test]
    fn a_member_gets_a_songs_bytes_through_the_door() {
        let song: Vec<u8> = (0..=255).collect();
        let door = opened(Member { id: "host".into(), ..Default::default() }, "paired-secret", Box::new(|_, _, _| {}));
        let kept = song.clone();
        let reads = Arc::new(Mutex::new(Vec::new()));
        let asked = reads.clone();
        door.open_jam("invite-secret".into(), Box::new(|_, _, _| {}), Box::new(|_| {}), Box::new(move |ask| match ask {
            Ask::Audio { id, from, to } if id == "s 1" => {
                asked.lock().push((from, to));
                // Like answer_audio, the host caps each read even for an open-ended request.
                let end = to.map_or(kept.len() as u64, |t| t + 1).min(kept.len() as u64).min(from + 100);
                Ok(Told::Audio(Audio { bytes: kept[from as usize..end as usize].to_vec(), start: from, total: Some(kept.len() as u64), content_type: "audio/flac".into() }))
            }
            _ => Err(Unanswered::NotAllowed),
        }));
        let port = door.port();
        let nonce = "d".repeat(64);
        assert_eq!(request(port, "invite-secret", "GET", &format!("/rest/noriRemote.join?name=Guest&nonce={nonce}"), b"").0, 200);
        let member = super::super::member_secret("invite-secret", &nonce);
        let bytes = |secret: &str, id: &str, range: Option<&str>| {
            let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let target = signed(secret, "GET", &super::super::target("noriRemote.audio", &[("id".into(), id.into())]), b"", WALL_MS);
            let range = range.map_or_else(String::new, |r| format!("Range: bytes={r}\r\n"));
            write!(c, "GET {target} HTTP/1.1\r\nHost: x\r\n{range}\r\n").unwrap();
            let mut r = BufReader::new(c);
            let mut head = Vec::new();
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
                head.push(h.trim().to_string());
            }
            let mut b = vec![0; length];
            r.read_exact(&mut b).unwrap();
            (head, b)
        };
        let (head, got) = bytes(&member, "s 1", Some("10-19"));
        assert_eq!((head[0].as_str(), got.as_slice()), ("HTTP/1.1 206 Partial Content", &song[10..20]));
        assert!(head.iter().any(|line| line == "Content-Range: bytes 10-19/256"), "{head:?}");
        assert_eq!(*reads.lock(), [(10, Some(19))]);
        reads.lock().clear();
        let (head, got) = bytes(&member, "s 1", Some("37-"));
        assert_eq!((head[0].as_str(), got.as_slice()), ("HTTP/1.1 206 Partial Content", &song[37..]));
        assert!(head.iter().any(|line| line == "Content-Range: bytes 37-255/256"), "{head:?}");
        assert_eq!(*reads.lock(), [(37, None), (137, Some(255)), (237, Some(255))]);
        reads.lock().clear();
        let (head, got) = bytes(&member, "s 1", None);
        assert_eq!(*reads.lock(), [(0, None), (100, Some(255)), (200, Some(255))]);
        assert_eq!((head[0].as_str(), got), ("HTTP/1.1 200 OK", song));
        assert_eq!(bytes(&member, "other", None).0[0], "HTTP/1.1 403 Forbidden", "the host's refusal");
        assert_eq!(bytes("invite-secret", "s 1", None).0[0], "HTTP/1.1 401 Unauthorized", "only members");
        door.jam_outside(HashSet::from([super::super::tag("guest", &member)]));
        assert_eq!(bytes(&member, "s 1", None).0[0], "HTTP/1.1 403 Forbidden", "nothing to one waiting");
    }

    #[test]
    fn a_door_takes_commands_and_answers_polls() {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let me = Member { id: "desk".into(), name: "Desk".into(), ..Default::default() };
        let door = opened(me, "pw", Box::new(move |from, body, _| g.lock().push((from.to_string(), body))));
        door.publish(DeviceState { playing: true, rev: 3, ..Default::default() });

        let send = rmp_serde::to_vec_named(&Outgoing { body: Some(Body::Command { id: 1, jam: None, op: Box::new(Op::Pause) }), ..Default::default() }).unwrap();
        assert_eq!(request(door.port(), "wrong", "POST", "/rest/noriRemote.send?dev=phone", &send).0, 401);
        let trailing = [send.as_slice(), &[0xcc]].concat();
        for bad in [b"{}".as_slice(), &send[..send.len() - 1], &trailing] {
            assert_eq!(request(door.port(), "pw", "POST", "/rest/noriRemote.send?dev=phone", bad).0, 400);
        }
        assert!(got.lock().is_empty());
        let (status, sent) = request(door.port(), "pw", "POST", "/rest/noriRemote.send?dev=phone", &send);
        assert_eq!(status, 200);
        assert_eq!(*got.lock(), [("phone".to_string(), Body::Command { id: 1, jam: None, op: Box::new(Op::Pause) })]);

        let (_, first) = request(door.port(), "pw", "GET", "/rest/noriRemote.poll?dev=phone", b"");
        let first: Answer = read_body(&first).unwrap();
        assert_eq!(read_body::<Answer>(&sent).unwrap().seq, first.seq);
        assert_eq!(first.rooms[0].members[0].state.as_ref().map(|s| s.rev), Some(3));

        // A held poll comes back with the reply as soon as there is one.
        let port = door.port();
        let since = first.seq;
        let polled = std::thread::spawn(move || request(port, "pw", "GET", &format!("/rest/noriRemote.poll?dev=phone&since={since}&hold=1"), b"").1);
        held(&door, 1);
        door.reply("phone", Body::Ack { id: 1, refusal: None });
        let a: Answer = read_body(&polled.join().unwrap()).unwrap();
        let bodies: Vec<&Body> = a.events.iter().map(|e| &e.body).collect();
        assert_eq!(bodies, [&Body::Ack { id: 1, refusal: None }]);

        // A controller hanging up ends its held poll at once: the door closes its end without answering.
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let target = signed("pw", "GET", &format!("/rest/noriRemote.poll?dev=phone&since={}&hold=1", a.seq), b"", WALL_MS);
        write!(c, "GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        held(&door, 1);
        c.shutdown(Shutdown::Write).unwrap();
        c.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        let mut rest = Vec::new();
        assert_eq!(c.read_to_end(&mut rest).map_err(|e| e.kind()), Ok(0), "closed unanswered, before the hold's end");

        // Both replies are newer than the same cursor. Each controller gets only its own.
        door.reply("tablet", Body::Ack { id: 9, refusal: None });
        for (dev, id) in [("phone", 1), ("tablet", 9)] {
            let (_, body) = request(port, "pw", "GET", &format!("/rest/noriRemote.poll?dev={dev}&since={since}"), b"");
            let answer: Answer = read_body(&body).unwrap();
            let bodies: Vec<_> = answer.events.into_iter().map(|e| e.body).collect();
            assert_eq!(bodies, [Body::Ack { id, refusal: None }], "{dev}");
        }

        // A time exchange is stamped on the door's clock.
        let (status, times) = request(door.port(), "pw", "GET", "/rest/noriRemote.time?dev=phone&t1=17", b"");
        let now = door.sim.now_us();
        assert_eq!((status, read_body::<Body>(&times).unwrap()), (200, Body::Clock { t1: 17, t2: now, t3: now }));
    }
}
