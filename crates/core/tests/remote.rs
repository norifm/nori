//! Remote control through the core's public calls, against a relay kept in memory that answers as
//! octo-fiesta's hub does (rooms, held polls): devices of one account controlling each other.

use nori_core::ItemKey;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Weak};
use std::task::{Poll, Waker};
use std::io::{BufRead, BufReader, Read, Write};
use std::time::Duration;

use nori_core::client::{Client, NetProfile, Starrable};
use nori_core::library::StarsShown;
use nori_core::remote::{Press, Discovery, Playing, RelaySupport, Remote, RemoteMe, RemotePlayer, RemoteShown, Sight};
use nori_core::transport::{Exchange, FailureKind, Transport, TransportError, TransportResponse};
use nori_player::transport::IDLE_RELEASE_MS;
use nori_core::race::{LyricsPick, LyricsShown};
use nori_core::{Core, ServerConfig, Song};
use nori_model::LyricsTiming;
use nori_remote::clock;
use nori_remote::wire::{Answer, Body, DeviceKind, DeviceState, Event, Member, Op, Outgoing, Refusal, Room, HOLD_MS};
use nori_tasks::{Busy, Native, Tasks};
use parking_lot::Mutex;

const SERVER: &str = "http://octo:5274";

#[derive(Default)]
struct RoomState {
    members: Vec<Member>,
    /// (seq, from, to, body).
    events: Vec<(u64, String, Option<String>, Body)>,
    /// The seq of its last change: a held poll wakes only for a room it listens to.
    touched: u64,
}

/// Marks room `room` changed at `seq`.
fn room_touched(hub: &mut Hub, room: &str, seq: u64) {
    if let Some(r) = hub.rooms.get_mut(room) {
        r.touched = seq;
    }
}

#[derive(Default)]
struct Hub {
    seq: u64,
    rooms: HashMap<String, RoomState>,
    /// Every endpoint asked, with its id parameter.
    asked: Vec<String>,
    closed: bool,
    /// The devices whose held polls wait for news, once for each.
    parked: Vec<String>,
}

/// Device `dev`'s held poll, while it waits for news.
struct Parked<'a>(&'a Relay, String);

impl Drop for Parked<'_> {
    fn drop(&mut self) {
        let mut hub = self.0.hub.lock();
        let at = hub.parked.iter().position(|d| *d == self.1).unwrap();
        hub.parked.swap_remove(at);
    }
}

/// A device's queue over `settings`, its wall clock standing still: an undo is offered however slow the
/// machine.
fn queue(settings: Arc<nori_core::settings_store::Settings>) -> Arc<nori_queue::Session> {
    Arc::new(nori_queue::Session::with_clock(settings, || START_US / 1_000))
}

/// When a test starts on its simulated clock, µs.
const START_US: i64 = 1_000_000_000_000;

/// How a server without the relay answers `noriRemote.*`.
#[derive(Clone, Copy, Debug)]
enum NoRelay {
    /// A Subsonic error with this code.
    Code(i64),
    /// HTTP 404.
    NotFound,
}

/// The relay in front of a server whose library is a few songs.
struct Relay {
    /// Itself, for what reaches it after the device gave up on the request.
    me: Weak<Relay>,
    /// Idle connections to each door by port, kept alive as a platform's HTTP client keeps them (a
    /// connection each would leave the machine's ports waiting to close).
    lan: Mutex<HashMap<u16, Vec<BufReader<std::net::TcpStream>>>>,
    /// Where the relay's and every device's remote work runs, on a clock the test moves.
    sim: Arc<Native>,
    devices: Mutex<Vec<Weak<Remote>>>,
    hub: Mutex<Hub>,
    /// Held polls waiting for news; dropping one gives it up, as a cancelled request.
    waiting: Mutex<Vec<Waker>>,
    /// A plain Navidrome: no `noriRemote.*` at all, refused this way.
    absent: Mutex<Option<NoRelay>>,
    /// A device whose clock reads this much ahead (µs), and whose sends reach the relay late: see
    /// [`Relay::lagging`].
    lagging: Mutex<Option<(String, i64)>>,
    /// Sends of the lagging device so far.
    lagged: AtomicU64,
    /// A door's poll answers come back 250 ms late.
    door_late: std::sync::atomic::AtomicBool,
    /// A device's poll saying it no longer serves reaches the relay 250 ms late.
    leave_late: std::sync::atomic::AtomicBool,
    /// The server cannot be reached; held polls fail once woken.
    down: std::sync::atomic::AtomicBool,
    /// The lagging device's answers to time exchanges reach the relay this late, ms (0: as its other sends).
    answers_late: AtomicU64,
    /// Polls with no `since` are not answered: no device has its first answer.
    first_answers_held: std::sync::atomic::AtomicBool,
    /// The next poll of a device saying it serves stops on its way, sent: see [`Relay::late_poll`].
    late_poll: Mutex<Option<LatePoll>>,
    /// A device that hears nothing the relay holds for it, as one gone without leaving.
    deaf: Mutex<Option<String>>,
    /// Requests to doors are refused, as by a device gone from the network; those under way still answer.
    doors_refuse: std::sync::atomic::AtomicBool,
    /// The devices' network is metered (mobile data).
    metered: std::sync::atomic::AtomicBool,
    /// A held poll is answered once [`HOLD_MS`] passed, as octo-fiesta's relay answers it.
    holds_end: std::sync::atomic::AtomicBool,
    /// LRCLIB's answer for any song.
    lrclib: Mutex<Option<String>>,
}

struct LatePoll {
    dev: String,
    caught: Sender<()>,
    /// The test's word to let the poll arrive, holding the clock still until it has.
    go: Receiver<Busy>,
    arrived: Sender<()>,
}

fn decode(v: &str) -> String {
    let b = v.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(&v[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn json(v: impl serde::Serialize) -> Vec<u8> {
    serde_json::to_vec(&v).unwrap()
}

fn subsonic_error(message: &str) -> Vec<u8> {
    format!(r#"{{"subsonic-response":{{"status":"failed","error":{{"code":40,"message":"{message}"}}}}}}"#).into_bytes()
}

impl Relay {
    fn new() -> Arc<Relay> {
        Relay::made(None)
    }

    fn absent() -> Arc<Relay> {
        Relay::without(NoRelay::Code(0))
    }

    fn without(how: NoRelay) -> Arc<Relay> {
        Relay::made(Some(how))
    }

    fn made(absent: Option<NoRelay>) -> Arc<Relay> {
        Arc::new_cyclic(|me| Relay {
            me: me.clone(),
            lan: Mutex::default(),
            sim: Arc::new(Native::simulated("nori-remote-test", START_US).unwrap()),
            devices: Mutex::default(),
            hub: Mutex::default(), waiting: Mutex::default(), absent: Mutex::new(absent), lagging: Mutex::new(None), lagged: AtomicU64::new(0), door_late: Default::default(), leave_late: Default::default(), down: Default::default(), answers_late: AtomicU64::new(0), first_answers_held: Default::default(), late_poll: Mutex::new(None), deaf: Mutex::new(None), doors_refuse: Default::default(), metered: Default::default(), holds_end: Default::default(), lrclib: Default::default() })
    }

    /// Device `dev`'s times read `skew_us` ahead as the relay passes them on. Its states reach the relay
    /// 250 ms late; its other sends every other one at once, the rest 60 to 170 ms late.
    fn lag(&self, dev: &str, skew_us: i64) {
        *self.lagging.lock() = Some((dev.to_string(), skew_us));
    }

    /// The lagging device's send `body`, as it reaches the relay (late) and with its clock read ahead.
    async fn lagged(&self, dev: &str, body: Option<String>) -> Option<String> {
        let Some(skew) = self.lagging.lock().as_ref().filter(|(d, _)| d == dev).map(|(_, s)| *s) else { return body };
        let mut out: Outgoing = serde_json::from_str(body.as_deref()?).unwrap();
        let k = self.lagged.fetch_add(1, Ordering::Relaxed);
        let answers = self.answers_late.load(Ordering::Relaxed);
        let late = match &out.body {
            _ if out.state.is_some() => 250,
            Some(Body::Clock { .. }) if answers > 0 => answers,
            _ if k % 2 == 1 => 0,
            _ => 60 + k * 53 % 110,
        };
        self.sim.sleep(Duration::from_millis(late)).await;
        if let Some(at) = out.state.as_mut().and_then(|s| s.at_us.as_mut()) {
            *at += skew;
        }
        if let Some(Body::Clock { t2, t3, .. }) = &mut out.body {
            *t2 += skew;
            *t3 += skew;
        }
        Some(serde_json::to_string(&out).unwrap())
    }

    fn asked(&self) -> Vec<String> {
        self.hub.lock().asked.clone()
    }

    /// Whether device `dev` has a poll waiting for news.
    fn parked(&self, dev: &str) -> bool {
        self.hub.lock().parked.iter().any(|d| d == dev)
    }

    /// How many times `endpoint` was asked.
    fn asked_for(&self, endpoint: &str) -> usize {
        self.hub.lock().asked.iter().filter(|a| a.split(' ').next() == Some(endpoint)).count()
    }

    fn close(&self) {
        self.down.store(true, Ordering::Relaxed);
        {
            let mut hub = self.hub.lock();
            hub.closed = true;
            self.wake();
        }
        let devices = std::mem::take(&mut *self.devices.lock());
        for device in devices.into_iter().filter_map(|d| d.upgrade()) {
            device.stop();
        }
    }

    /// Lists device `id` in ann's room with `state`; None as the relay lists a device that polled and has
    /// said nothing since.
    fn list(&self, id: &str, state: Option<DeviceState>) {
        let mut hub = self.hub.lock();
        let room = hub.rooms.entry("u:ann".into()).or_default();
        match room.members.iter_mut().find(|m| m.id == id) {
            Some(m) => m.state = state,
            None => room.members.push(Member { id: id.into(), name: id.into(), kind: DeviceKind::Phone, state }),
        }
        hub.seq += 1;
        let seq = hub.seq;
        room_touched(&mut hub, "u:ann", seq);
        self.wake();
    }

    /// The server cannot be reached (`down`), or can again.
    fn go_down(&self, down: bool) {
        let _hub = self.hub.lock();
        self.down.store(down, Ordering::Relaxed);
        self.wake();
    }

    /// Device `dev`'s next poll saying it serves stops on its way here, sent and past recall: told on
    /// the first channel; it goes on once the second is sent to, and has arrived when the third tells.
    fn late_poll(&self, dev: &str) -> (Receiver<()>, Sender<Busy>, Receiver<()>) {
        let ((caught, on_way), (go, wait), (arrived, here)) = (channel(), channel(), channel());
        *self.late_poll.lock() = Some(LatePoll { dev: dev.to_string(), caught, go: wait, arrived });
        (on_way, go, here)
    }

    /// Answers the polls with no `since` held until now, and those to come.
    fn release_first_answers(&self) {
        let _hub = self.hub.lock();
        self.first_answers_held.store(false, Ordering::Relaxed);
        self.wake();
    }

    /// Until first answers are no longer held, or the relay closed or went down.
    async fn first_answer(&self) {
        std::future::poll_fn(|cx| {
            let hub = self.hub.lock();
            if !self.first_answers_held.load(Ordering::Relaxed) || hub.closed || self.down.load(Ordering::Relaxed) {
                return Poll::Ready(());
            }
            self.waiting.lock().push(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    /// Wakes the held polls; called with the hub locked.
    fn wake(&self) {
        self.waiting.lock().drain(..).for_each(Waker::wake);
    }

    /// An account device's poll says whether it serves: it joins or leaves the account's room as the poll
    /// arrives, before any hold.
    fn arrived(&self, p: &HashMap<String, String>) {
        let (Some(user), Some(dev), false) = (p.get("u"), p.get("dev"), self.absent.lock().is_some()) else { return };
        let mut hub = self.hub.lock();
        let room = hub.rooms.entry(format!("u:{user}")).or_default();
        let listed = room.members.iter().position(|m| m.id == *dev);
        match (listed, p.get("serve").map(String::as_str) == Some("1")) {
            (None, true) => {
                let kind = serde_json::from_value(serde_json::Value::String(p["kind"].clone())).unwrap_or_default();
                room.members.push(Member { id: dev.clone(), name: p["name"].clone(), kind, state: None });
            }
            (Some(at), false) => {
                room.members.remove(at);
                hub.asked.push(format!("left {dev}"));
            }
            _ => return,
        }
        hub.seq += 1;
        let seq = hub.seq;
        room_touched(&mut hub, &format!("u:{user}"), seq);
        self.wake();
    }

    /// A held poll's wait: until there is news after `since` in one of `rooms`, the relay closed or went
    /// down, or (with [`Relay::holds_end`]) [`HOLD_MS`] passed.
    async fn news(&self, since: u64, rooms: &[String], dev: &str) {
        let mut parked = None;
        let held = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (ends, me) = (held.clone(), self.me.clone());
        let _hold = self.holds_end.load(Ordering::Relaxed).then(|| self.sim.deadline(Duration::from_millis(HOLD_MS.into()), Box::new(move || {
            ends.store(true, Ordering::Relaxed);
            if let Some(relay) = me.upgrade() { relay.wake(); }
        })));
        std::future::poll_fn(|cx| {
            let mut hub = self.hub.lock();
            if rooms.iter().any(|r| hub.rooms.get(r).is_none_or(|s| s.touched > since)) || hub.closed || self.down.load(Ordering::Relaxed) || held.load(Ordering::Relaxed) {
                return Poll::Ready(());
            }
            if parked.is_none() {
                hub.parked.push(dev.to_string());
                parked = Some(Parked(self, dev.to_string()));
            }
            self.waiting.lock().push(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    /// The account a request is from.
    fn user(p: &HashMap<String, String>) -> Result<&String, Vec<u8>> {
        p.get("u").ok_or_else(|| subsonic_error("no credentials"))
    }

    /// How `endpoint` is refused, when it is one of a relay this server lacks.
    fn refuses(&self, endpoint: &str) -> Option<NoRelay> {
        self.absent.lock().filter(|_| endpoint.starts_with("noriRemote."))
    }

    fn answer(&self, endpoint: &str, p: &HashMap<String, String>, body: Option<&str>) -> Vec<u8> {
        if let Some(how) = self.refuses(endpoint) {
            return match how {
                NoRelay::Code(code) => format!(r#"{{"subsonic-response":{{"status":"failed","error":{{"code":{code},"message":"Unknown endpoint"}}}}}}"#).into_bytes(),
                NoRelay::NotFound => b"404 page not found".to_vec(),
            };
        }
        let user = match Relay::user(p) {
            Ok(user) => user,
            Err(e) => return e,
        };
        let dev = p.get("dev").cloned().unwrap_or_default();
        let mut hub = self.hub.lock();
        let bump = |hub: &mut Hub, room: &str| {
            hub.seq += 1;
            let seq = hub.seq;
            room_touched(hub, room, seq);
            self.wake();
        };
        match endpoint {
            "noriRemote.poll" => {
                let rooms = [format!("u:{user}")];
                let since = p.get("since").and_then(|s| s.parse::<u64>().ok());
                let mine = |hub: &Hub| -> Vec<Event> {
                    rooms
                        .iter()
                        .filter_map(|r| hub.rooms.get(r).map(|state| (r, state)))
                        .flat_map(|(r, state)| state.events.iter().map(move |e| (r, e)))
                        .filter(|(_, (seq, from, to, _))| since.is_some_and(|s| *seq > s) && *from != dev && to.as_ref().is_none_or(|t| *t == dev))
                        .map(|(r, (seq, from, _, body))| Event { seq: *seq, room: r.clone(), from: from.clone(), body: body.clone() })
                        .collect()
                };
                let answer = Answer {
                    seq: hub.seq,
                    you: dev.clone(),
                    rooms: rooms.iter().filter_map(|r| hub.rooms.get(r).map(|s| Room { room: r.clone(), members: s.members.clone() })).collect(),
                    events: if self.deaf.lock().as_ref() == Some(&dev) { Vec::new() } else { mine(&hub) },
                };
                json(answer)
            }
            "noriRemote.send" => {
                let out: Outgoing = serde_json::from_str(body.unwrap_or("{}")).unwrap();
                let room = out.room.clone().unwrap_or(format!("u:{user}"));
                let from = dev.clone();
                let seq = hub.seq + 1;
                let state = hub.rooms.entry(room.clone()).or_default();
                if let Some(s) = out.state {
                    // A device publishing in its account's room serves, polled or not yet.
                    if !state.members.iter().any(|m| m.id == from) {
                        let kind = serde_json::from_value(serde_json::Value::String(p["kind"].clone())).unwrap_or_default();
                        state.members.push(Member { id: from.clone(), name: p["name"].clone(), kind, state: None });
                    }
                    match state.members.iter_mut().find(|m| m.id == from) {
                        Some(m) => m.state = Some(s),
                        None => return subsonic_error("not a member"),
                    }
                }
                if let Some(b) = out.body {
                    state.events.push((seq, from, out.to, b));
                }
                bump(&mut hub, &room);
                json(serde_json::json!({ "seq": seq }))
            }
            "ping" | "star" | "unstar" => br#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#.to_vec(),
            _ => subsonic_error("not here"),
        }
    }
}

#[async_trait::async_trait]
impl Transport for Relay {
    async fn get(&self, url: String, _timeout_ms: u32) -> Result<TransportResponse, TransportError> {
        self.send(Exchange { url, ..Default::default() }).await
    }

    async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> {
        if request.url.starts_with("http://127.0.0.1:") {
            self.hub.lock().asked.push(format!("lan {}", request.url));
            if self.doors_refuse.load(Ordering::Relaxed) {
                return Err(TransportError::Failed { kind: FailureKind::Connect, detail: Some("refused".into()) });
            }
            let late = self.door_late.load(Ordering::Relaxed) && request.url.contains("noriRemote.poll");
            let relay = self.me.upgrade().unwrap();
            let answer = off_thread(Some(self.sim.busy()), move || relay.lan_exchange(&request)).await;
            if late {
                self.sim.sleep(Duration::from_millis(250)).await;
            }
            return answer;
        }
        let unreachable = || Err(TransportError::Failed { kind: FailureKind::Connect, detail: Some("unreachable".into()) });
        if let Some(body) = self.lrclib.lock().clone().filter(|_| request.url.starts_with("https://lrclib.net/api/get")) {
            return Ok(TransportResponse { status: 200, body: body.into_bytes(), headers: Vec::new() });
        }
        if self.down.load(Ordering::Relaxed) {
            return unreachable();
        }
        let Some(rest) = request.url.strip_prefix(&format!("{SERVER}/rest/")).filter(|_| !self.down.load(Ordering::Relaxed)) else {
            return unreachable();
        };
        let (endpoint, query) = rest.split_once('?').unwrap_or((rest, ""));
        let params: HashMap<String, String> = query.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), decode(v))).collect();
        self.hub.lock().asked.push(format!("{endpoint} {} {}", params.get("id").map_or("", String::as_str), params.get("dev").map_or("", String::as_str)));
        if endpoint == "noriRemote.poll" {
            if self.leave_late.load(Ordering::Relaxed) && params.get("serve").map(String::as_str) == Some("0") {
                self.hub.lock().asked.push(format!("leave on its way {}", params.get("dev").map_or("", String::as_str)));
                self.sim.sleep(Duration::from_millis(250)).await;
            }
            let late = params.get("serve").filter(|s| *s == "1").and_then(|_| {
                let mut late = self.late_poll.lock();
                late.take_if(|l| params.get("dev") == Some(&l.dev))
            });
            match late {
                Some(l) => {
                    l.caught.send(()).unwrap();
                    let (relay, sent) = (self.me.upgrade().unwrap(), params.clone());
                    // Sent, it arrives even if the device gives up waiting for the answer.
                    let busy = off_thread(None, move || {
                        let busy = l.go.recv().unwrap();
                        relay.arrived(&sent);
                        l.arrived.send(()).unwrap();
                        busy
                    })
                    .await;
                    drop(busy);
                }
                None => self.arrived(&params),
            }
            if !params.contains_key("since") {
                self.first_answer().await;
                if self.down.load(Ordering::Relaxed) {
                    return unreachable();
                }
            }
            if let (Some(since), Some("1")) = (params.get("since").and_then(|s| s.parse().ok()), params.get("hold").map(String::as_str)) {
                if let Ok(user) = Relay::user(&params) {
                    let dev = params.get("dev").map_or("", String::as_str);
                    self.news(since, &[format!("u:{user}")], dev).await;
                }
                if self.down.load(Ordering::Relaxed) {
                    return unreachable();
                }
            }
        }
        let json = match endpoint {
            "noriRemote.send" => self.lagged(params.get("dev").map_or("", String::as_str), request.json).await,
            _ => request.json,
        };
        let status = if matches!(self.refuses(endpoint), Some(NoRelay::NotFound)) { 404 } else { 200 };
        Ok(TransportResponse { status, body: self.answer(endpoint, &params, json.as_deref()), headers: Vec::new() })
    }

    fn address_changed(&self) {}

    fn network(&self) -> nori_core::transport::Network {
        if self.metered.load(Ordering::Relaxed) {
            nori_core::transport::Network::Metered
        } else {
            nori_core::transport::Network::Unmetered
        }
    }
}

/// `f` on a thread of its own, awaited as a request is: dropping the future gives it up. While `busy`,
/// the simulated clock waits for it.
async fn off_thread<T: Send + 'static>(busy: Option<Busy>, f: impl FnOnce() -> T + Send + 'static) -> T {
    let slot = Arc::new(Mutex::new((None, None::<Waker>)));
    let done = slot.clone();
    std::thread::spawn(move || {
        let v = f();
        let mut d = done.lock();
        d.0 = Some(v);
        if let Some(w) = d.1.take() {
            w.wake();
        }
        drop(d);
        drop(busy);
    });
    std::future::poll_fn(|cx| {
        let mut s = slot.lock();
        match s.0.take() {
            Some(v) => Poll::Ready(v),
            None => {
                s.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    })
    .await
}

/// One HTTP/1.1 exchange with a door on this machine; refused where no door listens, failed where the
/// door closed meanwhile.
impl Relay {
    /// `request` to a door over a kept connection, or a new one. A kept connection the door closed
    /// meanwhile (its idle time ran out) fails, and the request goes again on a new one, as a platform's
    /// HTTP client does: the door closes only a connection that sent it nothing.
    fn lan_exchange(&self, request: &Exchange) -> Result<TransportResponse, TransportError> {
        let rest = request.url.strip_prefix("http://127.0.0.1:").unwrap();
        let (port, target) = rest.split_at(rest.find('/').unwrap());
        let port: u16 = port.parse().unwrap();
        if port == nowhere().port() {
            return Err(TransportError::Failed { kind: FailureKind::Connect, detail: Some("nothing listens".into()) });
        }
        let kept = std::iter::from_fn(|| self.lan.lock().get_mut(&port).and_then(Vec::pop)).find(open);
        if let Some(Ok(answer)) = kept.map(|r| self.exchange_on(r, port, target, request)) {
            return Ok(answer);
        }
        let r = std::net::TcpStream::connect(("127.0.0.1", port)).map_err(|e| TransportError::Failed { kind: FailureKind::Connect, detail: Some(e.to_string()) })?;
        self.exchange_on(BufReader::new(r), port, target, request)
    }

    /// `request` for `target` over `r`, kept for the next once answered.
    fn exchange_on(&self, mut r: BufReader<std::net::TcpStream>, port: u16, target: &str, request: &Exchange) -> Result<TransportResponse, TransportError> {
        let (method, body) = request.json.as_deref().map_or(("GET", ""), |b| ("POST", b));
        let read = |e: std::io::Error| TransportError::Failed { kind: FailureKind::Interrupted, detail: Some(e.to_string()) };
        write!(r.get_mut(), "{method} {target} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}", body.len()).map_err(read)?;
        let mut line = String::new();
        r.read_line(&mut line).map_err(read)?;
        let Some(status) = line.split_whitespace().nth(1).and_then(|s| s.parse().ok()) else { return Err(read(std::io::ErrorKind::UnexpectedEof.into())) };
        let mut length = 0;
        loop {
            let mut h = String::new();
            r.read_line(&mut h).map_err(read)?;
            if h.trim().is_empty() {
                break;
            }
            if let Some(v) = h.strip_prefix("Content-Length: ") {
                length = v.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        r.read_exact(&mut body).map_err(read)?;
        self.lan.lock().entry(port).or_default().push(r);
        Ok(TransportResponse { status, body, headers: Vec::new() })
    }
}

/// A port of this machine where nothing answers: bound by this process for its whole run, never
/// accepting, so no test's door takes it; the relay meets a refused connection there.
fn nowhere() -> std::net::SocketAddr {
    static HELD: std::sync::OnceLock<std::net::TcpListener> = std::sync::OnceLock::new();
    HELD.get_or_init(|| std::net::TcpListener::bind("127.0.0.1:0").unwrap()).local_addr().unwrap()
}

/// Whether a kept connection is still open: nothing to read yet, and not ended by the door.
fn open(r: &BufReader<std::net::TcpStream>) -> bool {
    let c = r.get_ref();
    let _ = c.set_nonblocking(true);
    let waiting = matches!(c.peek(&mut [0]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
    let _ = c.set_nonblocking(false);
    waiting && r.buffer().is_empty()
}

/// What a device's discovery was asked to announce.
#[derive(Default)]
struct Announced(Mutex<Option<nori_core::remote::Announcement>>, std::sync::atomic::AtomicBool);

impl Discovery for Announced {
    fn announce(&self, door: Option<nori_core::remote::Announcement>) {
        *self.0.lock() = door;
    }

    fn browse(&self, on: bool) { self.1.store(on, Ordering::Relaxed); }
}

struct NoMarks;

impl StarsShown for NoMarks {
    fn moved(&self) {}
}

/// The ops a device's player was told to carry out.
struct Player(Mutex<Sender<Op>>);

impl RemotePlayer for Player {
    fn apply(&self, op: Op) {
        let _ = self.0.lock().send(op);
    }
}

struct Shown;

impl RemoteShown for Shown {
    fn marks_changed(&self) {}

    fn changed(&self) {}
}

fn ann() -> ServerConfig {
    ServerConfig { url: SERVER.into(), user: "ann".into(), password: "pw".into(), ..Default::default() }
}

/// Moves the test's clock until `ready`, for what does not tell a device's change notices (the relay's
/// own state).
fn eventually(relay: &Relay, what: &str, ready: impl Fn() -> bool) {
    relay.sim.until(what, || ready().then_some(()));
}

struct Device {
    sim: Arc<Native>,
    core: Arc<Core>,
    client: Arc<Client>,
    remote: Arc<Remote>,
    ops: Receiver<Op>,
}

impl Device {
    fn new(relay: &Arc<Relay>, config: ServerConfig, kind: DeviceKind, name: &str) -> Device {
        Device::found(relay, config, kind, name, None)
    }

    fn found(relay: &Arc<Relay>, config: ServerConfig, kind: DeviceKind, name: &str, discovery: Option<Arc<dyn Discovery>>) -> Device {
        Device::with(relay, config, kind, name, discovery, queue(Arc::default()))
    }

    fn with(relay: &Arc<Relay>, config: ServerConfig, kind: DeviceKind, name: &str, discovery: Option<Arc<dyn Discovery>>, session: Arc<nori_queue::Session>) -> Device {
        let core = Core::new(String::new(), "remote".into(), session).unwrap();
        core.configure(config).unwrap();
        let client = Client::new(core.clone(), relay.clone(), Default::default());
        client.set_profile(NetProfile { url: SERVER.into(), ..Default::default() });
        let (ops_to, ops) = channel();
        let (me, player, shown) = (RemoteMe { name: name.into(), kind }, Arc::new(Player(Mutex::new(ops_to))), Arc::new(Shown));
        let remote = Remote::with_tasks(client.clone(), me, player, shown, discovery, relay.sim.clone());

        relay.devices.lock().push(Arc::downgrade(&remote));
        Device { sim: relay.sim.clone(), core, client, remote, ops }
    }

    fn account(relay: &Arc<Relay>, kind: DeviceKind, name: &str) -> Device {
        Device::new(relay, ann(), kind, name)
    }

    /// An account's device whose app keeps its settings in `dir`; made again from the same
    /// `dir`, it is the same device after the app started again.
    fn kept(relay: &Arc<Relay>, dir: &nori_testdir::TempDir, kind: DeviceKind, name: &str) -> Device {
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&dir.path().join("app.db").to_string_lossy()).unwrap();
        prefs.remote_control = true;
        settings.put(prefs);
        Device::with(relay, ann(), kind, name, None, queue(settings))
    }

    /// Moves the test's clock until `ready` gives a value.
    fn until<T>(&self, what: &str, mut ready: impl FnMut(&Remote) -> Option<T>) -> T {
        self.sim.until(what, || ready(&self.remote))
    }

    fn told(&self) -> Op {
        self.sim.until("an op for the player", || self.ops.try_recv().ok())
    }

    fn playing(&self, ids: &[&str], start: u32) {
        let songs: Vec<Song> = ids.iter().map(|id| Song { id: id.to_string(), title: id.to_uppercase(), duration: 200, ..Default::default() }).collect();
        self.core.session.register(songs);
        self.core.session.set(ids.iter().map(|s| s.to_string()).map(ItemKey::own).collect(), Some(start), false, None);
        self.remote.clone().played(Playing { playing: true, position_ms: 5_000, index: None, volume: Some(40), ..Default::default() });
    }

    /// The player takes the queue handed here in `op`, its song still loading, and says so, later than it
    /// was told, as Android's does.
    fn took(&self, op: &Op) {
        let Op::Replace { songs, index, .. } = op else { panic!("not a queue: {op:?}") };
        self.core.session.register(songs.clone());
        self.core.session.set(songs.iter().map(|s| ItemKey::own(s.id.clone())).collect(), Some(*index), false, None);
        self.remote.clone().played(Playing { playing: false, index: Some(*index), ..Default::default() });
    }
}

#[test]
fn returning_here_does_not_wait_for_a_dead_device() {
    for action in ["wait", "play", "play, then the queue", "edit", "stop"] {
        let relay = Relay::new();
        let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
        phone.playing(&["s1", "s2"], 0);
        phone.remote.clone().serve(true);
        let ghost = phone.until("the phone published", |_| relay.hub.lock().rooms.values().flat_map(|r| &r.members).find(|m| m.id == phone.remote.id() && m.state.as_ref().is_some_and(|s| s.playing)).cloned());
        phone.remote.clone().stop();
        phone.remote.sent();
        relay.hub.lock().rooms.entry("u:ann".into()).or_default().members.push(ghost);
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        desk.queued(&["local"]);
        desk.remote.clone().serve(true);
        desk.remote.clone().watch(true);
        desk.until("the stale relay entry", |r| r.devices().into_iter().find(|d| d.id == phone.remote.id() && d.state.as_ref().is_some_and(|s| s.playing)));
        desk.remote.clone().watch(false);
        desk.remote.clone().pick(Some(phone.remote.id()));
        assert!(desk.remote.active().is_some());
        desk.remote.clone().pick(None);
        let picked_at = relay.sim.now_us();
        desk.until("the controls here", |r| r.active().is_none().then_some(()));
        assert!(relay.sim.now_us() - picked_at <= 3_000_000, "a dead device holds the controls no longer than a command shows");
        assert_eq!(desk.core.session.playlist(|p| p.ids().to_vec()), [ItemKey::own("local")], "the stored local queue remains usable");
        let request = || relay.hub.lock().rooms["u:ann"].events.iter().find_map(|(_, from, _, body)| match body {
            Body::Command { id, op } if from == &desk.remote.id() && matches!(op.as_ref(), Op::Transfer { to, .. } if to == &desk.remote.id()) => Some(*id),
            _ => None,
        });
        eventually(&relay, "the queue request", || request().is_some());
        let transfer = request();
        match action {
            "play" | "play, then the queue" | "stop" => {
                assert!(desk.remote.clone().pressed_here(Press::Play), "Play waits for the queue awaited");
                assert!(desk.remote.play_held());
            }
            "edit" => desk.queued(&["edited"]),
            _ => {},
        }
        if action == "play" {
            let pressed_at = relay.sim.now_us();
            assert!(matches!(desk.told(), Op::Play), "Play held plays here");
            assert_eq!(relay.sim.now_us() - pressed_at, 3_000_000, "held no longer than a command shows");
            assert!(!desk.remote.play_held());
        }
        if action == "stop" {
            // Neither the queue awaited nor the held Play keeps a stopping remote waiting.
            stop(&desk);
            relay.close();
            continue;
        }
        // A delayed response from the previous app instance must respect what happened here.
        let outgoing = Outgoing {
            to: Some(desk.remote.id()),
            body: Some(Body::Command { id: 999, op: Box::new(Op::Replace {
                songs: vec![Song::only_id("remote".into())], index: 0, position_ms: 5_000,
                play: false, order: None, shuffle: false, repeat: 0, transfer, listen: None, mix: None,
            }) }),
            ..Default::default()
        };
        relay.sim.run("a request", relay.send(Exchange {
            url: format!("{SERVER}/rest/noriRemote.send?u=ann&dev={}", phone.remote.id()),
            json: Some(serde_json::to_string(&outgoing).unwrap()), ..Default::default()
        })).unwrap();
        if action == "wait" {
            assert!(matches!(desk.told(), Op::Replace { songs, .. } if songs[0].id == "remote"));
        } else if action == "play, then the queue" {
            assert!(matches!(desk.told(), Op::Replace { songs, play: true, .. } if songs[0].id == "remote"), "the queue handed over plays");
            assert!(!desk.remote.play_held());
            relay.sim.pass(Duration::from_secs(4));
            assert!(desk.ops.try_recv().is_err(), "the held Play does not play here as well");
        } else {
            eventually(&relay, "the late queue refused", || relay.hub.lock().rooms["u:ann"].events.iter().any(|(_, from, _, body)| {
                from == &desk.remote.id() && matches!(body, Body::Ack { id: 999, refusal: Some(Refusal::Stale) })
            }));
            assert!(desk.ops.try_recv().is_err(), "a late handoff cannot replace local playback or edits");
        }
        relay.close();
    }
}

#[test]
fn active_discovery_follows_the_playing_device() {
    let relay = Relay::new();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1", "s2"], 1);
    desk.remote.clone().serve(true);
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    phone.queued(&["old"]);
    phone.remote.clone().discover_active(true);
    let mirror = phone.until("the desktop already playing", |r| r.active());
    assert_eq!((mirror.id, mirror.at, mirror.playing), (desk.remote.id(), Some(1), true));
    assert!(desk.ops.try_recv().is_err(), "discovering does not replace the desktop's queue");
    assert!(phone.ops.try_recv().is_err(), "discovering does not play the saved queue locally");
    relay.close();
}

/// Where the music plays, one answer for every client: another device mirrored outranks a plugin's
/// cast, which outranks this device.
#[test]
fn the_destination_ranks_mirror_cast_and_here() {
    use nori_core::destination::{destination, Casting, Destination};
    let speaker = || Some(Casting { device: "Speaker".into(), sink: true });
    assert_eq!(destination(None, None), Destination::Here, "remote control off");
    assert_eq!(destination(None, speaker()), Destination::Cast { device: "Speaker".into(), sink: true });
    let relay = Relay::new();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1", "s2"], 1);
    desk.remote.clone().serve(true);
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    assert_eq!(destination(Some(phone.remote.clone()), speaker()), Destination::Cast { device: "Speaker".into(), sink: true });
    phone.remote.clone().discover_active(true);
    phone.until("the desktop playing", |r| r.active());
    assert_eq!(destination(Some(phone.remote.clone()), speaker()), Destination::Mirroring { device: "Desk".into() });
    assert_eq!(destination(Some(desk.remote.clone()), None), Destination::Here);
    relay.close();
}

#[test]
fn only_the_device_playing_shows_a_song() {
    let relay = Relay::new();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let term = Device::account(&relay, DeviceKind::Terminal, "Term");
    // The phone and the terminal played before and keep their queues; the desk plays now.
    phone.queued(&["c"]);
    term.queued(&["b"]);
    desk.playing(&["a"], 0);
    for d in [&desk, &phone, &term] {
        d.remote.clone().serve(true);
        d.remote.clone().watch(true);
    }
    phone.remote.clone().discover_active(true);
    phone.until("the desk followed", |r| r.active());
    let now = |d: &Device, name: &str| d.until(name, |r| r.devices().into_iter().find(|x| x.name == name && x.state.is_some())).now.map(|e| e.id);
    assert_eq!(now(&phone, "Desk").as_deref(), Some("a"), "the device playing");
    assert_eq!(now(&phone, "Term"), None, "the terminal plays nothing");
    assert_eq!(now(&desk, "Phone"), None, "the phone plays nothing");
    assert_eq!(now(&desk, "Term"), None);
    assert_eq!(now(&term, "Phone"), None);
    relay.close();
}

/// A queue holding a song of another source (a profile of several): the device playing shows its seal
/// as that source has it, and a seal pressed for it elsewhere reaches that source, not the profile's own
/// song of the same id. An older device's seal, which names no source, stars the song its queue holds.
#[test]
fn a_seal_on_another_sources_song_reaches_that_source() {
    // A profile of several sources reaches other devices over the LAN alone.
    let relay = Relay::absent();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    let desk = Device::found(&relay, ann(), DeviceKind::Desktop, "Desk", Some(Arc::new(Announced::default())));
    let other = nori_core::settings::SavedServer { id: "acct2".into(), url: SERVER.into(), ..Default::default() };
    let source = phone.core.open_source(String::new(), other, relay.clone(), Default::default()).unwrap();
    let theirs = ItemKey { source: Some("acct2".into()), id: "s1".into() };
    phone.core.session.register(vec![
        Song { id: "s1".into(), title: "Own".into(), duration: 200, ..Default::default() },
        Song { id: "s1".into(), source: Some("acct2".into()), title: "Theirs".into(), duration: 200, ..Default::default() },
        Song { id: "s2".into(), source: Some("acct2".into()), title: "Only theirs".into(), duration: 200, ..Default::default() },
    ]);
    phone.core.session.set(vec![ItemKey::own("s1"), theirs.clone(), ItemKey { source: Some("acct2".into()), id: "s2".into() }], Some(0), false, None);
    relay.sim.run("a request", source.star(Starrable::Song, "s1".into(), true, Arc::new(NoMarks))).unwrap();
    phone.remote.clone().played(Playing { playing: true, position_ms: 5_000, index: None, volume: Some(40), ..Default::default() });
    phone.remote.clone().serve(true);
    let door = announced.0.lock().clone().expect("the door announced");
    desk.remote.clone().discover_active(true);
    desk.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    let m = desk.until("the queue", |r| r.active().filter(|m| m.rows.len() == 3));
    let starred = |m: &nori_core::remote::Mirror, key: &ItemKey| m.rows.iter().find(|r| nori_core::Keyed::key(&r.song) == *key).map(|r| r.song.starred);
    assert_eq!(starred(&m, &theirs), Some(true), "its source's seal");
    assert_eq!(starred(&m, &ItemKey::own("s1")), Some(false), "not the own song's of the same id");

    assert!(desk.remote.clone().star_where_playing(theirs.clone(), false));
    assert_eq!(phone.told(), Op::Star { id: "s1".into(), on: false, source: Some("acct2".into()) });
    assert_eq!(phone.remote.star_asked("s1".into(), Some("acct2".into())), Some(theirs.clone()));
    // An older device names the id alone: the song of the queue with it, where only one has it.
    assert_eq!(phone.remote.star_asked("s2".into(), None), Some(ItemKey { source: Some("acct2".into()), id: "s2".into() }));
    assert_eq!(phone.remote.star_asked("s1".into(), None), None, "two songs of the queue have it");
    assert_eq!(phone.remote.star_asked("elsewhere".into(), None), Some(ItemKey::own("elsewhere")), "one the queue does not hold: the profile's own, as before");
    relay.close();
}

#[test]
fn a_like_where_the_music_plays_shows_on_every_page() {
    let relay = Relay::new();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    desk.playing(&["a", "b"], 0);
    desk.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    phone.remote.clone().discover_active(true);
    phone.until("the desk followed", |r| r.active());
    let sealed = |d: &Device, id: &str| d.core.starred(Starrable::Song, id, false);
    // Liked from the phone's player, starred on the desk: the phone's pages show it as well.
    assert!(phone.remote.clone().star_where_playing(nori_core::ItemKey::own("a"), true));
    assert!(sealed(&phone, "a"));
    // Liked on the desk: the phone hears it in the desk's queue.
    relay.sim.run("a request", desk.client.star(Starrable::Song, "b".into(), true, Arc::new(NoMarks))).unwrap();
    phone.until("the desk's like", |_| sealed(&phone, "b").then_some(()));
    relay.close();
}

#[test]
fn active_discovery_respects_local_controls_and_visibility() {
    for case in ["hidden", "picked here", "playing here", "paused peer"] {
        let relay = Relay::new();
        let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
        phone.remote.clone().discover_active(true);
        match case {
            "hidden" => phone.remote.clone().sight(Sight::Nothing),
            "picked here" => phone.remote.clone().pick(None),
            "playing here" => phone.playing(&["own"], 0),
            _ => {}
        }
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        if case == "paused peer" { desk.queued(&["s1"]); } else { desk.playing(&["s1"], 0); }
        desk.remote.clone().serve(true);
        phone.remote.clone().watch(true);
        phone.until(case, |r| r.devices().into_iter().find(|d| d.name == "Desk").and_then(|d| d.state));
        assert!(phone.remote.active().is_none(), "{case}");
        relay.close();
    }
}

/// The search for a playing device goes on once this device's own music stops, or the device it
/// showed is gone, while the app stays on screen.
#[test]
fn active_discovery_resumes_while_the_app_stays_on_screen() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    phone.remote.clone().discover_active(true);
    phone.playing(&["own"], 0);
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1"], 0);
    desk.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    phone.until("the desk heard", |r| r.devices().into_iter().find(|d| d.name == "Desk").and_then(|d| d.state));
    assert!(phone.remote.active().is_none(), "music playing here keeps the player on this device");

    phone.remote.clone().played(Playing { playing: false, position_ms: 6_000, ..Default::default() });
    phone.until("the desk followed after the pause", |r| r.active().filter(|m| m.name == "Desk"));

    phone.remote.clone().watch(false);
    desk.remote.clone().stop();
    phone.until("the desk gone", |r| r.active().is_none().then_some(()));
    let term = Device::account(&relay, DeviceKind::Terminal, "Term");
    term.playing(&["s2"], 0);
    term.remote.clone().serve(true);
    phone.until("the next device playing", |r| r.active().filter(|m| m.name == "Term"));
    relay.close();
}

#[test]
fn active_discovery_uses_lan_without_a_relay() {
    let relay = Relay::absent();
    let announced = Arc::new(Announced::default());
    let desk = Device::found(&relay, ann(), DeviceKind::Desktop, "Desk", Some(announced.clone()));
    desk.playing(&["s1", "s2"], 1);
    desk.remote.clone().serve(true);
    let door = announced.0.lock().clone().unwrap();
    let browsing = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(browsing.clone()));
    phone.remote.clone().discover_active(true);
    assert!(browsing.1.load(Ordering::Relaxed));
    phone.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    let mirror = phone.until("the playing LAN device", |r| r.active());
    assert_eq!((mirror.id, mirror.at), (desk.remote.id(), Some(1)));
    assert!(!browsing.1.load(Ordering::Relaxed), "after discovery only the active device is followed");
    relay.close();
}

#[test]
fn a_restarted_device_publishes_a_newer_instance() {
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-restart");
    let first = Device::kept(&relay, &dir, DeviceKind::Desktop, "Desk");
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    first.playing(&["s1", "s2"], 0);
    first.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    let before = phone.until("the first process", |r| r.devices().into_iter().find(|d| d.name == "Desk").and_then(|d| d.state));
    let id = first.remote.id();
    eventually(&relay, "the device id is stored", || first.core.session.settings.app_value("remoteDeviceId.desktop.0").as_deref() == Some(&id));
    first.remote.clone().stop();
    let second = Device::kept(&relay, &dir, DeviceKind::Desktop, "Desk");
    assert_eq!(second.remote.id(), id);
    second.playing(&["s1", "s2"], 1);
    second.remote.clone().serve(true);
    let after = phone.until("the restarted process", |r| r.devices().into_iter().find(|d| d.id == id).and_then(|d| d.state).filter(|s| s.index == Some(1)));
    assert!(after.instance.unwrap() > before.instance.unwrap());
    relay.close();
}

#[test]
fn clients_over_one_app_database_are_devices_of_their_own() {
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-shared-db");
    let old = {
        let settings = nori_core::settings_store::Settings::new();
        settings.open(&dir.path().join("app.db").to_string_lossy()).unwrap();
        settings.app_db().unwrap().lock().execute("INSERT INTO app_kv(key, value) VALUES('remoteDeviceId', 'old')", []).unwrap();
        "old".to_string()
    };
    let desk = Device::kept(&relay, &dir, DeviceKind::Desktop, "Mac");
    let terminal = Device::kept(&relay, &dir, DeviceKind::Terminal, "Mac");
    let second = Device::kept(&relay, &dir, DeviceKind::Desktop, "Mac");
    let ids = [desk.remote.id(), terminal.remote.id(), second.remote.id()];
    assert_eq!(ids[0], old, "the first client keeps the id the app had");
    assert!(ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2], "{ids:?}");

    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    for d in [&desk, &terminal, &second] {
        d.remote.clone().serve(true);
    }
    phone.remote.clone().watch(true);
    for id in &ids {
        relay.list(id, Some(DeviceState { playing: false, ..Default::default() }));
    }
    phone.until("the three", |r| (r.devices().len() == 3).then_some(()));
    phone.remote.clone().send(terminal.remote.id(), Op::Pause);
    assert_eq!(terminal.told(), Op::Pause);
    phone.remote.clone().send(desk.remote.id(), Op::Next);
    assert_eq!(desk.told(), Op::Next);
    assert!(terminal.ops.try_recv().is_err() && second.ops.try_recv().is_err(), "only the device asked carries it out");

    // Stopped, its id is free for the next copy of its kind.
    second.remote.clone().stop();
    let again = Device::kept(&relay, &dir, DeviceKind::Desktop, "Mac");
    assert_eq!(again.remote.id(), ids[2]);
    relay.close();
}

#[test]
fn a_handoff_counts_one_listen() {
    use nori_core::scrobble::TrackChange;

    for (heard, pull) in [(120_000, true), (300_000, true), (120_000, false), (300_000, false)] {
        let relay = Relay::new();
        let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        phone.playing(&["long"], 0);
        let song = Song { id: "long".into(), duration: 600, ..Default::default() };
        phone.core.session.register(vec![song]);
        let now = relay.sim.now_us() / 1_000;
        let started = nori_core::db::now_ms() - heard;
        phone.core.session.scrobble_track(Some(ItemKey::own("long")), TrackChange::Moved, true, now - heard, started, 0);
        phone.remote.clone().serve(true);
        desk.remote.clone().watch(true);
        desk.until("the phone", |r| r.devices().into_iter().find(|d| d.name == "Phone"));
        if pull {
            desk.remote.clone().send(phone.remote.id(), Op::Transfer { to: desk.remote.id(), listen_handoff: true });
        } else {
            desk.playing(&["other"], 0);
            desk.remote.clone().serve(true);
            phone.remote.clone().watch(true);
            phone.until("the desk", |r| r.devices().into_iter().find(|d| d.name == "Desk"));
            phone.remote.clone().hand_over(desk.remote.id());
        }
        let Op::Replace { songs, .. } = desk.told() else { panic!("handed queue") };
        assert_eq!(phone.told(), Op::Pause);
        desk.core.session.register(songs);
        let now = relay.sim.now_us() / 1_000;
        phone.core.session.scrobble_playing(false, now);
        desk.core.session.scrobble_track(Some(ItemKey::own("long")), TrackChange::Moved, true, now, nori_core::db::now_ms(), 0);
        let donor = phone.core.session.scrobble_track(None, TrackChange::Ended, false, now, nori_core::db::now_ms(), 0);
        let receiver = desk.core.session.scrobble_track(None, TrackChange::Ended, false, now + heard, nori_core::db::now_ms() + heard, 0);
        assert_eq!(donor.counted, None, "the old device no longer owns the listen");
        assert_eq!(receiver.counted.map(|s| s.id).as_deref(), Some("long"), "time heard on both devices qualifies");
        assert_eq!(receiver.counted_at, started, "the original start belongs to the same listen");
        desk.core.session.settings.writer.flush();
        assert!(phone.core.history_recent(10, None, true).unwrap().0.is_empty(), "the donor does not record the listen again");
        let history = desk.core.history_recent(10, None, true).unwrap().0;
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].started_ms, started);
        assert!(history[0].heard_ms >= 2 * heard);
        relay.close();
    }
}

#[test]
fn a_handoff_during_a_mix_carries_it_on() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let session = &phone.core.session;
    session.settings.open("").unwrap();
    let mut prefs = session.settings.current().unwrap();
    prefs.crossfade_sec = 6;
    session.settings.put(prefs);
    phone.playing(&["s1", "s2", "s3"], 1);
    session.planner.transition_window(
        ["s1", "s2", "s3"].into_iter().map(|id| nori_player::transitions::WindowSong { id: ItemKey::own(id), duration_ms: 200_000, ..Default::default() }).collect(),
        false,
    );
    let plan = session.planner.plan_for(&ItemKey::own("s1")).expect("a crossfade out of s1");
    // Three seconds into the crossfade: s2 is the song shown, s1's ending still sounds.
    phone.remote.clone().played(Playing {
        playing: true,
        mixing: true,
        mix_from: Some(0),
        mix_position_ms: 197_000,
        mix_rate: 1.0,
        position_ms: 3_000,
        index: Some(1),
        volume: Some(40),
        ..Default::default()
    });
    phone.remote.clone().serve(true);
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.name == "Phone"));

    desk.remote.clone().send(phone.remote.id(), Op::Transfer { to: desk.remote.id(), listen_handoff: true });
    match desk.told() {
        Op::Replace { index, position_ms, mix, .. } => {
            assert_eq!(index, 0, "the song mixed out of goes on");
            assert!((197_000..198_000).contains(&position_ms), "where it was heard, at {position_ms}");
            assert_eq!(mix.map(|m| (m.from, m.into)), Some((0, "s2".to_string())));
        }
        op => panic!("{op:?}"),
    }
    assert_eq!(desk.core.session.planner.plan_for(&ItemKey::own("s1")), Some(plan), "the desk mixes on by the phone's plan");
    relay.close();
}

#[test]
fn two_devices_control_each_other_through_the_relay() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2", "s3"], 1);
    phone.remote.clone().serve(true);
    desk.remote.clone().watch(true);

    let state = desk.until("the phone's state", |r| r.devices().into_iter().find(|d| d.name == "Phone").and_then(|d| d.state));
    assert_eq!((state.index, state.playing, state.volume), (Some(1), true, Some(40)));
    assert_eq!(state.entries.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["S1", "S2", "S3"]);
    let phone_id = phone.remote.id();

    desk.remote.clone().send(phone_id.clone(), Op::Next);
    assert_eq!(phone.told(), Op::Next);
    // The song the player says it arrived on is the one shown, before the queue's own current moves.
    phone.remote.clone().played(Playing { playing: true, position_ms: 0, index: Some(2), volume: Some(40), ..Default::default() });
    let moved = desk.until("the next song", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state).filter(|s| s.index == Some(2)));
    assert_eq!(moved.entries.iter().find(|e| Some(e.index) == moved.index).map(|e| e.title.as_str()), Some("S3"));

    // An edit made against a queue that changed since is refused, and the controller is told.
    let stale = state.rev;
    phone.core.session.remove(2, 3);
    phone.remote.clone().played(Playing { playing: true, position_ms: 6_000, index: None, volume: Some(40), ..Default::default() });
    desk.remote.clone().send(phone_id.clone(), Op::Remove { index: 0, rev: stale });
    let refused = desk.until("the refusal", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.refused));
    assert_eq!(refused, Refusal::Stale);
    assert!(phone.ops.try_recv().is_err(), "nothing done");
    let fresh = desk.until("the new queue", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state).filter(|s| s.rev != stale));
    desk.remote.clone().send(phone_id.clone(), Op::Remove { index: 0, rev: fresh.rev });
    assert_eq!(phone.told(), Op::Remove { index: 0, rev: fresh.rev });

    // Playing here: the phone hands over its queue and position, then pauses.
    desk.remote.clone().send(phone_id.clone(), Op::Transfer { to: desk.remote.id(), listen_handoff: true });
    match desk.told() {
        Op::Replace { songs, index, position_ms, play, .. } => {
            assert_eq!(songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s1", "s2"]);
            assert_eq!(index, 1);
            assert!(play && position_ms >= 6_000, "at {position_ms}");
        }
        op => panic!("{op:?}"),
    }
    assert_eq!(phone.told(), Op::Pause);

    // And back: the desk sends what it plays to the phone.
    desk.playing(&["s4"], 0);
    desk.remote.clone().hand_over(phone_id.clone());
    assert!(matches!(phone.told(), Op::Replace { songs, index: 0, play: true, .. } if songs[0].id == "s4"));
    assert_eq!(desk.told(), Op::Pause);

    // Not serving any more: the phone leaves the list.
    phone.remote.clone().serve(false);
    desk.until("the phone gone", |r| r.devices().iter().all(|d| d.id != phone_id).then_some(()));
    relay.close();
}

/// A device listed at the relay hears it: paused, with nothing on its screen, on a metered network, it
/// still asks again as each poll is answered, so what another device asks of it arrives at once.
#[test]
fn out_of_sight_on_mobile_data_a_paused_device_hears_the_relay() {
    let relay = Relay::new();
    relay.metered.store(true, Ordering::Relaxed);
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().played(Playing { playing: false, position_ms: 5_000, volume: Some(40), ..Default::default() });
    phone.remote.clone().serve(true);
    desk.remote.clone().serve(true);
    phone.remote.clone().sight(Sight::Nothing);
    relay.sim.pass(Duration::from_secs(240));
    let id = phone.remote.id();
    assert!(relay.parked(&id), "its poll is held");
    desk.remote.clone().send(id, Op::Play);
    relay.sim.pass(Duration::from_secs(1));
    assert_eq!(phone.ops.try_recv().ok(), Some(Op::Play), "asked to play, it hears within a second");
    phone.remote.stop();
    desk.remote.stop();
    relay.close();
}

/// Paused past the engine's long pause with the app out of sight, a device polls the relay no more, so
/// the phone sleeps; playing again or coming on screen, it polls again.
/// A phone paused out of sight past the long pause, its relay poll stopped and left.
fn gone_idle(relay: &Arc<Relay>) -> Device {
    relay.holds_end.store(true, Ordering::Relaxed);
    let phone = Device::account(relay, DeviceKind::Phone, "Phone");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().played(Playing { playing: false, position_ms: 5_000, volume: Some(40), ..Default::default() });
    phone.remote.clone().serve(true);
    phone.remote.clone().sight(Sight::Notification);
    phone
}

/// Not polling the relay, a device is not listed there: what it plays changing by itself (its volume)
/// does not list it again. Woken, it is listed and hears the commands sent to it.
#[test]
fn a_device_that_stopped_polling_stays_unlisted_until_woken() {
    let relay = Relay::new();
    let phone = gone_idle(&relay);
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.remote.clone().watch(true);
    let id = phone.remote.id();
    let in_room = || relay.hub.lock().rooms.values().flat_map(|r| &r.members).any(|m| m.id == id);
    relay.sim.pass(Duration::from_millis(IDLE_RELEASE_MS as u64 + u64::from(HOLD_MS)));
    eventually(&relay, "the phone left", || !in_room());
    phone.remote.clone().volume_changed(Some(70));
    relay.sim.pass(Duration::from_secs(5));
    assert!(!in_room(), "listed again with no poll to hear it");
    assert!(desk.remote.devices().iter().all(|d| d.id != id), "shown to the desk");

    phone.remote.clone().played(Playing { playing: true, position_ms: 5_000, volume: Some(70), ..Default::default() });
    desk.until("the phone back", |r| r.devices().into_iter().find(|d| d.id == id).and_then(|d| d.state));
    desk.remote.clone().send(id.clone(), Op::Pause);
    assert_eq!(phone.told(), Op::Pause);
    relay.close();
}

/// The leave said as a device stopped polling reaches the relay late, after the device woke: it stays
/// listed. A Play sent as it stopped is played once it woke, and once only.
#[test]
fn a_late_leave_does_not_unlist_a_device_woken_meanwhile() {
    let relay = Relay::new();
    let phone = gone_idle(&relay);
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.remote.clone().watch(true);
    let id = phone.remote.id();
    relay.leave_late.store(true, Ordering::Relaxed);
    relay.sim.pass(Duration::from_millis(IDLE_RELEASE_MS as u64 - 1_000));
    let on_way = format!("leave on its way {id}");
    eventually(&relay, "the leave on its way", || relay.asked().contains(&on_way));
    desk.remote.clone().send(id.clone(), Op::Play);
    let woke = relay.asked().len();
    phone.remote.clone().sight(Sight::Screen);
    assert_eq!(phone.told(), Op::Play);
    desk.until("the phone listed", |r| r.devices().into_iter().find(|d| d.id == id).and_then(|d| d.state));
    relay.sim.pass(Duration::from_secs(5));
    assert!(phone.ops.try_recv().is_err(), "played twice");
    let asked = relay.asked()[woke..].to_vec();
    let polled = asked.iter().position(|a| *a == format!("noriRemote.poll  {id}")).unwrap();
    assert!(!asked[polled..].contains(&format!("left {id}")), "the late leave unlisted the woken phone: {asked:?}");
    relay.close();
}

#[test]
fn paused_past_the_long_pause_out_of_sight_a_device_stops_polling() {
    for woken_by in ["playing", "the app on screen"] {
        let relay = Relay::new();
        relay.holds_end.store(true, Ordering::Relaxed);
        let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
        phone.playing(&["s1", "s2"], 0);
        phone.remote.clone().played(Playing { playing: false, position_ms: 5_000, volume: Some(40), ..Default::default() });
        phone.remote.clone().serve(true);
        phone.remote.clone().sight(Sight::Notification);
        let id = phone.remote.id();
        relay.sim.pass(Duration::from_millis(IDLE_RELEASE_MS as u64 - 60_000));
        assert!(relay.parked(&id), "{woken_by}: polled while paused a short while");

        relay.sim.pass(Duration::from_millis(60_000 + u64::from(HOLD_MS)));
        assert!(!relay.parked(&id), "{woken_by}: no poll held once the long pause passed");
        let asked = phone.polls(&relay);
        relay.sim.pass(Duration::from_secs(600));
        assert_eq!(phone.polls(&relay), asked, "{woken_by}: nor asked again");

        match woken_by {
            "playing" => phone.remote.clone().played(Playing { playing: true, position_ms: 5_000, volume: Some(40), ..Default::default() }),
            _ => phone.remote.clone().sight(Sight::Screen),
        }
        relay.sim.pass(Duration::from_secs(1));
        assert!(relay.parked(&id), "{woken_by}: polled again");
        relay.close();
    }
}

#[test]
fn library_discovery_follows_the_foreground_while_playing() {
    let relay = Relay::absent();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.core.session.settings.open("").unwrap();
    phone.remote.clone().serve(true);
    phone.playing(&["s1"], 0);
    assert!(announced.1.load(Ordering::Relaxed), "a playing client can find peers for favorite updates");
    phone.remote.clone().sight(Sight::Nothing);
    assert!(!announced.1.load(Ordering::Relaxed), "background playback adds no discovery listener");
    phone.remote.clone().sight(Sight::Screen);
    assert!(announced.1.load(Ordering::Relaxed));
    phone.remote.stop();
    relay.close();
}

#[test]
fn nearby_favorites_update_without_playback_commands() {
    let relay = Relay::absent();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.core.session.settings.open("").unwrap();
    phone.remote.clone().serve(true);
    let door = announced.0.lock().clone().expect("the door announced");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.core.session.settings.open("").unwrap();
    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.state.is_some()));
    for kind in [Starrable::Song, Starrable::Album, Starrable::Artist] {
        for on in [true, false] {
            relay.sim.run("a request", desk.client.star(kind, "s1".into(), on, Arc::new(NoMarks))).unwrap();
            phone.until("the favorite change", |_| {
                (phone.core.starred(kind, "s1", !on) == on).then_some(())
            });
            assert!(phone.ops.try_recv().is_err(), "library changes do not reach the player");
        }
    }
    assert_eq!(relay.asked_for("star"), 3, "only the three local writes reach the server");
    assert_eq!(relay.asked_for("unstar"), 3, "received marks do not repeat server writes");
    let mut prefs = phone.core.session.settings.current().unwrap();
    prefs.remote_control = false;
    phone.core.session.settings.put(prefs);
    desk.remote.clone().send(phone.remote.id(), Op::LibraryMarks { marks: vec![nori_remote::wire::LibraryMark { kind: Starrable::Song, id: "blocked".into(), on: true, source: None }] });
    desk.until("disabled favorites refused", |r| r.devices().into_iter().find(|d| d.id == phone.remote.id() && d.refused == Some(Refusal::NotAllowed)));
    assert!(!phone.core.starred(Starrable::Song, "blocked", false));
    desk.remote.stop();
    phone.remote.stop();
    relay.close();
}

#[test]
fn nearby_devices_need_no_relay() {
    let relay = Relay::absent();
    let ann = |password: &str| ServerConfig { url: SERVER.into(), user: "ann".into(), password: password.into(), ..Default::default() };
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann("pw"), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let door = announced.0.lock().clone().expect("the door announced");
    let txt = || door.txt.clone();

    // Another account's device on the network does not list the door.
    let other = Device::new(&relay, ServerConfig { user: "bob".into(), ..ann("pw") }, DeviceKind::Desktop, "Bob");
    other.remote.clone().watch(true);
    other.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, txt());
    assert!(other.remote.devices().is_empty());

    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, txt());
    let seen = desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.state.is_some()));
    assert!(seen.nearby && seen.name == "Phone");
    desk.remote.clone().send(seen.id.clone(), Op::Pause);
    assert_eq!(phone.told(), Op::Pause);
    let through_relay = format!("noriRemote.send  {}", desk.remote.id());
    assert!(!relay.asked().contains(&through_relay), "the command went to the door, not the relay");

    // Mirrored with the picker closed: its door is still followed, and its whole queue read through it.
    desk.remote.clone().watch(false);
    desk.remote.clone().pick(Some(seen.id.clone()));
    phone.remote.clone().played(Playing { playing: false, position_ms: 9_000, index: None, volume: None, ..Default::default() });
    desk.until("the phone's newer word", |r| r.active().filter(|m| m.position_ms == 9_000 && m.rows.len() == 2));

    // The door seen again (mDNS reports it once per network interface) is still followed by the one poller.
    let first_polls = || relay.asked().iter().filter(|a| a.starts_with("lan ") && a.contains("noriRemote.poll") && !a.contains("since=")).count();
    let before = first_polls();
    for _ in 0..3 {
        desk.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, txt());
    }
    phone.remote.clone().played(Playing { playing: true, position_ms: 1_000, index: None, volume: None, ..Default::default() });
    desk.until("the phone playing", |r| r.active().filter(|m| m.playing));
    assert_eq!(first_polls(), before, "no poller started over");

    // Seen at an address of this machine's no door answers at (another network interface): the phone is
    // still followed where it answers.
    desk.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], nowhere().port(), txt());
    phone.remote.clone().played(Playing { playing: false, position_ms: 3_000, index: None, volume: None, ..Default::default() });
    desk.until("the phone paused", |r| r.active().filter(|m| !m.playing));
    phone.remote.clone().played(Playing { playing: true, position_ms: 4_000, index: None, volume: None, ..Default::default() });
    desk.until("the phone playing again", |r| r.active().filter(|m| m.playing));

    // Its word comes late through the door; its clock, learned there at once, says when it was heard.
    relay.door_late.store(true, Ordering::Relaxed);
    let said_before = relay.sim.now_us();
    phone.remote.clone().played(Playing { playing: true, position_ms: 12_000, index: None, volume: None, ..Default::default() });
    let said_after = relay.sim.now_us();
    let m = desk.until("the phone's place", |r| r.active().filter(|m| m.playing && m.position_ms >= 12_000));
    let now = relay.sim.now_us();
    let earliest = heard_at(12_000, said_after, now) - 5;
    let latest = heard_at(12_000, said_before, now) + 5;
    assert!((earliest..=latest).contains(&m.position_at(now)), "the desk shows {} ms outside the heard interval {earliest}..={latest}", m.position_at(now));
    relay.door_late.store(false, Ordering::Relaxed);

    // A device of the same user with an old password is not shown the door.
    let stranger = Device::new(&relay, ann("old"), DeviceKind::Desktop, "Old");
    stranger.remote.clone().watch(true);
    stranger.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, txt());
    assert!(stranger.remote.devices().is_empty(), "the announced account tag differs");
}

/// A plain Navidrome, however it refuses the relay: two devices list each other by their doors, one moves
/// its playback to the other and controls it there, the mirrored playhead following what the other's
/// player says.
#[test]
fn nearby_playback_is_moved_and_controlled_without_a_relay() {
    for how in [NoRelay::Code(0), NoRelay::Code(70), NoRelay::NotFound] {
        let relay = Relay::without(how);
        let made = |kind, name: &str| {
            let announced = Arc::new(Announced::default());
            let d = Device::found(&relay, ann(), kind, name, Some(announced.clone()));
            d.remote.clone().serve(true);
            d.remote.clone().watch(true);
            d.until(&format!("{how:?}: no relay"), |r| (r.relay() == RelaySupport::Unsupported).then_some(()));
            let door = announced.0.lock().clone().expect("a door");
            (d, door)
        };
        let ((phone, phone_door), (desk, desk_door)) = (made(DeviceKind::Phone, "Phone"), made(DeviceKind::Desktop, "Desk"));
        desk.playing(&["s1", "s2", "s3"], 0);
        for (d, door) in [(&desk, phone_door), (&phone, desk_door)] {
            d.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
        }
        let (phone_id, desk_id) = (phone.remote.id(), desk.remote.id());
        for (d, other, name) in [(&desk, &phone_id, "Phone"), (&phone, &desk_id, "Desk")] {
            let seen = d.until(&format!("{how:?}: {name} listed"), |r| r.devices().into_iter().find(|d| d.id == *other && d.state.is_some()));
            assert!(seen.nearby && seen.name == name, "{how:?}: {name}");
        }

        // The desk moves its playback to the phone and follows it there.
        desk.remote.clone().pick(Some(phone_id.clone()));
        let queue = phone.told();
        match &queue {
            Op::Replace { songs, index, position_ms, play, .. } => {
                assert_eq!(songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s1", "s2", "s3"], "{how:?}");
                assert!((*index, *play) == (0, true) && *position_ms >= 5_000, "{how:?}: {index} {play} {position_ms}");
            }
            op => panic!("{how:?}: {op:?}"),
        }
        assert_eq!(desk.told(), Op::Pause, "{how:?}");
        phone.took(&queue);
        desk.remote.clone().played(Playing { playing: false, position_ms: 5_000, ..Default::default() });
        desk.remote.clone().watch(false);

        // The phone's player says `playing` at `position_ms` of song `at`: the desk's mirror takes that
        // word, and its playhead runs on from it, or stands.
        let follows = |what: &str, at: u32, playing: bool, position_ms: i64| {
            let said = relay.sim.now_us();
            phone.remote.clone().played(Playing { playing, position_ms, index: Some(at), ..Default::default() });
            desk.until(&format!("{how:?}: {what}"), |r| r.active().filter(|m| m.playing == playing && m.at == Some(at) && m.position_ms == position_ms));
            relay.sim.pass(Duration::from_secs(3));
            let m = desk.remote.active().expect("still mirrored");
            assert_eq!((m.id.as_str(), m.rows[at as usize].song.id.as_str()), (phone_id.as_str(), ["s1", "s2", "s3"][at as usize]), "{how:?}: {what}");
            let now = relay.sim.now_us();
            let heard = if playing { heard_at(position_ms, said, now) } else { position_ms };
            let off = m.position_at(now) - heard;
            assert!(off.abs() <= 10, "{how:?}: {what}: {off} ms off");
        };
        follows("playing there", 0, true, 5_200);

        let controlled = |op: Op| {
            desk.remote.clone().send(phone_id.clone(), op.clone());
            assert_eq!(phone.told(), op, "{how:?}");
        };
        controlled(Op::Pause);
        follows("paused", 0, false, 8_300);
        controlled(Op::Play);
        follows("resumed", 0, true, 8_350);
        controlled(Op::Seek { ms: 90_000 });
        follows("sought", 0, true, 90_040);
        controlled(Op::Next);
        follows("skipped", 1, true, 120);

        assert!(!relay.asked().iter().any(|a| a.starts_with("noriRemote.send")), "{how:?}: a command went to the relay");
        relay.close();
    }
}

/// mDNS says a door went away of a device still there (an announcement missed while the network slept):
/// the device mirrored through it stays mirrored while its door answers, and goes once it does not.
#[test]
fn a_mirrored_door_whose_announcement_went_stays_while_it_answers() {
    let relay = Relay::absent();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let door = announced.0.lock().clone().expect("the door announced");
    let phone_id = phone.remote.id();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, door.txt.clone());
    desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.id == phone_id && d.state.is_some()));
    desk.remote.clone().watch(false);
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored", |r| r.active().filter(|m| m.playing));

    desk.remote.clone().lan_lost(door.name.clone());
    assert_eq!(desk.remote.active().map(|m| m.id), Some(phone_id.clone()), "still mirrored");
    phone.remote.clone().played(Playing { playing: false, position_ms: 9_000, index: None, volume: None, ..Default::default() });
    desk.until("the phone's newer word", |r| r.active().filter(|m| !m.playing && m.position_ms == 9_000));

    stop(&phone);
    desk.until("the phone gone", |r| r.active().is_none().then_some(()));
    assert!(desk.remote.devices().is_empty());
    relay.close();
}

/// A door whose announcement went that nothing follows leaves the devices at once.
#[test]
fn a_door_whose_announcement_went_leaves_the_picker_once_closed() {
    let relay = Relay::absent();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.remote.clone().serve(true);
    let door = announced.0.lock().clone().expect("the door announced");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, door.txt.clone());
    desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.state.is_some()));

    desk.remote.clone().lan_lost(door.name.clone());
    assert_eq!(desk.remote.devices().len(), 1, "listed while the open picker follows it");
    desk.remote.clone().watch(false);
    assert!(desk.remote.devices().is_empty(), "gone once nothing follows it");
    relay.close();
}

#[test]
fn a_server_without_the_relay_is_asked_again_only_by_a_picker() {
    let relay = Relay::absent();
    let dir = nori_testdir::TempDir::new("remote-no-relay");
    let phone = Device::kept(&relay, &dir, DeviceKind::Phone, "Phone");
    phone.until("the answer", |r| (r.relay() == RelaySupport::Unsupported).then_some(()));
    let asked = || relay.asked().iter().filter(|a| a.starts_with("noriRemote.")).count();
    assert_eq!(asked(), 1, "one probe");

    // Serving, watching and playing go on without the relay.
    phone.playing(&["s1"], 0);
    phone.remote.clone().watch(true);
    phone.until("the picker's probe", |_| (asked() == 2).then_some(()));
    phone.remote.clone().serve(true);
    phone.remote.clone().watch(false);
    phone.remote.clone().serve(false);
    phone.remote.clone().send("elsewhere".into(), Op::Pause);
    assert_eq!(asked(), 2, "nothing more asked of a server that has no relay");
}

#[test]
fn a_picker_opened_asks_again_whether_the_server_relays() {
    let relay = Relay::absent();
    let dir = nori_testdir::TempDir::new("remote-no-relay");
    let phone = Device::kept(&relay, &dir, DeviceKind::Phone, "Phone");
    phone.until("the answer", |r| (r.relay() == RelaySupport::Unsupported).then_some(()));
    let asked = || relay.asked().iter().filter(|a| a.starts_with("noriRemote.")).count();

    phone.remote.clone().watch(true);
    phone.until("asked again", |_| (asked() == 2).then_some(()));
    phone.remote.clone().watch(false);
    assert_eq!(phone.remote.relay(), RelaySupport::Unsupported);

    // The server gained the relay: the next opening finds it, and the picker follows the account's devices.
    *relay.absent.lock() = None;
    phone.remote.clone().watch(true);
    phone.until("the relay", |r| (r.relay() == RelaySupport::Supported).then_some(()));
    phone.until("polling", |_| (phone.polls(&relay) >= 3).then_some(()));
    relay.close();
}

/// A picker opened again while the last opening's answer is still on its way asks once more after it.
#[test]
fn a_picker_opened_during_an_answer_asks_again() {
    let relay = Relay::absent();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    phone.until("the answer", |r| (r.relay() == RelaySupport::Unsupported).then_some(()));
    let asked = || relay.asked().iter().filter(|a| a.starts_with("noriRemote.")).count();

    relay.first_answers_held.store(true, Ordering::Relaxed);
    phone.remote.clone().watch(true);
    eventually(&relay, "asked again", || asked() == 2);
    phone.remote.clone().watch(false);
    phone.remote.clone().watch(true);
    relay.release_first_answers();
    eventually(&relay, "asked for the second opening", || asked() == 3);
    relay.close();
}

impl Relay {
    /// Time exchanges sent through the relay so far.
    fn clocks(&self) -> usize {
        let hub = self.hub.lock();
        hub.rooms.values().flat_map(|r| &r.events).filter(|(_, _, _, b)| matches!(b, Body::Command { op, .. } if matches!(**op, Op::Clock { .. }))).count()
    }
}

#[test]
fn a_mirrored_device_is_timed_only_while_it_plays_on_screen() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().played(Playing { playing: false, position_ms: 5_000, ..Default::default() });
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().watch(false);
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored, paused", |r| r.active().filter(|m| !m.playing));
    // A whole burst's time.
    relay.sim.pass(Duration::from_millis(2_500));
    assert_eq!(relay.clocks(), 0, "nothing wakes for a playhead standing still");

    // Playing, with only the notification showing it (the screen off).
    desk.remote.clone().sight(Sight::Notification);
    phone.remote.clone().played(Playing { playing: true, position_ms: 5_000, ..Default::default() });
    desk.until("the phone playing", |r| r.active().filter(|m| m.playing));
    relay.sim.pass(Duration::from_millis(2_500));
    assert_eq!(relay.clocks(), 0, "nor for a playhead nothing shows");

    desk.remote.clone().sight(Sight::Screen);
    desk.until("timed once it plays on screen", |_| (relay.clocks() > 0).then_some(()));
    relay.close();
}

/// A mirrored device gone quiet without leaving the relay shows paused once two time exchanges went
/// unanswered, and plays again once it answers.
#[test]
fn a_mirrored_device_gone_quiet_stops_playing() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id && d.state.is_some()));
    desk.remote.clone().watch(false);
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored, playing", |r| r.active().filter(|m| m.playing));
    relay.sim.pass(Duration::from_millis(2_500));

    *relay.deaf.lock() = Some(phone_id.clone());
    let sent = relay.clocks();
    eventually(&relay, "two exchanges unanswered", || relay.clocks() == sent + 2);
    assert!(desk.remote.active().unwrap().playing, "still playing until the next exchange falls due");
    let quiet = desk.until("shown paused", |r| r.active().filter(|m| !m.playing));
    assert_eq!(relay.clocks(), sent + 3, "paused as the third falls due");
    let at = quiet.position_at(relay.sim.now_us());
    assert!(at > 30_000, "paused where it was last shown, not where it was last heard: {at}");
    relay.sim.pass(Duration::from_secs(5));
    assert_eq!(desk.remote.active().unwrap().position_at(relay.sim.now_us()), at, "the playhead stands still");

    *relay.deaf.lock() = None;
    desk.until("playing again once it answers", |r| r.active().filter(|m| m.playing));
    relay.close();
}

/// A mirrored device whose door refuses a time exchange shows paused at once when nothing else reaches
/// it; with the relay up, the relay's exchanges decide.
#[test]
fn a_mirrored_device_whose_door_refuses_stops_playing() {
    for relayed in [false, true] {
        let relay = if relayed { Relay::new() } else { Relay::absent() };
        let announced = Arc::new(Announced::default());
        let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
        phone.playing(&["s1", "s2"], 0);
        phone.remote.clone().serve(true);
        let door = announced.0.lock().clone().unwrap();
        let phone_id = phone.remote.id();
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        desk.remote.clone().watch(true);
        desk.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
        desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.id == phone_id && d.nearby));
        desk.remote.clone().watch(false);
        desk.remote.clone().pick(Some(phone_id.clone()));
        desk.until("the phone mirrored, playing", |r| r.active().filter(|m| m.playing));
        relay.sim.pass(Duration::from_millis(2_500));

        let times = || relay.asked().iter().filter(|a| a.starts_with("lan ") && a.contains("noriRemote.time")).count();
        let (before, refused_at) = (times(), relay.sim.now_us());
        relay.doors_refuse.store(true, Ordering::Relaxed);
        if relayed {
            for _ in 0..45 {
                relay.sim.pass(Duration::from_secs(1));
                assert!(desk.remote.active().unwrap().playing, "still playing while the relay reaches it");
            }
            assert!(times() > before, "its door was asked and refused");
        } else {
            desk.until("shown paused", |r| r.active().filter(|m| !m.playing));
            assert!(relay.sim.now_us() - refused_at < clock::EVERY_US, "at once");
            assert_eq!(times(), before + 1, "on the refused time exchange");
        }
        relay.close();
    }
}

/// A device that stops serving while a poll saying it serves is on its way leaves again after it.
#[test]
fn a_device_leaves_after_its_last_poll() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    let id = phone.remote.id();
    let member = || relay.hub.lock().rooms.values().flat_map(|r| &r.members).any(|m| m.id == id);
    eventually(&relay, "the phone listed", || relay.hub.lock().rooms.values().flat_map(|r| &r.members).any(|m| m.id == id && m.state.is_some()));
    let (caught, go, arrived) = relay.late_poll(&id);
    // Its held poll answers, and the next one sets out.
    {
        let mut hub = relay.hub.lock();
        hub.seq += 1;
        let seq = hub.seq;
        room_touched(&mut hub, "u:ann", seq);
        relay.wake();
    }
    relay.sim.until("the next poll on its way", || caught.try_recv().ok());
    phone.remote.clone().serve(false);
    eventually(&relay, "the leave at the relay", || !member());
    go.send(relay.sim.busy()).unwrap();
    relay.sim.until("the poll arrived", || arrived.try_recv().ok());
    eventually(&relay, "left again after it", || !member());
    relay.close();
}

/// A poll from before the device served, reaching the relay late, takes it off the list: it says its
/// state again.
#[test]
fn a_serving_device_the_relay_dropped_is_listed_again() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    let id = phone.remote.id();
    let listed = || relay.hub.lock().rooms.values().flat_map(|r| &r.members).any(|m| m.id == id && m.state.is_some());
    eventually(&relay, "the phone listed", listed);
    let late: HashMap<String, String> = [("u", "ann"), ("dev", id.as_str()), ("serve", "0")].into_iter().map(|(k, v)| (k.into(), v.into())).collect();
    relay.arrived(&late);
    eventually(&relay, "the phone listed again", listed);
    relay.close();
}

#[test]
fn a_paused_device_out_of_sight_is_not_followed() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().played(Playing { playing: false, position_ms: 5_000, ..Default::default() });
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().watch(false);
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored, paused", |r| r.active().filter(|m| !m.playing));

    // Nothing shows the phone on the desk any more: its held poll ends, and the phone playing is not heard.
    desk.remote.clone().sight(Sight::Nothing);
    phone.remote.clone().played(Playing { playing: true, position_ms: 5_000, ..Default::default() });
    let plays = || relay.hub.lock().rooms.values().flat_map(|r| &r.members).any(|m| m.id == phone_id && m.state.as_ref().is_some_and(|s| s.playing));
    phone.until("the relay has the phone playing", |_| plays().then_some(()));
    relay.sim.pass(Duration::from_millis(300));
    assert!(desk.remote.active().is_some_and(|m| !m.playing), "the desk did not hear it");
    // A poll on its way as the sight changed may still arrive, and is answered; none waits for more.
    assert!(!relay.parked(&desk.remote.id()), "nor asks");

    desk.remote.clone().sight(Sight::Screen);
    desk.until("followed again, playing", |r| r.active().filter(|m| m.playing));
    relay.close();
}

/// A phone whose app closed (its playback service gone: it serves no more, nothing shows anything) stops
/// following the device it showed, playing as it is: nothing is left to show it on.
#[test]
fn a_device_no_longer_serving_and_out_of_sight_stops_following_one_that_plays() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1", "s2"], 0);
    desk.remote.clone().serve(true);
    phone.remote.clone().serve(true);
    phone.remote.clone().discover_active(true);
    phone.until("the desk mirrored, playing", |r| r.active().filter(|m| m.playing));
    phone.remote.clone().discover_active(false);

    // The notification shows it with the screen off: still followed.
    phone.remote.clone().sight(Sight::Nothing);
    relay.sim.pass(Duration::from_secs(1));
    assert!(relay.parked(&phone.remote.id()), "followed while the service shows it");

    phone.remote.clone().serve(false);
    relay.sim.pass(Duration::from_secs(1));
    assert!(!relay.parked(&phone.remote.id()), "no poll waits once nothing could show it");
    let asked = phone.polls(&relay);
    desk.remote.clone().played(Playing { playing: true, position_ms: 9_000, ..Default::default() });
    relay.sim.pass(Duration::from_secs(60));
    assert_eq!(phone.polls(&relay), asked, "nor asks again");
    relay.close();
}

impl Device {
    /// Polls this device has asked of the relay.
    fn polls(&self, relay: &Relay) -> usize {
        relay.asked().iter().filter(|a| a.starts_with("noriRemote.poll") && a.ends_with(&self.remote.id())).count()
    }
}

#[test]
fn a_device_playing_elsewhere_is_mirrored_whole() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let ids: Vec<String> = (0..130).map(|n| format!("s{n}")).collect();
    phone.playing(&ids.iter().map(String::as_str).collect::<Vec<_>>(), 60);
    phone.core.session.shuffle(true);
    phone.remote.clone().played(Playing { playing: true, position_ms: 5_000, index: None, volume: Some(40), ..Default::default() });
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();

    // Nothing queued on the desk: picking the phone only follows it, without a picker open.
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().watch(false);
    assert!(!desk.remote.mirroring());
    desk.remote.clone().pick(Some(phone_id.clone()));
    let order: Vec<u32> = phone.core.session.playlist(|p| p.play_order().map(|i| i as u32).collect());
    let m = desk.until("the whole queue", |r| r.active().filter(|m| m.rows.len() == 130));
    assert!(desk.remote.mirroring());
    assert_eq!(m.rows.iter().map(|r| r.index).collect::<Vec<_>>(), order, "in play order, by list index");
    assert_eq!(m.at.map(|a| m.rows[a as usize].song.id.clone()), Some("s60".to_string()));
    assert!(m.shuffle && m.playing && m.len == 130);
    assert!(phone.ops.try_recv().is_err(), "pages are answered by the core, not the player");

    // A command shows at once, before the phone's own word.
    desk.remote.clone().send(phone_id.clone(), Op::Pause);
    let m = desk.remote.active().unwrap();
    assert!(!m.playing);
    assert_eq!(phone.told(), Op::Pause);
    desk.remote.clone().send(phone_id.clone(), Op::Volume { percent: 15 });
    assert!(desk.remote.clone().star_where_playing(nori_core::ItemKey::own("s60"), true), "a song of its queue is starred there");
    assert!(!desk.remote.clone().star_where_playing(nori_core::ItemKey::own("elsewhere"), true), "any other here");
    assert!(!desk.remote.clone().star_where_playing(nori_core::ItemKey { source: Some("acct2".into()), id: "s60".into() }, true), "another source's song of the same id here");
    let m = desk.remote.active().unwrap();
    assert_eq!(m.volume, Some(15));
    assert!(m.rows[m.at.unwrap() as usize].song.starred);
    assert_eq!((phone.told(), phone.told()), (Op::Volume { percent: 15 }, Op::Star { id: "s60".into(), on: true, source: None }));
    // The phone's player stars it, as its own heart would: once, on the server.
    relay.sim.run("a request", phone.client.star(Starrable::Song, "s60".into(), true, Arc::new(NoMarks))).unwrap();
    assert_eq!(relay.asked().iter().filter(|a| a.starts_with("star ")).count(), 1);

    // The phone's next word corrects what was foreseen, and keeps the heart its record does not have yet.
    phone.remote.clone().played(Playing { playing: false, position_ms: 7_000, index: None, volume: Some(30), ..Default::default() });
    let m = desk.until("the phone's volume", |r| r.active().filter(|m| m.volume == Some(30) && m.position_ms == 7_000));
    assert!(m.rows[m.at.unwrap() as usize].song.starred);
    // Its own keys move it too.
    phone.remote.clone().volume_changed(Some(22));
    desk.until("the phone's keys", |r| r.active().filter(|m| m.volume == Some(22) && m.position_ms == 7_000));

    // Gone: no longer followed, and nothing more is asked of the relay for it.
    phone.remote.clone().serve(false);
    desk.until("the phone gone", |r| r.active().is_none().then_some(()));
    assert!(!desk.remote.mirroring());
    let asked = desk.polls(&relay);
    let other = Device::account(&relay, DeviceKind::Phone, "Other");
    other.playing(&["s1"], 0);
    other.remote.clone().serve(true);
    other.until("serving", |_| (relay.asked().iter().filter(|a| a.ends_with(&other.remote.id())).count() >= 2).then_some(()));
    assert_eq!(desk.polls(&relay), asked, "the desk stopped polling with nothing to follow");
    relay.close();
}

#[test]
fn a_page_past_the_end_of_a_queue_that_shrank_is_empty() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2", "s3"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));

    desk.remote.clone().send(phone_id, Op::Page { from: 10, count: 50 });
    eventually(&relay, "an empty page", || {
        let hub = relay.hub.lock();
        hub.rooms.values().flat_map(|r| &r.events).any(|(_, _, _, b)| matches!(b, Body::Page { from: 10, entries, .. } if entries.is_empty()))
    });
    relay.close();
}

#[test]
fn a_mirrored_queue_is_cleared_and_put_back_in_its_place() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2", "s3", "s4", "s5"], 1);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().pick(Some(phone_id.clone()));
    let m = desk.until("the phone mirrored", |r| r.active().filter(|m| m.rows.len() == 5));

    // The third song taken out and put back: it goes back where it was, not after the song playing.
    desk.remote.clone().send(phone_id.clone(), Op::Remove { index: 2, rev: m.rev });
    assert_eq!(phone.told(), Op::Remove { index: 2, rev: m.rev });
    phone.core.session.remove(2, 3);
    assert!(!desk.remote.clone().put_back(phone_id.clone(), ItemKey::own("s4")), "only a song taken out from here");
    assert!(!desk.remote.clone().put_back(phone_id.clone(), ItemKey { source: Some("acct2".into()), id: "s3".into() }), "another source's song of the same id");
    assert!(desk.remote.clone().put_back(phone_id.clone(), ItemKey::own("s3")));
    match phone.told() {
        Op::Restore { song, index } => {
            assert_eq!((song.id.as_str(), song.title.as_str(), index), ("s3", "S3", 2));
            assert!(phone.core.session.restore(ItemKey::own(song.id)).at.is_some(), "the phone's own undo knows its place");
        }
        op => panic!("{op:?}"),
    }
    assert_eq!(phone.core.session.playlist(|p| p.ids().iter().map(|k| k.id.clone()).collect::<Vec<_>>()), ["s1", "s2", "s3", "s4", "s5"]);
    assert!(!desk.remote.clone().put_back(phone_id.clone(), ItemKey::own("s3")), "put back once");

    // Clear: the phone's player clears its queue, and the desk's undo has it put back what it took.
    assert!(!desk.remote.clone().put_back_cleared(phone_id.clone()), "only a clear from here");
    desk.remote.clone().send(phone_id.clone(), Op::Clear);
    assert_eq!(phone.told(), Op::Clear);
    assert!(desk.remote.clone().put_back_cleared(phone_id.clone()));
    assert_eq!(phone.told(), Op::RestoreCleared);
    assert!(!desk.remote.clone().put_back_cleared(phone_id.clone()), "put back once");
    relay.close();
}

#[test]
fn a_transfer_keeps_the_play_order_shuffle_and_repeat() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2", "s3", "s4", "s5"], 2);
    phone.core.session.shuffle(true);
    phone.core.session.repeat(2);
    phone.remote.clone().serve(true);
    desk.remote.clone().serve(true);
    let (phone_id, desk_id) = (phone.remote.id(), desk.remote.id());
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    // The phone follows only a device it lists.
    phone.until("the desk", |r| r.devices().into_iter().find(|d| d.id == desk_id).and_then(|d| d.state));
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored", |r| r.active());

    // "This device": the phone hands its queue over as it plays, and follows the desk.
    desk.remote.clone().pick(None);
    let order: Vec<u32> = phone.core.session.playlist(|p| p.play_order().map(|i| i as u32).collect());
    let queue = desk.told();
    match &queue {
        Op::Replace { songs, index, play, order: sent, shuffle, repeat, .. } => {
            assert_eq!(songs.len(), 5);
            assert_eq!((*index, *play, *shuffle, *repeat), (2, true, true, 2));
            assert_eq!(sent, &Some(order));
        }
        op => panic!("{op:?}"),
    }
    desk.took(&queue);
    assert_eq!(phone.told(), Op::Pause);
    desk.until("playing here", |r| r.active().is_none().then_some(()));
    let m = phone.until("the desk mirrored", |r| r.active());
    assert_eq!(m.id, desk_id);
    relay.close();
}

#[test]
fn controllers_follow_playback_to_where_it_was_handed() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let tablet = Device::account(&relay, DeviceKind::Phone, "Tablet");
    phone.playing(&["s1", "s2"], 0);
    for d in [&phone, &desk] {
        d.remote.clone().serve(true);
    }
    let (phone_id, desk_id) = (phone.remote.id(), desk.remote.id());
    tablet.remote.clone().watch(true);
    tablet.until("both", |r| (r.devices().iter().filter(|d| d.state.is_some()).count() == 2).then_some(()));
    // A device hears commands from its first answer on: the desk has had one once it lists the phone.
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    tablet.remote.clone().pick(Some(phone_id.clone()));
    tablet.until("the phone mirrored", |r| r.active().filter(|m| m.id == phone_id));

    // Moved on from the tablet: the phone hands over to the desk, and the tablet follows the desk.
    tablet.remote.clone().pick(Some(desk_id.clone()));
    assert_eq!(phone.told(), Op::Pause);
    assert!(matches!(desk.told(), Op::Replace { play: true, .. }));
    assert_eq!(tablet.until("the desk mirrored", |r| r.active()).id, desk_id);

    // The desk handing its playback on by itself is followed too.
    let elsewhere = Device::account(&relay, DeviceKind::Desktop, "Elsewhere");
    elsewhere.remote.clone().serve(true);
    let elsewhere_id = elsewhere.remote.id();
    desk.remote.clone().watch(true);
    desk.until("elsewhere", |r| r.devices().into_iter().find(|d| d.id == elsewhere_id && d.state.is_some()));
    desk.playing(&["s1", "s2"], 1);
    desk.remote.clone().hand_over(elsewhere_id.clone());
    assert_eq!(tablet.until("followed on", |r| r.active().filter(|m| m.id == elsewhere_id)).name, "Elsewhere");
    relay.close();
}

/// The device playback was handed to says it got the queue before its player has it (the player takes a
/// moment): the controller goes on showing the song it handed, never the device's song from before.
#[test]
fn a_handed_device_shows_the_handed_song_until_its_player_has_it() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["p1", "p2"], 1);
    desk.queued(&["d1", "d2"]);
    for d in [&phone, &desk] {
        d.remote.clone().serve(true);
    }
    let desk_id = desk.remote.id();
    phone.remote.clone().watch(true);
    phone.until("the desk", |r| r.devices().into_iter().find(|d| d.id == desk_id && d.state.is_some()));
    phone.remote.clone().watch(false);
    let song = |r: &Remote| r.active().and_then(|m| m.at.and_then(|a| m.rows.get(a as usize)).map(|row| row.song.id.clone()));

    phone.remote.clone().hand_over(desk_id.clone());
    assert_eq!(song(&phone.remote).as_deref(), Some("p2"));
    assert!(matches!(desk.told(), Op::Replace { .. }));
    // Its next state answers the command, its player still on the song from before.
    desk.remote.clone().volume_changed(Some(33));
    phone.until("the desk's answer", |r| r.devices().into_iter().find(|d| d.id == desk_id).and_then(|d| d.state).filter(|s| s.volume == Some(33)));
    assert_eq!(song(&phone.remote).as_deref(), Some("p2"), "still the handed song");

    desk.playing(&["p1", "p2"], 1);
    desk.remote.clone().volume_changed(Some(34));
    phone.until("the desk playing it", |r| r.active().filter(|m| m.volume == Some(34)));
    assert_eq!(song(&phone.remote).as_deref(), Some("p2"));
    relay.close();
}

/// Playback taken back here goes on showing the device it comes from until its queue is here, never
/// this device's own queue from before.
#[test]
fn playback_taken_back_shows_where_it_was_until_the_queue_is_here() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["p1", "p2"], 1);
    desk.queued(&["d1", "d2"]);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id && d.state.is_some()));
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored", |r| r.active().filter(|m| m.at.is_some()));

    desk.remote.clone().pick(None);
    let song = desk.remote.active().and_then(|m| m.at.and_then(|a| m.rows.get(a as usize)).map(|row| row.song.id.clone()));
    assert_eq!(song.as_deref(), Some("p2"), "the phone's song until its queue is here");
    let queue = desk.told();
    let song = desk.remote.active().and_then(|m| m.at.and_then(|a| m.rows.get(a as usize)).map(|row| row.song.id.clone()));
    assert_eq!(song.as_deref(), Some("p2"), "the phone's song until the player has the queue");
    desk.took(&queue);
    assert!(desk.remote.active().is_none(), "here once the player has the queue");
    relay.close();
}

/// A controller moving playback from one device to another shows the second playing what the first
/// handed it, never its song from before.
#[test]
fn a_device_picked_from_another_shows_what_it_is_handed() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let tablet = Device::account(&relay, DeviceKind::Phone, "Tablet");
    phone.playing(&["p1", "p2"], 1);
    desk.queued(&["d1", "d2"]);
    for d in [&phone, &desk] {
        d.remote.clone().serve(true);
    }
    let (phone_id, desk_id) = (phone.remote.id(), desk.remote.id());
    tablet.remote.clone().watch(true);
    tablet.until("both", |r| (r.devices().iter().filter(|d| d.state.is_some()).count() == 2).then_some(()));
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    tablet.remote.clone().pick(Some(phone_id.clone()));
    tablet.until("the phone mirrored", |r| r.active().filter(|m| m.at.is_some()));

    tablet.remote.clone().pick(Some(desk_id.clone()));
    let song = |r: &Remote| r.active().and_then(|m| m.at.and_then(|a| m.rows.get(a as usize)).map(|row| row.song.id.clone()));
    assert_eq!(song(&tablet.remote).as_deref(), Some("p2"));
    // The desk's word from before it has the queue.
    desk.remote.clone().volume_changed(Some(33));
    tablet.until("the desk's word", |r| r.devices().into_iter().find(|d| d.id == desk_id).and_then(|d| d.state).filter(|s| s.volume == Some(33)));
    assert_eq!(song(&tablet.remote).as_deref(), Some("p2"), "still what it is handed");
    relay.close();
}

/// Playback handed back to a device that has not played since: it no longer says it handed it on, so
/// a controller picking it stays there.
#[test]
fn a_device_handed_back_its_playback_is_followed_there() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let laptop = Device::account(&relay, DeviceKind::Desktop, "Laptop");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    for d in [&phone, &laptop] {
        d.remote.clone().serve(true);
    }
    let (phone_id, laptop_id) = (phone.remote.id(), laptop.remote.id());
    desk.remote.clone().watch(true);
    for (d, other) in [(&phone, &laptop_id), (&laptop, &phone_id)] {
        d.until("the other", |r| r.devices().into_iter().find(|d| d.id == *other && d.state.is_some()));
    }

    phone.remote.clone().hand_over(laptop_id.clone());
    assert_eq!(phone.told(), Op::Pause);
    assert!(matches!(laptop.told(), Op::Replace { .. }));
    laptop.queued(&["s1", "s2"]);
    laptop.remote.clone().hand_over(phone_id.clone());
    assert!(matches!(phone.told(), Op::Replace { play: false, .. }));
    phone.queued(&["s1", "s2"]);
    let state = |id: &str| desk.remote.devices().into_iter().find(|d| d.id == id).and_then(|d| d.state);
    desk.until("each said where it stands", |_| {
        (state(&laptop_id)?.handed_to.as_ref() == Some(&phone_id) && state(&phone_id)?.handed_to.is_none()).then_some(())
    });

    desk.remote.clone().pick(Some(phone_id.clone()));
    assert_eq!(desk.remote.active().map(|m| m.id), Some(phone_id));
    relay.close();
}

/// Two devices each last said they handed their playback to the other (one of them heard before it
/// was handed back): a controller follows the hand-off once and stays.
#[test]
fn hand_offs_in_a_circle_are_followed_once() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let laptop = Device::account(&relay, DeviceKind::Desktop, "Laptop");
    phone.playing(&["s1", "s2"], 0);
    laptop.playing(&["s1", "s2"], 0);
    for d in [&phone, &laptop] {
        d.remote.clone().serve(true);
    }
    let (phone_id, laptop_id) = (phone.remote.id(), laptop.remote.id());
    let published = |id: &str| relay.hub.lock().rooms.values().flat_map(|r| &r.members).find(|m| m.id == id && m.state.is_some()).cloned();
    let mut members = phone.until("both published", |_| Some([published(&phone_id)?, published(&laptop_id)?]));
    for d in [&phone, &laptop] {
        d.remote.clone().stop();
        d.remote.sent();
    }
    for (m, to) in members.iter_mut().zip([&laptop_id, &phone_id]) {
        let state = m.state.as_mut().unwrap();
        state.playing = false;
        state.handed_to = Some(to.clone());
    }
    relay.hub.lock().rooms.entry("u:ann".into()).or_default().members.extend(members);

    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.remote.clone().watch(true);
    desk.until("both", |r| (r.devices().iter().filter(|d| d.state.is_some()).count() == 2).then_some(()));
    desk.remote.clone().pick(Some(phone_id));
    assert_eq!(desk.remote.active().map(|m| m.id), Some(laptop_id));
    relay.close();
}

/// A state the device published before it carried out a command, arriving after the command was sent,
/// does not undo what the controller shows; the device's own word does, or time when it says nothing.
#[test]
fn a_command_shows_until_the_device_says_it_carried_it_out() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored", |r| r.active().filter(|m| m.playing));
    // The phone's states reach the relay late.
    relay.lag(&phone_id, 0);

    phone.remote.clone().played(Playing { playing: true, position_ms: 8_000, index: None, volume: Some(40), ..Default::default() });
    desk.remote.clone().send(phone_id.clone(), Op::Pause);
    desk.remote.clone().send(phone_id.clone(), Op::Volume { percent: 10 });
    desk.until("the state from before", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state).filter(|s| s.position_ms >= 8_000));
    let m = desk.remote.active().unwrap();
    assert_eq!((m.playing, m.volume), (false, Some(10)), "still as commanded");

    assert_eq!((phone.told(), phone.told()), (Op::Pause, Op::Volume { percent: 10 }));
    phone.remote.clone().played(Playing { playing: false, position_ms: 8_400, index: None, volume: Some(12), ..Default::default() });
    desk.until("the phone's word", |r| r.active().filter(|m| !m.playing && m.position_ms == 8_400 && m.volume == Some(12)));

    // A command the phone never carries out shows only for a while.
    desk.remote.clone().send(phone_id.clone(), Op::Play);
    assert!(desk.remote.active().unwrap().playing);
    assert_eq!(phone.told(), Op::Play);
    desk.until("the phone as it is", |r| r.active().filter(|m| !m.playing));
    relay.close();
}

/// The device says it carried a pause out in a state published before its player has paused (the player
/// takes a moment): the controller goes on showing the pause until the player's own word.
#[test]
fn a_pause_stays_shown_through_the_devices_word_that_it_got_it() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored", |r| r.active().filter(|m| m.playing));

    desk.remote.clone().send(phone_id.clone(), Op::Pause);
    assert_eq!(phone.told(), Op::Pause);
    // The phone's next state carries the answer, its player still playing.
    phone.remote.clone().volume_changed(Some(41));
    let m = desk.until("the phone's answer", |r| r.active().filter(|m| m.volume == Some(41)));
    assert!(!m.playing, "the pause is still shown");
    phone.remote.clone().played(Playing { playing: false, position_ms: 5_400, index: None, volume: Some(41), ..Default::default() });
    desk.until("the phone paused", |r| r.active().filter(|m| !m.playing && m.position_ms == 5_400));
    relay.close();
}

/// Where the device's listener is at `now_us`, playing on from `position_ms` said at `said_us`.
fn heard_at(position_ms: i64, said_us: i64, now_us: i64) -> i64 {
    position_ms + (now_us - said_us) / 1000
}

#[test]
fn a_mirrored_playhead_is_where_the_device_is_heard() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    // The phone's clock reads seven seconds ahead of the desk's, and its word reaches the relay late.
    relay.lag(&phone.remote.id(), 7_000_000);
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored", |r| r.active());

    let said = relay.sim.now_us();
    phone.remote.clone().played(Playing { playing: true, position_ms: 30_000, index: None, volume: Some(40), ..Default::default() });
    desk.until("the phone's new place", |r| r.active().filter(|m| m.position_ms >= 30_000));
    // The burst of time exchanges is over within three seconds.
    relay.sim.pass(Duration::from_secs(3));
    let m = desk.remote.active().expect("still mirrored");
    let now = relay.sim.now_us();
    let off = m.position_at(now) - heard_at(30_000, said, now);
    assert!(off.abs() <= 10, "the desk shows the phone {off} ms off what is heard there");
    relay.close();
}

#[test]
fn a_stopped_remote_lets_go_of_everything() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let ann = ServerConfig { url: SERVER.into(), user: "ann".into(), password: "pw".into(), ..Default::default() };
    let phone = Device::found(&relay, ann, DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let door = announced.0.lock().clone().expect("the door announced");
    let phone_id = phone.remote.id();

    // The desk mirrors the phone through the relay and its door, learning its clock there.
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, door.txt.clone());
    desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.id == phone_id && d.nearby));
    desk.remote.clone().watch(false);
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored", |r| r.active());
    let desk_id = desk.remote.id();
    let asked = || relay.asked().into_iter().filter(|a| (a.starts_with("noriRemote.poll") && a.ends_with(&desk_id)) || (a.starts_with("lan ") && a.contains(&format!("dev={desk_id}")) && !a.contains("noriRemote.send"))).collect::<Vec<_>>();
    desk.until("a time exchange through the door", |_| asked().iter().any(|a| a.contains("noriRemote.time")).then_some(()));
    desk.until("a held poll at the door", |_| asked().iter().any(|a| a.contains("since=")).then_some(()));

    // Its held polls are given up at once, not waited out.
    stop(&desk);
    assert!(desk.remote.active().is_none(), "the player plays here again");
    assert_eq!(Arc::strong_count(&desk.remote), 1, "no thread of the remote runs");

    // News from the phone reaches another device, and nothing more is asked for the desk.
    let before = asked();
    let tablet = Device::account(&relay, DeviceKind::Phone, "Tablet");
    tablet.remote.clone().watch(true);
    phone.remote.clone().played(Playing { playing: false, position_ms: 20_000, index: None, volume: None, ..Default::default() });
    tablet.until("the phone's news", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state).filter(|s| s.position_ms == 20_000));
    assert_eq!(asked(), before, "no poll or time exchange after the stop");
    relay.close();
}

#[test]
fn a_stopped_device_leaves_the_lists_at_once() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));

    // Its leaving reaches the relay late: a client quitting right after waits for it.
    relay.leave_late.store(true, Ordering::Relaxed);
    phone.remote.clone().stop();
    phone.remote.sent();
    let listed = relay.hub.lock().rooms["u:ann"].members.iter().any(|m| m.id == phone_id);
    assert!(!listed, "the relay was told before the stop returned");
    desk.until("the phone gone", |r| r.devices().is_empty().then_some(()));
    relay.close();
}

/// A device's remote made again at once, as switching to another profile of the same account does,
/// stays listed though the one before still had its leaving to send.
#[test]
fn a_device_made_again_at_once_stays_listed() {
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-made-again");
    let phone = Device::kept(&relay, &dir, DeviceKind::Phone, "Phone");
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.remote.clone().watch(true);
    let listed = |r: &Remote| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state);
    desk.until("the phone", listed);

    relay.leave_late.store(true, Ordering::Relaxed);
    phone.remote.clone().stop();
    let again = Device::kept(&relay, &dir, DeviceKind::Phone, "Phone");
    assert_eq!(again.remote.id(), phone_id, "the same device");
    again.playing(&["s1"], 0);
    again.remote.clone().serve(true);
    desk.sim.pass(Duration::from_secs(5));
    let in_room = relay.hub.lock().rooms["u:ann"].members.iter().any(|m| m.id == phone_id);
    assert!(in_room, "the leave of the remote before took the device off the relay");
    assert!(listed(&desk.remote).is_some(), "the desk lost the phone");
    relay.close();
}

#[test]
fn far_devices_are_hidden_while_the_relay_cannot_be_reached() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    let listed = |r: &Remote| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state);
    desk.until("the phone", listed);

    // What the relay last said is not shown once it no longer answers: the phone may have gone since.
    relay.go_down(true);
    desk.until("the phone hidden", |r| r.devices().is_empty().then_some(()));

    // Back as soon as the relay answers, without waiting for news.
    relay.go_down(false);
    desk.remote.clone().watch(false);
    desk.remote.clone().watch(true);
    desk.until("the phone again", listed);
    relay.close();
}

/// A mirrored device that leaves the lists is no longer shown as the one played on: the relay no longer
/// answers, or lists it without a state.
#[test]
fn a_mirrored_device_that_leaves_the_lists_is_no_longer_mirrored() {
    for relay_down in [true, false] {
        let relay = Relay::new();
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        relay.list("phone", Some(DeviceState { playing: true, index: Some(0), len: 1, ..Default::default() }));
        desk.remote.clone().watch(true);
        desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == "phone").and_then(|d| d.state));
        desk.remote.clone().pick(Some("phone".into()));
        desk.until("the phone mirrored", |r| r.active());

        if relay_down {
            relay.go_down(true);
        } else {
            relay.list("phone", None);
        }
        desk.until("the phone hidden", |r| r.devices().is_empty().then_some(()));
        desk.until(&format!("the phone no longer mirrored, relay down: {relay_down}"), |r| r.active().is_none().then_some(()));
        relay.close();
    }
}

#[derive(Clone, Copy, Debug)]
enum Did {
    /// Plays a queue of its own.
    Played,
    Paused,
    /// Has a queue it has not played.
    Queued,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Picked {
    /// The desk hands its queue over and pauses.
    Transfers,
    /// The desk only follows the phone.
    Mirrors,
}

impl Device {
    /// Has songs `ids` queued, paused at the first.
    fn queued(&self, ids: &[&str]) {
        self.core.session.register(ids.iter().map(|id| Song { id: id.to_string(), duration: 200, ..Default::default() }).collect());
        self.core.session.set(ids.iter().map(|s| s.to_string()).map(ItemKey::own).collect(), Some(0), false, None);
        self.remote.clone().played(Playing { playing: false, position_ms: 6_000, ..Default::default() });
    }
}

/// What a lyrics view was shown, the newest last.
#[derive(Default)]
struct LyricsView(Mutex<Vec<LyricsPick>>);

impl LyricsShown for LyricsView {
    fn show(&self, pick: LyricsPick) {
        self.0.lock().push(pick);
    }
}

impl LyricsView {
    fn timing(&self) -> Option<LyricsTiming> {
        self.0.lock().last().map(|p| p.lyrics.timing)
    }
}

/// A sung song measured into an analyser, and LRCLIB's answer for it: a line per sung phrase, 1.2 s late.
fn sung() -> (Song, nori_player::automix::analysis::Analyzer, String) {
    use nori_player::automix::analysis::Analyzer;
    use nori_player::automix::eval::{Song as Synthetic, Style, FULL, SUNG};
    let synthetic = Synthetic { sections: vec![(4, FULL), (12, SUNG), (6, FULL), (12, SUNG), (4, FULL)], ..Synthetic::new("offset", Style::Backbeat, 112.0, 2, false) };
    let (x, truth) = synthetic.render();
    let mut a = Analyzer::new(synthetic.rate, 0);
    a.feed(&x);
    let mut lrc = String::new();
    let mut last = f64::MIN;
    for (i, (start, end)) in truth.voice.iter().enumerate() {
        if start - last > 0.3 {
            let t = start - 0.2 + 1.2;
            lrc.push_str(&format!("[{:02}:{:05.2}]lomira teshvan korupel sumidah {i} netori falquen\n", (t / 60.0) as u32, t % 60.0));
        }
        last = *end;
    }
    let secs = (x.len() / synthetic.rate as usize) as u32;
    let song = Song { id: "yt-venom".into(), title: "Offset".into(), artist: "Pink Floyd".into(), duration: secs, ..Default::default() };
    let answer = serde_json::json!({"syncedLyrics": lrc, "duration": secs, "trackName": "Offset", "artistName": "Pink Floyd"}).to_string();
    (song, a, answer)
}

/// A lyrics view of song `id` open on `d`.
fn lyrics_view(d: &Device, id: &str) -> Arc<LyricsView> {
    let view = Arc::new(LyricsView::default());
    let (client, id, shown) = (d.client.clone(), id.to_string(), view.clone());
    d.sim.spawn(Box::pin(async move { let _ = client.lyrics_for(ItemKey::own(id), shown).await; }));
    view
}

/// A device that shows another's playback shows the lyrics that device shows, timed as it times them:
/// only the device playing hears the song to check them against. A nudge on either reaches both.
#[test]
fn lyrics_show_as_the_device_playing_them_times_them() {
    let relay = Relay::new();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let (song, measured, answer) = sung();
    *relay.lrclib.lock() = Some(answer);
    // The phone queued the song before but never heard it; the desk plays it and measured it.
    for d in [&desk, &phone] {
        d.core.session.register(vec![song.clone()]);
        d.core.session.set(vec![ItemKey::own(song.id.clone())], Some(0), false, None);
    }
    desk.core.analysis_finish(&nori_core::Keyed::key(&song), measured).unwrap().expect("measured");
    desk.remote.clone().played(Playing { playing: true, position_ms: 5_000, ..Default::default() });
    phone.remote.clone().played(Playing { playing: false, position_ms: 0, ..Default::default() });
    for d in [&desk, &phone] {
        d.remote.clone().serve(true);
        d.remote.clone().watch(true);
    }
    phone.remote.clone().discover_active(true);
    phone.until("the desk followed", |r| r.active());

    let at_desk = lyrics_view(&desk, &song.id);
    let checked = desk.until("the desk's lyrics checked", |_| at_desk.timing().filter(|t| matches!(t, LyricsTiming::Automatic { .. })));
    assert!(matches!(checked, LyricsTiming::Automatic { ms } if (ms - 1200).abs() < 150), "{checked:?}");
    let on_phone = lyrics_view(&phone, &song.id);
    phone.until("the phone's lyrics timed as the desk's", |_| (on_phone.timing() == Some(checked)).then_some(()));
    assert_eq!(on_phone.0.lock().last(), at_desk.0.lock().last(), "the same words");

    // A step sooner on the phone moves the desk's too, and one later on the desk the phone's.
    let shown = on_phone.0.lock().last().cloned().unwrap();
    let sooner = phone.core.lyrics_nudge(ItemKey::own(song.id.clone()), shown, 1).lyrics.timing;
    assert!(matches!(sooner, LyricsTiming::Yours { .. }), "{sooner:?}");
    desk.until("the phone's nudge on the desk", |_| (at_desk.timing() == Some(sooner)).then_some(()));
    let shown = at_desk.0.lock().last().cloned().unwrap();
    let later = desk.core.lyrics_nudge(ItemKey::own(song.id.clone()), shown, -1).lyrics.timing;
    assert_ne!(later, sooner);
    phone.until("the desk's nudge on the phone", |_| (on_phone.timing() == Some(later)).then_some(()));
    relay.close();
}

/// Picking the phone from the desk moves the active device's playback there: the desk's when the desk
/// is the active device, none when the phone is.
#[test]
fn picking_a_device_moves_the_active_ones_playback() {
    use Did::*;
    /// (on the desk, what it did), in order.
    type Steps = &'static [(bool, Did)];
    let cases: &[(&str, Steps, Picked)] = &[
        ("the phone plays", &[(true, Played), (true, Paused), (false, Played)], Picked::Mirrors),
        ("the desk plays", &[(false, Played), (false, Paused), (true, Played)], Picked::Transfers),
        ("the desk played last", &[(false, Played), (false, Paused), (true, Played), (true, Paused)], Picked::Transfers),
        ("the phone played last", &[(true, Played), (true, Paused), (false, Played), (false, Paused)], Picked::Mirrors),
        ("the phone is idle", &[(true, Played), (true, Paused)], Picked::Transfers),
        ("neither played", &[(true, Queued), (false, Queued)], Picked::Mirrors),
    ];
    for (case, steps, want) in cases {
        let relay = Relay::new();
        let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        phone.remote.clone().serve(true);
        desk.remote.clone().serve(true);
        let phone_id = phone.remote.id();
        let heard = |what: &str, ok: &dyn Fn(&nori_remote::wire::DeviceState) -> bool| {
            desk.until(&format!("{case}: {what}"), |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state).filter(|s| ok(s)));
        };
        for &(on_desk, did) in steps.iter() {
            let (d, ids) = if on_desk { (&desk, ["d1", "d2"]) } else { (&phone, ["p1", "p2"]) };
            match did {
                Played => d.playing(&ids, 0),
                Paused => d.remote.clone().played(Playing { playing: false, position_ms: 6_000, ..Default::default() }),
                Queued => d.queued(&ids),
            }
            // A moment between a person's steps, so which came last is told apart.
            relay.sim.pass(Duration::from_secs(1));
            if !on_desk {
                // The desk hears each of the phone's states.
                let playing = matches!(did, Played);
                heard("the phone's state", &|s| s.playing == playing && s.index.is_some());
            }
        }
        heard("the phone", &|_| true);
        desk.remote.clone().pick(Some(phone_id.clone()));
        let picked = if desk.ops.try_recv() == Ok(Op::Pause) { Picked::Transfers } else { Picked::Mirrors };
        assert_eq!(picked, *want, "{case}");
        assert_eq!(desk.until(case, |r| r.active()).id, phone_id, "{case}: followed");
        match want {
            Picked::Transfers => {
                assert!(matches!(phone.told(), Op::Replace { songs, .. } if songs[0].id == "d1"), "{case}: the desk's queue goes");
                phone.queued(&["d1", "d2"]);
                // Waited for in the mirror the pick goes by, not in the device list read before it.
                desk.until(&format!("{case}: the queue there"), |r| r.active().filter(|m| m.at.is_some() && m.rows.first().is_some_and(|e| e.song.id == "d1")));
                // Picked back, the queue comes here again.
                desk.remote.clone().pick(None);
                assert!(matches!(desk.told(), Op::Replace { songs, .. } if songs[0].id == "d1"), "{case}: pulled back");
            }
            Picked::Mirrors => assert!({ relay.sim.pass(Duration::from_millis(300)); phone.ops.try_recv().is_err() }, "{case}: the phone's queue stays"),
        }
        relay.close();
    }
}

/// A speaker another device reaches takes the music here, whatever that device last played; only what
/// plays there now goes on.
#[test]
fn casting_through_a_device_sends_this_ones_music() {
    use Did::*;
    type Steps = &'static [(bool, Did)];
    let cases: &[(&str, Steps, Picked)] = &[
        ("the phone played last", &[(true, Played), (true, Paused), (false, Played), (false, Paused)], Picked::Transfers),
        ("the desk plays", &[(false, Played), (false, Paused), (true, Played)], Picked::Transfers),
        ("the phone plays", &[(true, Played), (true, Paused), (false, Played)], Picked::Mirrors),
    ];
    for (case, steps, want) in cases {
        let relay = Relay::new();
        let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        phone.remote.clone().serve(true);
        desk.remote.clone().serve(true);
        let phone_id = phone.remote.id();
        for &(on_desk, did) in steps.iter() {
            let (d, ids) = if on_desk { (&desk, ["d1", "d2"]) } else { (&phone, ["p1", "p2"]) };
            match did {
                Played => d.playing(&ids, 0),
                Paused => d.remote.clone().played(Playing { playing: false, position_ms: 6_000, ..Default::default() }),
                Queued => d.queued(&ids),
            }
            relay.sim.pass(Duration::from_secs(1));
            if !on_desk {
                let playing = matches!(did, Played);
                desk.until(&format!("{case}: the phone's state"), |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state).filter(|s| s.playing == playing && s.index.is_some()));
            }
        }
        let output = nori_remote::wire::CastOutput { plugin: "p".into(), id: "kitchen".into(), name: "Kitchen".into(), look: Default::default() };
        desk.remote.clone().cast_on(nori_core::remote::ReachedOutput { device: phone_id.clone(), via: "Phone".into(), output: output.clone() });
        let mut replaced = None;
        let mut cast = false;
        relay.sim.pass(Duration::from_millis(300));
        while let Ok(op) = phone.ops.try_recv() {
            match op {
                Op::Replace { songs, .. } => replaced = Some(songs[0].id.clone()),
                Op::CastTo { output: o } => cast = o == output,
                _ => {}
            }
        }
        assert!(cast, "{case}: the phone casts");
        assert_eq!(replaced.as_deref(), matches!(want, Picked::Transfers).then_some("d1"), "{case}: the music cast");
        relay.close();
    }
}

/// The relay still lists a device from before it restarted, by its own id: it neither lists nor follows
/// itself.
#[test]
fn a_device_never_follows_itself() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let me = phone.remote.id();
    let before = nori_remote::wire::DeviceState { playing: true, index: Some(0), ..Default::default() };
    relay.hub.lock().rooms.entry("u:ann".into()).or_default().members.push(Member { id: me.clone(), name: "Phone".into(), kind: DeviceKind::Phone, state: Some(before) });
    desk.remote.clone().serve(true);
    phone.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    phone.until("the desk", |r| r.devices().into_iter().find(|d| d.name == "Desk"));
    assert!(phone.remote.devices().iter().all(|d| d.id != me), "not listed");
    phone.remote.clone().pick(Some(me));
    assert!(phone.remote.active().is_none(), "not followed");
    relay.close();
}

/// Settles, then checks a timer with `left` to go waits.
fn waiting(sim: &Native, what: &str, left: Duration) {
    sim.settle();
    assert!(sim.waits().contains(&left), "{what}: timers wait {:?}", sim.waits());
}

/// Stops `d`'s remote, which must not wait for time.
fn stop(d: &Device) {
    let at = d.sim.now_us();
    d.remote.clone().stop();
    d.remote.sent();
    assert_eq!(d.sim.now_us(), at, "stopping waited, timers {:?}", d.sim.waits());
}

impl Relay {
    /// Whether device `id` is listed with a state.
    fn lists(&self, id: &str) -> bool {
        self.hub.lock().rooms.values().flat_map(|r| &r.members).any(|m| m.id == id && m.state.is_some())
    }
}

#[test]
fn a_failed_poll_waits_longer_each_time_until_the_network_is_back() {
    let relay = Relay::new();
    relay.first_answers_held.store(true, Ordering::Relaxed);
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let sim = &relay.sim;
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    let id = phone.remote.id();
    // Its first poll fails once everything here is said: nothing changes while it rests.
    eventually(&relay, "the first poll at the relay", || relay.asked_for("noriRemote.poll") == 1);
    relay.go_down(true);
    waiting(sim, "the retry", Duration::from_secs(30));
    relay.go_down(false);
    relay.release_first_answers();
    sim.pass(Duration::from_secs(29));
    assert_eq!(sim.waits(), [Duration::from_secs(1)], "only the retry waits");
    assert_eq!(relay.asked_for("noriRemote.poll"), 1, "not asked again before its time");
    sim.pass(Duration::from_secs(1));
    eventually(&relay, "listed once asked again", || relay.lists(&id));

    // Down for good: each failed poll waits twice as long as the last, up to 5 min, and a change here
    // does not ask early.
    relay.go_down(true);
    for secs in [30, 60, 120, 240, 300, 300] {
        waiting(sim, "the retry", Duration::from_secs(secs));
        phone.remote.clone().watch(true);
        waiting(sim, "the same retry after a change", Duration::from_secs(secs));
        sim.pass(Duration::from_secs(secs));
    }
    phone.remote.network_back();
    waiting(sim, "the first wait again once the network is back", Duration::from_secs(30));
    relay.go_down(false);
    phone.remote.network_back();
    eventually(&relay, "listed again", || relay.lists(&id));

    // Down again after an answer: the wait starts over, and the network coming back asks at once.
    relay.go_down(true);
    waiting(sim, "the retry after that", Duration::from_secs(30));
    relay.go_down(false);
    let polls = relay.asked_for("noriRemote.poll");
    phone.remote.network_back();
    eventually(&relay, "asked again once the network is back", || relay.asked_for("noriRemote.poll") > polls);
    relay.close();
}

#[test]
fn leaving_gives_up_the_held_poll_and_leaves_nothing_waiting() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let sim = &relay.sim;
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    let id = phone.remote.id();
    eventually(&relay, "the held poll", || relay.parked(&id) && relay.lists(&id));
    phone.remote.clone().serve(false);
    eventually(&relay, "left, its poll no longer held", || !relay.parked(&id) && !relay.lists(&id));
    assert!(sim.waits().is_empty(), "no timer waits: {:?}", sim.waits());
    // Stopping gives up the rest at once.
    phone.remote.clone().stop();
    phone.remote.sent();
    assert_eq!(Arc::strong_count(&phone.remote), 1, "no task of the remote runs");
    relay.close();
}

#[test]
fn sends_reach_the_relay_in_the_order_made() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    desk.remote.clone().watch(true);
    let phone_id = phone.remote.id();
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    // Its sends take from none to 170 ms each on the way.
    relay.lag(&desk.remote.id(), 0);
    for ms in 1..=12 {
        desk.remote.clone().send(phone_id.clone(), Op::Seek { ms: ms * 1_000 });
    }
    let told: Vec<Op> = (0..12).map(|_| phone.told()).collect();
    assert_eq!(told, (1..=12).map(|ms| Op::Seek { ms: ms * 1_000 }).collect::<Vec<_>>());
    relay.close();
}

#[test]
fn a_mirrored_clock_is_learned_in_a_burst_then_every_quarter_minute() {
    let relay = Relay::new();
    let sim = &relay.sim;
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().watch(false);
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored, playing", |r| r.active().filter(|m| m.playing));
    eventually(&relay, "the first exchange", || relay.clocks() == 1);
    let gap = Duration::from_millis(250);
    for sent in 2..=clock::BURST {
        waiting(sim, "the burst's gap", gap);
        sim.pass(gap);
        eventually(&relay, "the burst's next exchange", || relay.clocks() == sent);
    }
    let every = Duration::from_micros(clock::EVERY_US as u64);
    waiting(sim, "the quarter minute", every);
    sim.pass(every - gap);
    assert_eq!(relay.clocks(), clock::BURST, "none before the quarter minute");
    sim.pass(gap);
    eventually(&relay, "the next exchange", || relay.clocks() == clock::BURST + 1);
    relay.close();
}

/// Playback moved from the phone to the desk, and pulled from the phone by the desk, through the relay
/// and through the doors: the desk is told the queue with no timer run out (the clock never moves).
#[test]
fn a_hand_over_reaches_the_device_without_waiting() {
    for (case, nearby, pull) in [("handed, relay", false, false), ("pulled, relay", false, true), ("handed, door", true, false), ("pulled, door", true, true)] {
        let relay = if nearby { Relay::absent() } else { Relay::new() };
        let made = |kind, name: &str| {
            let announced = Arc::new(Announced::default());
            let d = Device::with(&relay, ann(), kind, name, nearby.then(|| announced.clone() as Arc<dyn Discovery>), queue(Arc::default()));
            (d, announced)
        };
        let ((phone, phone_door), (desk, desk_door)) = (made(DeviceKind::Phone, "Phone"), made(DeviceKind::Desktop, "Desk"));
        phone.playing(&["s1", "s2"], 1);
        desk.queued(&["d1"]);
        phone.remote.clone().serve(true);
        desk.remote.clone().serve(true);
        phone.remote.clone().watch(true);
        desk.remote.clone().watch(true);
        if nearby {
            for (d, door) in [(&desk, &phone_door), (&phone, &desk_door)] {
                let door = door.0.lock().clone().expect("a door");
                d.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
            }
        }
        let (phone_id, desk_id) = (phone.remote.id(), desk.remote.id());
        desk.until(case, |r| r.devices().into_iter().find(|d| d.id == phone_id && d.state.as_ref().is_some_and(|s| s.playing)));
        phone.until(case, |r| r.devices().into_iter().find(|d| d.id == desk_id && d.state.is_some()));
        if pull {
            desk.remote.clone().pick(Some(phone_id.clone()));
            desk.until(case, |r| r.active().filter(|m| m.playing));
        }
        let started = relay.sim.now_us();
        if pull {
            desk.remote.clone().pick(None);
        } else {
            phone.remote.clone().pick(Some(desk_id.clone()));
        }
        let Op::Replace { songs, index: 1, play: true, .. } = desk.told() else { panic!("{case}: the queue handed") };
        let took = relay.sim.now_us() - started;
        assert_eq!(songs.len(), 2, "{case}");
        assert_eq!(phone.told(), Op::Pause, "{case}");
        assert_eq!(took, 0, "{case}: the queue waited for a timer");
        relay.close();
    }
}

#[test]
fn a_device_handed_the_queue_does_not_follow_the_one_that_handed_it() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 1);
    desk.queued(&["d1"]);
    for d in [&phone, &desk] {
        d.remote.clone().serve(true);
        d.remote.clone().watch(true);
    }
    let (phone_id, desk_id) = (phone.remote.id(), desk.remote.id());
    desk.remote.clone().discover_active(true);
    desk.until("the desk follows the phone", |r| r.active().filter(|m| m.id == phone_id));
    phone.until("the phone sees the desk", |r| r.devices().into_iter().find(|d| d.id == desk_id && d.state.is_some()));
    phone.remote.clone().pick(Some(desk_id.clone()));
    let queue = desk.told();
    assert!(matches!(queue, Op::Replace { play: true, .. }));
    desk.took(&queue);
    assert_eq!(phone.told(), Op::Pause);
    // The desk's song is still loading, and the phone has said a state since the hand-off but not its
    // pause, when the desk's window comes into sight again.
    phone.remote.clone().played(Playing { playing: true, position_ms: 5_000, volume: Some(41), ..Default::default() });
    desk.until("the desk hears the phone after the hand-off", |r| r.devices().into_iter().find(|d| d.id == phone_id && d.state.as_ref().is_some_and(|s| s.volume == Some(41))));
    desk.remote.clone().discover_active(true);
    relay.sim.pass(Duration::from_secs(5));
    assert!(desk.remote.active().is_none(), "the desk plays the queue handed to it");
    relay.close();
}
