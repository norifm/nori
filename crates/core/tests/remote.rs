//! Remote control and jams through the core's public calls, against a sync server kept in memory and
//! doors on this machine: devices of one account controlling each other, and a jam with a host, an
//! admin and guests.

use nori_core::ItemKey;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Weak};
use std::task::{Poll, Waker};
use std::io::{BufRead, BufReader, Read, Write};
use std::time::Duration;

use nori_core::client::{Client, NetProfile, Starrable};
use nori_core::library::StarsShown;
use nori_core::providers::LibraryWait;
use nori_core::remote::{DevicePage, jam_join, Controls, JamCall, Press, JamGuests, JamJoin, JamStart, JamView, Discovery, Follower, JamAudio, JamControls, Lead, Listening, Playing, Reach, Remote, RemoteMe, RemotePlayer, RemoteShown, Sight};
use nori_core::transport::{Exchange, FailureKind, Transport, TransportError, TransportResponse};
use nori_player::playlist::Hand;
use nori_core::race::{LyricsPick, LyricsShown};
use nori_core::settings::{SavedServer, StoredPrefs};
use nori_core::sync::{Came, Here, PairingView, Plays, ProfilesSynced, Reach as SyncReach, RemoteRoom, SyncClient, SyncEvent, SyncState, Syncing};
use nori_sync::hub::HubSockets;
use nori_core::{Core, ServerConfig, Song};
use nori_model::LyricsTiming;
use nori_remote::wire::{Answer, Body, DeviceKind, DeviceState, Event, GroupSaid, JamSaid, Member, Op, Outgoing, Refusal, Role, Unreachable};
use nori_tasks::{Busy, Native, Tasks};
use parking_lot::Mutex;

const SERVER: &str = "http://octo:5274";

/// A device's queue over `settings`, its wall clock standing still: an undo is offered however slow the
/// machine.
fn queue(settings: Arc<nori_core::settings_store::Settings>) -> Arc<nori_queue::Session> {
    Arc::new(nori_queue::Session::with_clock(settings, || START_US / 1_000))
}

/// When a test starts on its simulated clock, µs.
const START_US: i64 = 1_000_000_000_000;

/// A server whose library is a few songs, the sync server, and the network between the devices.
struct Relay {
    /// Itself, for what reaches it after the device gave up on the request.
    me: Weak<Relay>,
    /// Idle connections to each door by port, kept alive as a platform's HTTP client keeps them (a
    /// connection each would leave the machine's ports waiting to close).
    lan: Mutex<HashMap<u16, Vec<BufReader<std::net::TcpStream>>>>,
    /// Where every device's remote work runs, on a clock the test moves.
    sim: Arc<Native>,
    devices: Mutex<Vec<Weak<Remote>>>,
    /// Every endpoint asked, with its id parameter.
    asked: Mutex<Vec<String>>,
    /// A door's poll answers come back 250 ms late.
    door_late: std::sync::atomic::AtomicBool,
    /// Requests to doors are refused, as by a device gone from the network; those under way still answer.
    doors_refuse: Mutex<Option<Duration>>,
    /// Some while the devices with doors are frozen: what comes to a door waits here, unanswered.
    door_backlog: Mutex<Option<Vec<Exchange>>>,
    /// Drop the reply after a library has taken the next request.
    lose_library_reply: std::sync::atomic::AtomicBool,
    retry_library_post: std::sync::atomic::AtomicBool,
    library_posts: Mutex<Vec<usize>>,
    /// What was sent to doors, as anyone on the network can record it.
    posts: Mutex<Vec<Exchange>>,
    /// A command someone on the network writes into the next answer a door gives a poll.
    forged: Mutex<Option<Op>>,
    /// The server is a Navidrome that shares playlists.
    navidrome: std::sync::atomic::AtomicBool,
    /// Share requests return the requested part labeled as the whole file.
    direct_fetch: Mutex<Option<bool>>,
    failed_pings: std::sync::atomic::AtomicUsize,
    parts_as_whole: std::sync::atomic::AtomicBool,
    stream_parts: Mutex<std::collections::VecDeque<TransportResponse>>,
    /// Time until Navidrome replies to createShare, then to reads of the public playlist.
    create_delay: Mutex<Duration>,
    share_delay: Mutex<Duration>,
    /// Hold the next successful unstar reply after the server took the change.
    unstar_reply: Mutex<Option<futures_channel::oneshot::Receiver<()>>>,
    /// The devices' network is metered (mobile data).
    metered: std::sync::atomic::AtomicBool,
    /// LRCLIB's answer for any song.
    lrclib: Mutex<Option<String>>,
    /// The sync server devices meet at.
    sync: nori_sync::hub::Hub,
    /// Hold the next account device's incoming messages until its sockets wake.
    start_asleep: std::sync::atomic::AtomicBool,
    /// Each account's devices' syncs, the first made first: one group each.
    groups: Mutex<HashMap<String, Vec<Arc<Syncing>>>>,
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

impl Relay {
    fn new() -> Arc<Relay> {
        let sim = Arc::new(Native::simulated("nori-remote-test", START_US).unwrap());
        let sync = nori_sync::hub::Hub::on(sim.clone());
        Arc::new_cyclic(|me| Relay { me: me.clone(), lan: Mutex::default(), sim, devices: Mutex::default(), asked: Mutex::default(), door_late: Default::default(), doors_refuse: Default::default(), door_backlog: Default::default(), lose_library_reply: Default::default(), retry_library_post: Default::default(), library_posts: Mutex::default(), posts: Mutex::default(), forged: Mutex::default(), navidrome: Default::default(), direct_fetch: Default::default(), failed_pings: Default::default(), parts_as_whole: Default::default(), stream_parts: Mutex::default(), create_delay: Mutex::default(), share_delay: Mutex::default(), unstar_reply: Mutex::default(), metered: Default::default(), lrclib: Default::default(), sync, start_asleep: Default::default(), groups: Mutex::default() })
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().clone()
    }

    /// How many times `endpoint` was asked.
    fn asked_for(&self, endpoint: &str) -> usize {
        self.asked.lock().iter().filter(|a| a.split(' ').next() == Some(endpoint)).count()
    }

    fn offline(&self, devices: &[&Device]) {
        self.sync.wall(true);
        for d in devices {
            d.group.as_ref().unwrap().1.drop_all();
        }
        self.sim.settle();
    }

    fn close(&self) {
        let devices = std::mem::take(&mut *self.devices.lock());
        for device in devices.into_iter().filter_map(|d| d.upgrade()) {
            device.stop();
        }
    }
}

#[async_trait::async_trait]
impl Transport for Relay {
    async fn get(&self, url: String, _timeout_ms: u32) -> Result<TransportResponse, TransportError> {
        self.send(Exchange { url, ..Default::default() }).await
    }

    async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> {
        if request.url.ends_with("/jam-audio") {
            assert_eq!(request.url, "https://sync.example/private/jam-audio");
            assert!(request.same_origin_only);
            let mut uploads = self.posts.lock();
            let mut headers = vec![];
            let (status, body) = if let Some(bytes) = &request.body {
                assert_eq!(request.headers["Authorization"], "Bearer s8jlUKVH7Bn_gdKo0u2nb_XQh7pUYqKs-wGrFjQ4ts0");
                assert!(!bytes.windows(128).any(|s| s == &song_file("s1")[..128]));
                if request.headers["Content-Type"] == "application/json" {
                    let query: serde_json::Value = serde_json::from_slice(bytes).unwrap();
                    let start = query["start"].as_u64().unwrap() as usize;
                    assert_eq!(query, serde_json::json!({
                        "kind": "subsonic", "servers": [SERVER, "https://guest.example"], "id": "s1", "start": start,
                    }));
                    self.asked.lock().push(format!("fetch {start}"));
                    if self.direct_fetch.lock().unwrap() {
                        uploads.push(Exchange { body: Some(song_file("s1")[start..].to_vec()), ..request });
                        (201, serde_json::json!({"ticket":format!("{:064x}", uploads.len()), "total":3000}).to_string().into_bytes())
                    } else {
                        (502, vec![])
                    }
                } else {
                    assert_eq!(request.headers["Content-Type"], "application/octet-stream");
                    uploads.push(request);
                    (201, format!("{:064x}", uploads.len()).into_bytes())
                }
            } else if let Some(auth) = request.headers.get("Authorization") {
                let ticket = usize::from_str_radix(auth.strip_prefix("Bearer ").unwrap(), 16).unwrap();
                uploads[ticket - 1].body.clone().map_or((404, vec![]), |bytes| (200, bytes))
            } else {
                if self.direct_fetch.lock().is_some() {
                    headers.push(nori_core::transport::HttpHeader { name: "x-nori-jam-source".into(), value: "fetch-v1".into() });
                }
                (200, b"nori-jam-audio-v1".to_vec())
            };
            return Ok(TransportResponse { status, body, headers });
        }
        if door_port(&request.url).is_some() {
            self.asked.lock().push(format!("lan {}", request.url));
            let refusal = *self.doors_refuse.lock();
            if let Some(wait) = refusal {
                // A guest's loader calls the door synchronously on the test thread.
                if !wait.is_zero() {
                    self.sim.pass(wait);
                }
                return Err(TransportError::Failed { kind: FailureKind::Connect, detail: Some("refused".into()) });
            }
            let frozen = self.door_backlog.lock().as_mut().map(|waiting| waiting.push(request.clone())).is_some();
            if frozen {
                self.sim.sleep(Duration::from_millis(request.timeout_ms.into())).await;
                return Err(TransportError::Failed { kind: FailureKind::Timeout, detail: None });
            }
            let late = self.door_late.load(Ordering::Relaxed) && request.url.contains("noriRemote.poll");
            if request.url.contains("noriRemote.library") {
                self.library_posts.lock().push(request.body.as_ref().unwrap().len());
            }
            if request.url.contains("noriRemote.send") {
                self.posts.lock().push(request.clone());
            }
            let polled = request.url.contains("noriRemote.poll");
            let lose = request.url.contains("noriRemote.library") && self.lose_library_reply.swap(false, Ordering::Relaxed);
            let relay = self.me.upgrade().unwrap();
            let mut answer = off_thread(Some(self.sim.busy()), move || {
                if request.url.contains("noriRemote.library") && relay.retry_library_post.swap(false, Ordering::Relaxed) {
                    assert_eq!(relay.lan_exchange(&request).unwrap().status, 200);
                }
                relay.lan_exchange(&request)
            }).await;
            if lose {
                assert_eq!(answer.unwrap().status, 200);
                return Err(TransportError::Failed { kind: FailureKind::Io, detail: Some("connection reset".into()) });
            }
            if late {
                self.sim.sleep(Duration::from_millis(250)).await;
            }
            if let (true, Ok(answer)) = (polled, &mut answer) {
                if let Some(op) = self.forged.lock().take() {
                    let mut said: Answer = nori_pack::from_slice(&answer.body).unwrap();
                    let body = Body::Command { id: 900 + self.posts.lock().len() as u64, jam: None, op: Box::new(op) };
                    said.events = vec![Event { seq: 1, room: String::new(), from: String::new(), body }];
                    answer.body = nori_pack::to_vec_named(&said).unwrap();
                }
            }
            return answer;
        }
        if let Some(body) = self.lrclib.lock().clone().filter(|_| request.url.starts_with("https://lrclib.net/api/get")) {
            return Ok(TransportResponse { status: 200, body: body.into_bytes(), headers: Vec::new() });
        }
        if request.url == format!("{SERVER}/") && !self.navidrome.load(Ordering::Relaxed) {
            return Ok(TransportResponse { status: 200, body: br#"{"status":"ok"}"#.to_vec(), headers: Vec::new() });
        }
        // A Navidrome's share holds s1.
        if let Some(path) = request.url.strip_prefix(&format!("{SERVER}/share/")).filter(|_| self.navidrome.load(Ordering::Relaxed)) {
            self.asked.lock().push(format!("share {path}"));
            if let Some(share) = path.strip_suffix("/m3u") {
                let delay = *self.share_delay.lock();
                if !delay.is_zero() {
                    self.sim.sleep(delay).await;
                }
                let body = format!("/share/s/h.eyJpZCI6InMxIn0.{share}-0\n").into_bytes();
                return Ok(TransportResponse { status: 200, body, headers: Vec::new() });
            }
            if path.starts_with("img/") {
                return Ok(TransportResponse { status: 200, body: b"\xff\xd8\xffpublic".to_vec(), headers: Vec::new() });
            }
            let mut answer = song_bytes("s1", request.headers.get("Range"));
            if self.parts_as_whole.load(Ordering::Relaxed) {
                answer.status = 200;
                answer.headers.clear();
            }
            return Ok(answer);
        }
        let Some(rest) = request.url.strip_prefix(&format!("{SERVER}/rest/")) else {
            return Err(TransportError::Failed { kind: FailureKind::Connect, detail: Some("unreachable".into()) });
        };
        let (endpoint, query) = rest.split_once('?').unwrap_or((rest, ""));
        let params: HashMap<String, String> = query.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), decode(v))).collect();
        self.asked.lock().push(format!("{endpoint} {} {}", params.get("id").map_or("", String::as_str), params.get("dev").map_or("", String::as_str)));
        if endpoint == "unstar" {
            let reply = self.unstar_reply.lock().take();
            if let Some(reply) = reply { reply.await.unwrap(); }
        }
        if endpoint == "stream" && params.get("u").map(String::as_str) == Some("ann") {
            if self.direct_fetch.lock().is_some() { assert_eq!(params["format"], "raw"); }
            if let Some(part) = self.stream_parts.lock().pop_front() {
                return Ok(part);
            }
            return Ok(song_bytes(params.get("id").map_or("", String::as_str), request.headers.get("Range")));
        }
        let navidrome = self.navidrome.load(Ordering::Relaxed);
        let body = match endpoint {
            "search3" if params.get("query").is_some_and(|q| q == "large") => {
                let songs = (0..100).map(|i| serde_json::json!({"id":i.to_string(),"title":"音".repeat(300),"starred":"today","playCount":7,"userRating":5,"path":"/private/song","coverArt":"file:///private/cover.jpg"})).collect::<Vec<_>>();
                serde_json::json!({"subsonic-response":{"status":"ok","searchResult3":{"song":songs}}}).to_string().into_bytes()
            }
            "getCoverArt" if params.get("id").is_some_and(|id| id == "art & 1") => b"\xff\xd8\xfftest".to_vec(),
            // One cover, each account's told apart; Gus's account does not see the second.
            "getCoverArt" if params.get("id").is_some_and(|id| id == "al-1" || id == "al-2") => match params.get("u").map(String::as_str) {
                Some("ann") => b"\xff\xd8\xffhost".to_vec(),
                Some("gus") if params["id"] == "al-1" => b"\xff\xd8\xffown".to_vec(),
                _ => br#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"not found"}}}"#.to_vec(),
            },
            "getAlbumInfo2" if navidrome => serde_json::json!({"subsonic-response":{"status":"ok","albumInfo":{"largeImageUrl":format!("{SERVER}/share/img/token?size=1200")}}}).to_string().into_bytes(),
            "getGenres" => br#"{"subsonic-response":{"status":"ok","genres":{"genre":[{"value":"Ambient","songCount":2,"albumCount":1}]}}}"#.to_vec(),
            "getLyricsBySongId" if params.get("id").is_some_and(|id| id == "guest-lyrics") => br#"{"subsonic-response":{"status":"ok","lyricsList":{"structuredLyrics":[{"synced":true,"line":[{"start":1500,"value":"timed"}]}]}}}"#.to_vec(),
            "ping" if self.failed_pings.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok() => return Ok(TransportResponse { status: 503, body: vec![], headers: vec![] }),
            "ping" if navidrome => br#"{"subsonic-response":{"status":"ok","version":"1.16.1","type":"navidrome","serverVersion":"0.55.0"}}"#.to_vec(),
            "createPlaylist" if navidrome => {
                let id = format!("pl{}", self.asked_for("createPlaylist"));
                serde_json::json!({"subsonic-response":{"status":"ok","version":"1.16.1","playlist":{"id":id,"name":"jam","songCount":0}}}).to_string().into_bytes()
            }
            "createShare" if navidrome => {
                let id = format!("sh{}", self.asked_for("createShare"));
                let delay = *self.create_delay.lock();
                if !delay.is_zero() {
                    self.sim.sleep(delay).await;
                }
                serde_json::json!({"subsonic-response":{"status":"ok","version":"1.16.1","shares":{"share":[{"id":id,"url":format!("{SERVER}/share/{id}")}]}}}).to_string().into_bytes()
            }
            "updatePlaylist" | "updateShare" | "deleteShare" | "deletePlaylist" if navidrome => br#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#.to_vec(),
            "ping" | "star" | "unstar" => br#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#.to_vec(),
            _ => br#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"not here"}}}"#.to_vec(),
        };
        Ok(TransportResponse { status: 200, body, headers: Vec::new() })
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
        let (port, target) = door_port(&request.url).unwrap();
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
        let method = request.method().name();
        let body = request.body.as_deref().unwrap_or_default();
        if method == "POST" {
            let kind = if target.starts_with("/rest/noriRemote.library?") { "application/octet-stream" } else { "application/msgpack" };
            assert_eq!(request.headers["Content-Type"], kind);
        }
        let read = |e: std::io::Error| TransportError::Failed { kind: FailureKind::Interrupted, detail: Some(e.to_string()) };
        let range = request.headers.get("Range").map_or_else(String::new, |r| format!("Range: {r}\r\n"));
        write!(r.get_mut(), "{method} {target} HTTP/1.1\r\n{range}Content-Length: {}\r\n\r\n", body.len()).map_err(read)?;
        r.get_mut().write_all(body).map_err(read)?;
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

/// The port and target of a request to a door: any IPv4 address, each of this machine's (a door listens
/// on every interface), reached at 127.0.0.1.
fn door_port(url: &str) -> Option<(u16, &str)> {
    let rest = url.strip_prefix("http://")?;
    let (host, rest) = rest.split_once(':')?;
    host.parse::<std::net::Ipv4Addr>().ok()?;
    let (port, target) = rest.split_at(rest.find('/')?);
    Some((port.parse().ok()?, target))
}

/// Song `id`'s file on the server: a byte pattern of its own, 3000 bytes; the part `range` asks for.
fn song_bytes(id: &str, range: Option<&String>) -> TransportResponse {
    let file = song_file(id);
    let Some((from, to)) = range.and_then(|r| r.strip_prefix("bytes=")?.split_once('-')) else {
        return TransportResponse { status: 200, body: file, headers: Vec::new() };
    };
    let from: usize = from.parse().unwrap();
    let to = to.parse::<usize>().map_or(file.len() - 1, |t| t.min(file.len() - 1));
    let header = |name: &str, value: String| nori_core::transport::HttpHeader { name: name.into(), value };
    let headers = vec![header("content-range", format!("bytes {from}-{to}/{}", file.len())), header("content-type", "audio/flac".into())];
    TransportResponse { status: 206, body: file[from..=to].to_vec(), headers }
}

fn song_file(id: &str) -> Vec<u8> {
    (0..3000u32).map(|i| (i as u8).wrapping_add(id.bytes().fold(0, u8::wrapping_add))).collect()
}

/// A port of this machine where nothing answers: bound by this process for its whole run, never
/// accepting, so no test's door takes it; a request meets a refused connection there.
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
struct Player(Mutex<Sender<Op>>, Arc<std::sync::atomic::AtomicUsize>);

impl RemotePlayer for Player {
    fn stop_cast(&self) { self.1.fetch_add(1, Ordering::Relaxed); }
    fn apply(&self, op: Op) {
        let _ = self.0.lock().send(op);
    }
}

type Look = Box<dyn Fn() + Send>;

/// Keeps each jam end the remote was told of (the host's name), and each caller it was told of.
#[derive(Clone, Default)]
struct Shown {
    casts_stopped: Arc<std::sync::atomic::AtomicUsize>,
    ended: Arc<Mutex<Vec<Option<String>>>>,
    called: Arc<Mutex<Vec<JamCall>>>,
    /// How often it was told to read the devices again.
    changes: Arc<AtomicUsize>,
    /// What is looked at each time.
    look: Arc<Mutex<Option<Look>>>,
}

impl RemoteShown for Shown {
    fn marks_changed(&self) {}

    fn changed(&self) {
        self.changes.fetch_add(1, Ordering::Relaxed);
        if let Some(look) = &*self.look.lock() {
            look();
        }
    }

    fn jam_ended(&self, host: Option<String>) {
        self.ended.lock().push(host);
    }

    fn jam_called(&self, call: JamCall) {
        self.called.lock().push(call);
    }
}

fn ann() -> ServerConfig {
    ServerConfig { url: SERVER.into(), user: "ann".into(), password: "pw".into(), ..Default::default() }
}

/// Opens a jam on `d`; its invite.
fn opened(d: &Device) -> String {
    d.lag();
    d.sim.run("a jam opened", d.remote.clone().jam_open()).unwrap().expect("a jam opened")
}

/// Joins the jam `link` invites to from a device of no account, as `name`; its pass.
fn joined(relay: &Arc<Relay>, link: String, name: String) -> nori_core::remote::JamPass {
    let settings = nori_core::settings_store::Settings::new();
    match relay.sim.run("joined", jam_join(relay.clone(), settings, None, link, name)).unwrap() {
        JamJoin::Joined { pass } => pass,
        other => panic!("not joined: {other:?}"),
    }
}

/// Moves the test's clock until `ready`, for what does not tell a device's change notices.
fn eventually(relay: &Relay, what: &str, ready: impl Fn() -> bool) {
    relay.sim.until(what, || ready().then_some(()));
}

/// The sync server's room of the jam `link` invites to.
fn room_of(link: &str) -> nori_sync::RoomName {
    let Some(nori_core::remote::Invite::Sync { key, host, .. }) = nori_core::remote::parse_invite(link) else { panic!("not a jam on the sync server: {link}") };
    nori_sync::JamSeal::joining(&key, &host).unwrap().room()
}

struct Device {
    sim: Arc<Native>,
    core: Arc<Core>,
    client: Arc<Client>,
    remote: Arc<Remote>,
    ops: Receiver<Op>,
    shown: Shown,
    /// Its sync and its sockets to the sync server, in its account's group; none for a jam's guest.
    group: Option<(Arc<Syncing>, Arc<HubSockets>)>,
    _dir: Option<nori_testdir::TempDir>,
}

/// A device of ann's group whose remote control the test speaks by hand, as `id`: what it hears, and
/// what it says.
struct Puppet {
    id: String,
    /// Its profile's id on the puppet.
    profile: String,
    settings: Arc<nori_core::settings_store::Settings>,
    syncing: Arc<Syncing>,
    net: Arc<HubSockets>,
    heard: Arc<Mutex<Vec<GroupSaid>>>,
    _room: Arc<dyn RemoteRoom>,
    _dir: nori_testdir::TempDir,
}

/// What a puppet's remote control hears.
struct PuppetRoom(Arc<Mutex<Vec<GroupSaid>>>);

impl RemoteRoom for PuppetRoom {
    fn ready(&self, _: String) {}
    fn in_room(&self, _: nori_core::sync::InRoom) {}
    fn keyed(&self) {}
    fn clock_changed(&self) {}
    fn changed(&self, _: nori_sync::LanTargets) {}
    fn heard(&self, _: String, message: nori_remote::wire::packed::GroupMessage) {
        self.0.lock().push(message.read().unwrap());
    }
    fn left(&self, _: String) {}
    fn elsewhere(&self) {}
}

impl Puppet {
    fn new(relay: &Arc<Relay>, id: &str) -> Puppet {
        let puppet = Puppet::with(relay, id, vec![]);
        puppet.opened(&puppet.profile.clone());
        puppet
    }

    /// A puppet with ann's profile and `others`, the first of them open for remote control.
    fn on_another(relay: &Arc<Relay>, id: &str, others: Vec<SavedServer>) -> Puppet {
        let puppet = Puppet::with(relay, id, others);
        let other = puppet.settings.with_prefs(|p| p.active_server_id.clone()).unwrap();
        puppet.opened(&other);
        puppet
    }

    fn with(relay: &Arc<Relay>, id: &str, others: Vec<SavedServer>) -> Puppet {
        let dir = nori_testdir::TempDir::new("remote-puppet");
        let settings = nori_core::settings_store::Settings::new();
        let prefs = settings.open(&dir.path().join("app.db").to_string_lossy()).unwrap();
        let profile = profile_of(&ann());
        let active = others.first().unwrap_or(&profile).id.clone();
        settings.put(StoredPrefs { active_server_id: active, servers: std::iter::once(profile.clone()).chain(others).collect(), sync: true, ..prefs });
        let (syncing, net) = relay.grouped(&settings, &ann(), id);
        let heard = Arc::new(Mutex::new(Vec::new()));
        let room: Arc<dyn RemoteRoom> = Arc::new(PuppetRoom(heard.clone()));
        Puppet { id: id.into(), profile: profile.id, settings, syncing, net, heard, _room: room, _dir: dir }
    }

    /// As a client's remote does for profile `local` once made: attached to the group's room, it says
    /// who it is, asking the others. The group's first device is in no room yet.
    fn opened(&self, local: &str) {
        let me = Member { id: self.id.clone(), name: self.id.clone(), kind: DeviceKind::Phone, state: None };
        self.syncing.remote_open(local.into(), self._room.clone(), nori_sync::RemoteCard { id: me.id.clone(), name: me.name.clone(), kind: me.kind });
        let hello = GroupSaid::Here { member: Box::new(me), ask: true, instance: None, catalogs: vec![] };
        self.syncing.remote_say(local, None, hello.message().unwrap());
    }

    /// Says `said` to `to`'s device, or every device of the group.
    fn say(&self, to: Option<&Device>, said: GroupSaid) {
        assert!(self.syncing.remote_say(&self.profile, to.map(Device::group_id), said.message().unwrap()), "said");
    }

    /// Says it serves, playing `state`.
    fn here(&self, state: DeviceState) {
        self.say(None, GroupSaid::Here { member: Box::new(Member { id: self.id.clone(), name: self.id.clone(), kind: DeviceKind::Phone, state: Some(state) }), ask: false, instance: None, catalogs: vec![] });
    }

    /// The commands it heard, with their ids.
    fn commands(&self) -> Vec<(String, u64, Op)> {
        self.heard.lock().iter().filter_map(|s| match s {
            GroupSaid::Event { from, to, body: Body::Command { id, op, .. }, .. } if *to == self.id => Some((from.clone(), *id, (**op).clone())),
            _ => None,
        }).collect()
    }

    /// The answers it heard.
    fn answers(&self) -> Vec<(u64, Option<Refusal>)> {
        self.heard.lock().iter().filter_map(|s| match s {
            GroupSaid::Event { to, body: Body::Ack { id, refusal }, .. } if *to == self.id => Some((*id, *refusal)),
            _ => None,
        }).collect()
    }
}

/// What sync tells a test's device: nothing it acts on.
struct Synced;

impl SyncClient for Synced {
    fn here(&self) -> Here {
        Here { kind: Default::default(), plays: Plays::ServersAndPlugins, copied: vec!["subsonic".into()], plugins: vec![] }
    }
    fn profiles(&self, _: ProfilesSynced) {}
    fn event(&self, _: SyncEvent) {}
    fn changed(&self) {}
}

/// The profile an account's device keeps for `config`.
fn profile_of(config: &ServerConfig) -> SavedServer {
    SavedServer { id: format!("{}-{}", config.user, nori_core::settings::new_server_id()), name: "Home".into(), url: config.url.clone(), user: config.user.clone(), password: config.password.clone(), ..Default::default() }
}

impl Relay {
    /// A sync for the device whose settings `settings` keep, in the group of `config`'s account: the
    /// first device makes it when the second pairs. It is a phone playing in the background, whose
    /// keep-alives ride on the audio: sync arms no timer of its own.
    fn grouped(&self, settings: &Arc<nori_core::settings_store::Settings>, config: &ServerConfig, name: &str) -> (Arc<Syncing>, Arc<HubSockets>) {
        let net = HubSockets::new(&self.sync, Some(self.sim.clone()));
        if self.start_asleep.swap(false, Ordering::Relaxed) {
            net.sleep(true);
        }
        let sim = self.sim.clone();
        let syncing = Syncing::new(settings.clone(), net.clone(), Arc::new(Synced), SyncReach::Phone, Box::new(move || sim.clone() as Arc<dyn Tasks>));
        net.tell(&syncing);
        syncing.playing(true);
        let key = format!("{}:{}", config.user, config.password);
        let first = self.groups.lock().get(&key).and_then(|g| g.first().cloned());
        if let Some(old) = first.filter(|_| !nori_sync::paired(settings)) {
            syncing.pair_show(name.into());
            let link = self.sim.until("a code", || match syncing.pairing() { PairingView::Code { link, .. } => Some(link), _ => None });
            assert_eq!(old.pair_take(link, Came::Camera, "First".into()), None);
            self.sim.until("what to confirm", || matches!(old.pairing(), PairingView::Confirm { .. }).then_some(()));
            self.sim.until("the new device asks", || matches!(syncing.pairing(), PairingView::Join { .. }).then_some(()));
            old.pair_confirm(false);
            syncing.pair_join();
            self.sim.until("paired", || (syncing.pairing() == PairingView::Paired).then_some(()));
            syncing.pair_cancel();
            old.pair_cancel();
            let local = settings.with_prefs(|p| p.active_server_id.clone()).unwrap();
            self.sim.until("the profile synced", || (syncing.state() == SyncState::Connected && syncing.synced(local.clone())).then_some(()));
        }
        self.groups.lock().entry(key).or_default().push(syncing.clone());
        (syncing, net)
    }
}

/// Where a host keeps its jam for its app starting again.
const HOSTED: &str = "hostedJam";

impl Device {
    fn new(relay: &Arc<Relay>, config: ServerConfig, kind: DeviceKind, name: &str) -> Device {
        Device::found(relay, config, kind, name, None)
    }

    fn found(relay: &Arc<Relay>, config: ServerConfig, kind: DeviceKind, name: &str, discovery: Option<Arc<dyn Discovery>>) -> Device {
        Device::with(relay, config, kind, name, discovery, queue(Arc::default()))
    }

    /// An account's device (a guest's has no group) keeps its settings in a directory of its own
    /// unless `session` keeps them already, with its account's profile in use.
    fn with(relay: &Arc<Relay>, config: ServerConfig, kind: DeviceKind, name: &str, discovery: Option<Arc<dyn Discovery>>, session: Arc<nori_queue::Session>) -> Device {
        let account = kind != DeviceKind::Guest;
        let (session, dir) = match account && session.settings.app_db().is_none() {
            true => {
                let dir = nori_testdir::TempDir::new("remote-device");
                let settings = nori_core::settings_store::Settings::new();
                let prefs = settings.open(&dir.path().join("app.db").to_string_lossy()).unwrap();
                settings.put(prefs);
                (queue(settings), Some(dir))
            }
            false => (session, None),
        };
        let settings = session.settings.clone();
        if account && settings.with_prefs(|p| p.servers.is_empty()).unwrap_or(true) {
            let profile = profile_of(&config);
            settings.change(|p| StoredPrefs { active_server_id: profile.id.clone(), servers: vec![profile.clone()], sync: true, remote_control: true, ..p.clone() });
        }
        let group = account.then(|| relay.grouped(&settings, &config, name));
        let core = Core::new(String::new(), "remote".into(), session).unwrap();
        core.configure(config).unwrap();
        let client = Client::new(core.clone(), relay.clone(), Default::default());
        client.set_profile(NetProfile { url: SERVER.into(), ..Default::default() });
        let (ops_to, ops) = channel();
        let shown = Shown::default();
        let (me, player) = (RemoteMe { name: name.into(), kind }, Arc::new(Player(Mutex::new(ops_to), shown.casts_stopped.clone())));
        let remote = Remote::with_tasks(client.clone(), me, player, Arc::new(shown.clone()), discovery, group.as_ref().map(|(s, _)| s.clone()), relay.sim.clone());

        relay.devices.lock().push(Arc::downgrade(&remote));
        Device { sim: relay.sim.clone(), core, client, remote, ops, shown, group, _dir: dir }
    }

    /// A device of no account that joined the jam `link` invites to as `name`: its guest profile open,
    /// its sync never paired.
    fn guest(relay: &Arc<Relay>, link: impl Into<String>, name: &str) -> Device {
        Self::guest_on(relay, link.into(), name, None)
    }

    fn guest_on(relay: &Arc<Relay>, link: String, name: &str, server: Option<String>) -> Device {
        let pass = joined(relay, link, name.into());
        let profile = SavedServer { id: "guest".into(), kind: pass.kind, url: pass.url.clone(), api_key: pass.api_key, ..Default::default() };
        let dir = nori_testdir::TempDir::new("remote-guest");
        let settings = nori_core::settings_store::Settings::new();
        let prefs = settings.open(&dir.path().join("app.db").to_string_lossy()).unwrap();
        settings.put(StoredPrefs { sync: server.is_some(), sync_server: server, ..prefs });
        let session = queue(settings);
        let net = HubSockets::new(&relay.sync, Some(relay.sim.clone()));
        let sim = relay.sim.clone();
        let syncing = Syncing::new(session.settings.clone(), net.clone(), Arc::new(Synced), SyncReach::Computer, Box::new(move || sim.clone() as Arc<dyn Tasks>));
        net.tell(&syncing);
        let core = Core::new(String::new(), "remote".into(), session).unwrap();
        core.configure_profile(profile).unwrap();
        let client = Client::new(core.clone(), relay.clone(), Default::default());
        client.set_profile(NetProfile { url: pass.url, ..Default::default() });
        let (ops_to, ops) = channel();
        let shown = Shown::default();
        let (me, player) = (RemoteMe { name: name.into(), kind: DeviceKind::Guest }, Arc::new(Player(Mutex::new(ops_to), shown.casts_stopped.clone())));
        let remote = Remote::with_tasks(client.clone(), me, player, Arc::new(shown.clone()), None, Some(syncing.clone()), relay.sim.clone());
        relay.devices.lock().push(Arc::downgrade(&remote));
        Device { sim: relay.sim.clone(), core, client, remote, ops, shown, group: Some((syncing, net)), _dir: Some(dir) }
    }

    fn account(relay: &Arc<Relay>, kind: DeviceKind, name: &str) -> Device {
        Device::new(relay, ann(), kind, name)
    }

    /// An account's device whose app keeps its settings in `dir`, jams on; made again from the same
    /// `dir`, it is the same device after the app started again.
    fn kept(relay: &Arc<Relay>, dir: &nori_testdir::TempDir, kind: DeviceKind, name: &str) -> Device {
        let settings = nori_core::settings_store::Settings::new();
        let mut prefs = settings.open(&dir.path().join("app.db").to_string_lossy()).unwrap();
        prefs.remote_control = true;
        settings.put(prefs);
        Device::with(relay, ann(), kind, name, None, queue(settings))
    }

    /// Its app goes without a word (a crash): nothing it does at its end gets out or is kept.
    fn died(self) {
        let settings = &self.core.session.settings;
        let jam = settings.app_blob(HOSTED);
        let (_, net) = self.group.as_ref().expect("its sockets");
        net.blackhole(true);
        net.drop_all();
        self.remote.clone().stop();
        if let Some(jam) = jam {
            settings.keep_app_blob(HOSTED, jam);
        }
        settings.writer.flush();
    }

    /// What it sends reaches the sync server late, in order, as over a slow mobile network: every third
    /// frame a quarter second late, every other one at once, the rest 60 to 170 ms late. Its time
    /// requests go at once, but wait behind what is still on its way, so some exchanges come out
    /// lopsided.
    fn lag(&self) {
        let (_, net) = self.group.as_ref().expect("its sockets");
        net.lag(|k, time| {
            Duration::from_millis(match k as u64 {
                _ if time => 0,
                k if k % 3 == 0 => 250,
                k if k % 2 == 1 => 0,
                k => 60 + k * 53 % 110,
            })
        });
    }

    /// Moves the test's clock until `ready` gives a value.
    fn until<T>(&self, what: &str, mut ready: impl FnMut(&Remote) -> Option<T>) -> T {
        self.sim.until(what, || ready(&self.remote))
    }

    fn told(&self) -> Op {
        self.sim.until("an op for the player", || self.ops.try_recv().ok())
    }

    /// Its id in its group.
    fn group_id(&self) -> String {
        self.group.as_ref().and_then(|(s, _)| s.device()).expect("in a group")
    }

    /// Binary frames the device sent to the relay. Socket opens and keepalives are counted separately.
    fn billed(&self) -> usize {
        self.group.as_ref().map_or(0, |(_, net)| net.sent.load(Ordering::Relaxed))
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

impl Device {
    fn reopen(&mut self, relay: &Arc<Relay>, kind: DeviceKind, name: &str, profile: nori_core::settings::ServerKind) -> Vec<String> {
        self.reopen_with(relay, kind, name, profile, None)
    }

    fn reopen_with(&mut self, relay: &Arc<Relay>, kind: DeviceKind, name: &str, profile: nori_core::settings::ServerKind, discovery: Option<Arc<dyn Discovery>>) -> Vec<String> {
        stop(self);
        let settings = &self.core.session.settings;
        let servers = settings.with_prefs(|p| p.servers.clone()).unwrap();
        let group = servers.iter().find(|s| s.kind == profile).unwrap();
        settings.change(|p| StoredPrefs { active_server_id: group.id.clone(), ..p.clone() });
        let core = Core::new(String::new(), group.id.clone(), queue(settings.clone())).unwrap();
        let kinds = nori_core::providers::Kinds::builtin();
        kinds.set_files(Arc::new(nori_local::Disk::folders()));
        core.use_kinds(kinds);
        core.configure_profile(group.clone()).unwrap();
        for id in &group.members {
            let member = servers.iter().find(|s| &s.id == id).unwrap();
            core.clone().open_source(String::new(), member.clone(), relay.clone(), Default::default()).unwrap();
        }
        self.client = Client::new(core.clone(), relay.clone(), Default::default());
        self.core = core;
        let (tx, rx) = channel();
        self.ops = rx;
        let me = RemoteMe { name: name.into(), kind };
        self.remote = Remote::with_tasks(self.client.clone(), me, Arc::new(Player(Mutex::new(tx), self.shown.casts_stopped.clone())), Arc::new(self.shown.clone()), discovery, Some(self.group.as_ref().unwrap().0.clone()), relay.sim.clone());
        relay.devices.lock().push(Arc::downgrade(&self.remote));
        self.remote.clone().serve(true);
        group.members.clone()
    }
}

/// A square picture beside the music.
fn save_png(path: &std::path::Path, side: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) {
    let pixels: Vec<u8> = (0..side * side).flat_map(|i| pixel(i % side, i / side)).collect();
    let mut encoder = png::Encoder::new(std::fs::File::create(path).unwrap(), side, side);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
}

#[test]
fn paired_files_browse_play_seek_and_stop_at_the_owning_device() {
    use nori_core::cache_policy::{Page, Read as PageRead};
    use nori_core::settings::ServerKind;
    use std::io::{Seek, SeekFrom};
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-local");
    let mut bytes = nori_local::testing::flac(440., &["TITLE=On the computer", "ALBUM=Home", "ARTIST=Test"], None);
    // A seek into the next 256 KiB block must not return the same offset in the previous block.
    bytes.extend((bytes.len()..600_000).map(|i| (i % 251) as u8));
    std::fs::write(dir.join("music.flac"), &bytes).unwrap();
    save_png(&dir.join("cover.png"), 700, |x, y| [x as u8, y as u8, 150]);
    let mut desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.core.session.settings.change(|p| {
        let local = SavedServer { id: "local".into(), name: "Desktop music".into(), kind: ServerKind::Local, folders: vec![dir.display().to_string()], ..Default::default() };
        let group = SavedServer { id: "group".into(), kind: ServerKind::Group, members: vec![p.active_server_id.clone(), local.id.clone()], ..Default::default() };
        StoredPrefs { servers: p.servers.iter().cloned().chain([local, group]).collect(), ..p.clone() }
    });
    desk.group.as_ref().unwrap().0.settings_changed();
    let mut phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let profile = phone.until("desktop library", |_| phone.core.session.settings.with_prefs(|p| p.servers.iter().find(|s| s.kind == ServerKind::Local).cloned()).flatten());
    assert!(profile.folders.is_empty(), "host folder names never leave the computer");
    desk.reopen(&relay, DeviceKind::Desktop, "Desk", ServerKind::Local);
    assert_eq!(desk.sim.run("scan", desk.client.sync_library()).unwrap().songs, 1);
    phone.reopen(&relay, DeviceKind::Phone, "Phone", ServerKind::Local);
    assert!(!phone.core.rules().rescans, "an imported profile never scans this phone");
    phone.until("the computer's door", |r| r.devices().into_iter().find(|d| d.state.as_ref().is_some_and(|s| !s.library.is_empty())));
    desk.until("paired phone", |r| r.devices().into_iter().find(|d| d.id == phone.remote.id()));
    desk.playing(&["unreachable"], 0);
    desk.remote.clone().hand_over(phone.remote.id());
    assert!(desk.ops.try_recv().is_err(), "a relay connection cannot establish a local file route");
    desk.remote.clone().played(Playing::default());
    let read = PageRead::Search { query: "computer".into(), songs: 5, artists: 0, albums: 0 };
    // A phone on cellular sees the owner's catalog but cannot stream over the relay.
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let Page::Found { v } = phone.sim.run("off-network search", phone.client.read_now(read.clone())).unwrap() else { panic!("no catalog") };
    assert_eq!(v.songs[0].title, "On the computer");
    assert!(v.songs[0].path.is_none());
    let url = phone.core.cover_address(v.songs[0].cover_art.clone().unwrap(), 320).unwrap();
    // Lose the first thumbnail response in transit. Only a read may be retried.
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let lost = dropped.clone();
    relay.sync.lose(move |payload| payload.len() > 4096 && !lost.swap(true, Ordering::Relaxed));
    desk.lag();
    let away = phone.sim.run("off-network cover", phone.client.jam_cover(&url)).unwrap();
    assert!(dropped.load(Ordering::Relaxed));
    relay.sync.lose(|_| false);
    desk.group.as_ref().unwrap().1.lag(|_, _| Duration::ZERO);
    assert!(away.len() <= 24 * 1024);
    phone.core.session.register(v.songs.clone());
    assert!(phone.client.file_of(&ItemKey::own(&v.songs[0].id)).unwrap().open().is_err());
    desk.playing(&[&v.songs[0].id], 0);
    desk.remote.clone().hand_over(phone.remote.id());
    assert!(desk.ops.try_recv().is_err(), "catalog reads never establish an audio route");
    desk.remote.clone().played(Playing::default());
    *relay.doors_refuse.lock() = None;
    let Page::Found { v } = phone.sim.run("search", phone.client.read_now(read.clone())).unwrap() else { panic!("no catalog") };
    let song = &v.songs[0];
    assert_eq!(song.title, "On the computer");
    assert!(song.path.is_none());
    let art = song.cover_art.clone().unwrap();
    assert!(!art.contains('/') && !art.contains("cover.png"));
    let url = phone.core.cover_address(art, 320).unwrap();
    let thumbnail = phone.sim.run("paired cover", phone.client.jam_cover(&url)).unwrap();
    assert_eq!(thumbnail, away);
    assert!(thumbnail.len() <= 24 * 1024);
    let mut decoder = zune_jpeg::JpegDecoder::new(zune_core::bytestream::ZCursor::new(&thumbnail));
    decoder.decode().unwrap();
    assert_eq!(decoder.dimensions(), Some((240, 240)));
    phone.core.session.register(v.songs.clone());
    let file = phone.client.file_of(&ItemKey::own(&song.id)).unwrap();
    let mut source = file.open().unwrap();
    assert_eq!(source.byte_len(), Some(bytes.len() as u64));
    let mut buf = [0; 24];
    for at in [0, 262_140, 524_284, 540_000, 64] {
        source.seek(SeekFrom::Start(at as u64)).unwrap();
        source.read_exact(&mut buf).unwrap();
        assert_eq!(&buf[..], &bytes[at..at + 24]);
    }
    assert!(phone.client.file_of(&ItemKey::own(dir.join("music.flac").to_string_lossy())).unwrap().open().is_err());
    // The phone changes networks within the lifetime of a direct route.
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let cell = phone.sim.run("cover after leaving Wi-Fi", phone.client.jam_cover(&url)).unwrap();
    assert_eq!(cell, thumbnail);
    desk.playing(&[&song.id], 0);
    desk.remote.clone().hand_over(phone.remote.id());
    assert!(desk.ops.try_recv().is_err(), "a fallback read invalidates the old audio route");
    desk.remote.clone().played(Playing::default());
    *relay.doors_refuse.lock() = None;
    desk.remote.clone().serve(false);
    assert!(file.open().is_err(), "stopping sharing closes the file route");
    assert!(phone.sim.run("owner stopped sharing", phone.client.jam_cover(&url)).is_none());

    // A guest has no library credentials. It can still see the compressed picture through
    // the encrypted Jam even when it cannot connect to the LAN door.
    let guest = Device::guest(&relay, opened(&desk), "Guest");
    guest.until("admission", |r| r.jam_view()?.queue);
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let Page::Found { v } = guest.sim.run("remote catalog", guest.client.read_now(read)).unwrap() else { panic!("no guest catalog") };
    let address = guest.core.cover_address(v.songs[0].cover_art.clone().unwrap(), 320).unwrap();
    assert_eq!(guest.sim.run("remote cover", guest.client.jam_cover(&address)).unwrap(), thumbnail);
    *relay.doors_refuse.lock() = None;
    desk.remote.clone().jam_close();
    stop(&guest);

    let members = desk.reopen(&relay, DeviceKind::Desktop, "Desk", ServerKind::Group);
    let local = desk.client.in_source(&Some(members[1].clone())).unwrap();
    assert_eq!(desk.sim.run("scan member", local.sync_library()).unwrap().songs, 1);
    let there = phone.reopen(&relay, DeviceKind::Phone, "Phone", ServerKind::Group);
    let member = Some(there[1].clone());
    let read = PageRead::Search { query: "computer".into(), songs: 5, artists: 0, albums: 0 };
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let Page::Found { v } = phone.sim.run("group search", phone.client.clone().read_now_in(member.clone(), read)).unwrap() else { panic!("no catalog") };
    let song = &v.songs[0];
    assert_eq!(song.source, member);
    let url = phone.core.cover_address(song.cover_art.clone().unwrap(), 320).unwrap();
    assert_eq!(phone.sim.run("group cover", phone.client.jam_cover(&url)).unwrap(), thumbnail);
    *relay.doors_refuse.lock() = None;
    let file = phone.client.file_of(&ItemKey { source: member.clone(), id: song.id.clone() }).unwrap();
    assert_eq!(file.open().unwrap().byte_len(), Some(bytes.len() as u64));
    // Now play the same file on the desktop, then take it over from the phone's player.
    let Page::Found { v } = desk.sim.run("owner search", desk.client.clone().read_now_in(Some(members[1].clone()), PageRead::Search {
        query: "computer".into(), songs: 5, artists: 0, albums: 0,
    })).unwrap() else { panic!("no catalog") };
    let track = &v.songs[0];
    assert!(track.path.is_some());
    desk.core.session.register(v.songs.clone());
    desk.core.session.set(vec![ItemKey { id: track.id.clone(), source: track.source.clone() }], Some(0), false, None);
    desk.remote.clone().played(Playing { playing: true, position_ms: 3_000, ..Default::default() });
    phone.remote.clone().watch(true);
    let shown = phone.until("owner playback", |r| r.devices().into_iter().find(|d| d.id == desk.remote.id()).and_then(|d| d.now));
    assert_eq!(shown.source, member);
    let url = phone.core.cover_address(shown.cover_art.unwrap(), 320).unwrap();
    assert_eq!(phone.sim.run("mirrored file artwork", phone.client.jam_cover(&url)).unwrap(), thumbnail);
    phone.remote.clone().pick(Some(desk.remote.id()));
    phone.until("mirrored library", |r| r.active());
    phone.remote.clone().pick(None);
    let Op::Replace { songs, play: true, .. } = phone.told() else { panic!("missing local queue") };
    assert_eq!(songs[0].source, member);
    assert!(songs[0].path.is_none());
    assert!(!songs[0].cover_art.as_deref().unwrap().contains("cover.png"));
    assert!(matches!(desk.told(), Op::Pause));
    relay.close();
}

/// Two computers hold different sources of the same group. With only LAN discovery,
/// the first computer's refusal must never prevent an edit at the second.
#[test]
fn a_playlist_edit_reaches_its_owner_once_with_only_lan_discovery() {
    use nori_core::cache_policy::{Page, Read as PageRead};
    use nori_core::client::Write as Change;
    use nori_core::settings::ServerKind;
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-two-libraries");
    std::fs::write(dir.join("song.flac"), nori_local::testing::flac(440., &["TITLE=One", "ARTIST=Test"], None)).unwrap();
    let mut first = Device::account(&relay, DeviceKind::Desktop, "First");
    let mut desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let mut phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    for (device, id) in [(&first, "studio"), (&desk, "desk")] {
        device.core.session.settings.change(|p| {
            let local = SavedServer { id: id.into(), name: id.into(), kind: ServerKind::Local, folders: vec![dir.display().to_string()], ..Default::default() };
            StoredPrefs { servers: p.servers.iter().cloned().chain([local]).collect(), ..p.clone() }
        });
        device.group.as_ref().unwrap().0.settings_changed();
    }
    let members = first.until("both files profiles", |_| first.core.session.settings.with_prefs(|p| {
        // Either computer can win the profile order. Put the playlist owner second
        // in this group regardless of where it appears in the profile list.
        let local = |name: &str| p.servers.iter().find(|s| s.kind == ServerKind::Local && s.name == name).map(|s| s.id.clone());
        Some(vec![local("studio")?, local("desk")?])
    }).flatten());
    first.core.session.settings.change(|p| {
        let group = SavedServer { id: "group".into(), kind: ServerKind::Group, members: members.clone(), ..Default::default() };
        StoredPrefs { servers: p.servers.iter().cloned().chain([group]).collect(), ..p.clone() }
    });
    first.group.as_ref().unwrap().0.settings_changed();
    for d in [&desk, &phone] {
        d.until("group and both profiles", |_| d.core.session.settings.with_prefs(|p| {
            p.servers.iter().any(|g| g.is_group() && g.members.len() == 2 && g.members.iter().all(|m| p.servers.iter().any(|s| s.id == *m)))
        }).filter(|&b| b));
    }
    let other = Arc::new(Announced::default());
    let owner = Arc::new(Announced::default());
    first.reopen_with(&relay, DeviceKind::Desktop, "First", ServerKind::Group, Some(other.clone()));
    let here = desk.reopen_with(&relay, DeviceKind::Desktop, "Desk", ServerKind::Group, Some(owner.clone()));
    let there = phone.reopen(&relay, DeviceKind::Phone, "Phone", ServerKind::Group);
    let held = desk.client.in_source(&Some(here[1].clone())).unwrap();
    assert_eq!(desk.sim.run("scan", held.sync_library()).unwrap().songs, 1);
    relay.offline(&[&first, &desk, &phone]);
    phone.remote.clone().watch(true);
    for (announced, device) in [(&other, &first), (&owner, &desk)] {
        let door = announced.0.lock().clone().unwrap();
        phone.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
        phone.until("library on the LAN", |r| r.devices().into_iter().find(|d| d.id == device.remote.id() && d.state.as_ref().is_some_and(|s| !s.library.is_empty())));
    }
    let read = phone.client.in_source(&Some(there[1].clone())).unwrap();
    let Page::Found { v } = phone.sim.run("browse the second library", read.read_now(PageRead::Search { query: "One".into(), songs: 5, artists: 0, albums: 0 })).unwrap() else { panic!("no catalog") };
    let id = v.songs[0].id.clone();
    relay.retry_library_post.store(true, Ordering::Relaxed);
    phone.sim.run("make a playlist", read.write(Change::CreatePlaylist { name: "One".into(), song_ids: vec![id.clone()] })).unwrap();
    let lists = || {
        let Page::Playlists { v } = desk.sim.run("at the owner", held.read_now(PageRead::PlaylistList)).unwrap() else { panic!("no playlists") };
        v
    };
    let owned = lists();
    assert_eq!(owned.len(), 1);
    relay.retry_library_post.store(true, Ordering::Relaxed);
    phone.sim.run("add the song again", read.write(Change::AddToPlaylist { id: owned[0].id.clone(), song_ids: vec![id] })).unwrap();
    assert_eq!(lists()[0].song_count, Some(2));
    relay.close();
}

#[test]
fn a_paired_library_rechecks_the_playlist_after_losing_an_add_reply() {
    use nori_core::cache_policy::{Page, Read as PageRead};
    use nori_core::sources::PlaylistChange;
    let (relay, desk, phone, _dir) = paired_lists();
    *relay.doors_refuse.lock() = None;
    phone.until("the computer's door", |r| r.devices().into_iter().find(|d| d.state.as_ref().is_some_and(|s| !s.library.is_empty())));
    let Page::Found { v } = phone.sim.run("songs", phone.client.read_now(PageRead::Search { query: "test".into(), songs: 10, albums: 0, artists: 0 })).unwrap() else { panic!("no songs") };
    let (first, second) = (&v.songs[0], &v.songs[1]);
    desk.sim.run("make a list", desk.client.clone().playlist_create("Road".into(), vec![first.clone()])).unwrap();
    let open = |read| {
        let mut last = None;
        phone.sim.run("open on the phone", phone.client.read_each(read, |page| last = Some(page))).unwrap();
        last.unwrap()
    };
    let list = || {
        let Page::Playlists { v } = open(PageRead::PlaylistList) else { panic!("no lists") };
        v[0].clone()
    };
    let road = list();
    let detail = PageRead::PlaylistById { id: road.id.clone() };
    assert_eq!(road.song_count, Some(1));
    assert!(matches!(open(detail.clone()), Page::PlaylistPage { v } if v.songs.len() == 1));

    relay.lose_library_reply.store(true, Ordering::Relaxed);
    let add = PlaylistChange::Add { songs: vec![second.clone()] };
    let result = phone.sim.run("add without a reply", phone.client.clone().playlist_change(road, add));
    assert!(matches!(result, Err(nori_core::transport::NetError::LibraryUnconfirmed)));
    let Page::PlaylistPage { v } = desk.sim.run("at the owner", desk.client.read_now(detail.clone())).unwrap() else { panic!("no playlist") };
    assert_eq!(v.songs.len(), 2, "the owner applied the add exactly once");
    let Page::PlaylistPage { v } = open(detail) else { panic!("no playlist") };
    assert_eq!(v.songs.iter().map(|s| &s.id).collect::<Vec<_>>(), [&first.id, &second.id]);
    assert_eq!(list().song_count, Some(2));
    relay.close();
}

/// A position in an open playlist can refer to a different song after an edit on the owner.
#[test]
fn a_paired_library_edits_only_the_playlist_order_the_reader_saw() {
    use nori_core::cache_policy::{Page, Read as PageRead};
    use nori_core::client::Write as Change;
    use nori_core::menus::PlaylistEdit;
    use nori_core::sources::{PlaylistChange, PlaylistChanged};
    let (relay, desk, phone, _dir) = paired_lists();
    let Page::Found { v } = phone.sim.run("songs", phone.client.read_now(PageRead::Search { query: "test".into(), songs: 10, albums: 0, artists: 0 })).unwrap() else { panic!("no songs") };
    let id = |title: &str| v.songs.iter().find(|s| s.title == title).unwrap().id.clone();
    let before = vec![id("One"), id("Two"), id("Two"), id("Three")];
    desk.sim.run("make a list", desk.client.write(Change::CreatePlaylist { name: "Road".into(), song_ids: before.clone() })).unwrap();
    let Page::Playlists { v: lists } = phone.sim.run("the playlist", phone.client.read_now(PageRead::PlaylistList)).unwrap() else { panic!("no lists") };
    let list = &lists[0];
    let order = |d: &Device| {
        let mut last = None;
        let at = nori_core::sources::playlist_at(list);
        d.sim.run("reopen the playlist", d.client.clone().read_each_playlist(list.id.clone(), at, |page| {
            if let Page::PlaylistPage { v } = page { last = Some(v); }
        })).unwrap();
        let v = last.unwrap();
        assert_eq!(v.playlist.song_count, Some(v.songs.len() as u32));
        assert_eq!(v.playlist.duration, v.songs.iter().map(|s| s.duration).sum::<u32>());
        v.songs.into_iter().map(|s| s.id).collect::<Vec<_>>()
    };
    let change = |edit| phone.sim.run("edit the shown list", phone.client.clone().playlist_change(list.clone(), edit));
    let remove = |songs| PlaylistChange::Edit { songs, index: 2, edit: PlaylistEdit::Remove };
    let drag = |songs| PlaylistChange::Move { songs, from: 1, to: 2 };
    let shown = order(&phone);
    assert_eq!(shown, before);
    desk.sim.run("take out One on the owner", desk.client.write(Change::RemoveFromPlaylist { id: list.id.clone(), index: 0 })).unwrap();

    // Removing the second Two by its old position would now remove Three. Replacing the list
    // to move a row would restore One. Check the relay and a local door.
    let last = change(remove(shown.clone()));
    assert_eq!(order(&desk), before[1..], "a stale removal deleted the wrong song");
    assert!(matches!(last, Err(nori_core::transport::NetError::PlaylistChanged)));
    *relay.doors_refuse.lock() = None;
    let last = change(drag(shown));
    assert_eq!(order(&desk), before[1..], "a stale reorder undid the owner's edit");
    assert!(matches!(last, Err(nori_core::transport::NetError::PlaylistChanged)));

    let fresh = order(&phone);
    assert!(matches!(change(drag(fresh)), Ok(PlaylistChanged::Done { .. })));
    assert_eq!(order(&desk), [id("Two"), id("Three"), id("Two")]);
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    assert!(matches!(change(remove(order(&phone))), Ok(PlaylistChanged::Done { .. })));
    assert_eq!(order(&desk), [id("Two"), id("Three")]);
    assert_eq!(order(&phone), order(&desk));
    relay.close();
}

/// A phone with its computer's local library open. Reach the computer over the relay first.
fn paired_lists() -> (Arc<Relay>, Device, Device, nori_testdir::TempDir) {
    use nori_core::browse::LibrarySection;
    use nori_core::settings::ServerKind;
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-local-lists");
    save_png(&dir.join("cover.png"), 32, |_, _| [0; 3]);
    for (n, title) in ["One", "Two", "Three"].into_iter().enumerate() {
        let bytes = nori_local::testing::flac(220. * (n + 1) as f64, &[&format!("TITLE={title}"), "ALBUM=Home", "ARTIST=Test"], None);
        std::fs::write(dir.join(format!("{n}.flac")), bytes).unwrap();
    }
    let mut desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.core.session.settings.change(|p| {
        let local = SavedServer { id: "local".into(), name: "Desktop music".into(), kind: ServerKind::Local, folders: vec![dir.display().to_string()], ..Default::default() };
        StoredPrefs { servers: p.servers.iter().cloned().chain([local]).collect(), ..p.clone() }
    });
    desk.group.as_ref().unwrap().0.settings_changed();
    let mut phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    phone.until("desktop library", |_| phone.core.session.settings.with_prefs(|p| p.servers.iter().any(|s| s.kind == ServerKind::Local)).filter(|&b| b));
    desk.reopen(&relay, DeviceKind::Desktop, "Desk", ServerKind::Local);
    assert_eq!(desk.sim.run("scan", desk.client.sync_library()).unwrap().songs, 3);
    phone.reopen(&relay, DeviceKind::Phone, "Phone", ServerKind::Local);
    let rules = phone.core.rules();
    assert!(rules.stars && rules.playlists, "a paired library takes likes and playlist changes");
    assert!(rules.sections.contains(&LibrarySection::Favourites) && rules.sections.contains(&LibrarySection::Playlists));
    assert!(!rules.rescans);
    desk.until("paired phone", |r| r.devices().into_iter().find(|d| d.id == phone.remote.id()));
    phone.until("the computer's catalog", |r| r.devices().into_iter().find(|d| d.id == desk.remote.id()));

    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    (relay, desk, phone, dir)
}

/// The test plugin, installed under `dir`.
fn test_plugin(dir: &nori_testdir::TempDir) -> Arc<nori_core::providers::Kinds> {
    struct Quiet;
    impl nori_plugins::Side for Quiet {
        fn stored(&self, _: &str) -> Option<nori_plugins::Value> { None }
        fn effective(&self, _: &str) -> Option<nori_plugins::Value> { None }
        fn laid(&self, _: &str) {}
        fn status(&self, _: &str, _: &str, _: &str, _: &[String]) {}
        fn shown(&self, _: &str, _: &str, _: bool, _: bool) {}
        fn notice(&self, _: &str, _: bool, _: &str, _: &[String]) {}
        fn control(&self, _: nori_plugins::Control) {}
    }
    let plugins = nori_plugins::Plugins::open(dir.path().to_path_buf(), Arc::new(Quiet));
    plugins.install(&nori_plugins::testing::fixture("")).unwrap();
    plugins.turn(nori_plugins::testing::FIXTURE.into(), true);
    nori_core::providers::Kinds::with_plugins(plugins)
}

/// Two devices signed in to one account of a plugin before they were paired: its two profiles become one
/// on both, though neither has it open.
#[test]
fn an_account_both_devices_had_is_one_profile_once_paired() {
    let relay = Relay::new();
    let plugin = || nori_core::settings::ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() };
    let dir = nori_testdir::TempDir::new("remote-account");
    let kinds = test_plugin(&dir);
    let had = |id: &str| SavedServer { id: id.into(), name: "signed in".into(), kind: plugin(), ..Default::default() };
    let (changed, changes) = channel();
    let device = |kind: DeviceKind, name: &str, id: &str| {
        let settings = nori_core::settings_store::Settings::new();
        let dir = nori_testdir::TempDir::new("remote-account-device");
        let prefs = settings.open(&dir.path().join("app.db").to_string_lossy()).unwrap();
        let home = profile_of(&ann());
        settings.put(StoredPrefs { active_server_id: home.id.clone(), servers: vec![home, had(id)], sync: true, remote_control: false, ..prefs });
        let changed = changed.clone();
        settings.watch(Some(Arc::new(move |_, _| { let _ = changed.send(()); })));
        let device = Device::with(&relay, ann(), kind, name, None, queue(settings));
        device.core.use_kinds(kinds.clone());
        device.client.clone().identify_synced_accounts(device.group.as_ref().unwrap().0.clone());
        (device, dir)
    };
    let (desk, _desk_dir) = device(DeviceKind::Desktop, "Desk", "on-desk");
    let (phone, _phone_dir) = device(DeviceKind::Phone, "Phone", "on-phone");
    let accounts = |d: &Device| d.core.session.settings.with_prefs(|p| p.servers.iter().filter(|s| s.kind == plugin()).map(|s| s.id.clone()).collect::<Vec<_>>()).unwrap();
    // The plugin answers on its own thread. Wait for the saved profiles to change without
    // advancing the simulated clock past the provider's deadline.
    let started = std::time::Instant::now();
    relay.sim.settle();
    while accounts(&desk) != ["on-desk"] || accounts(&phone) != ["on-phone"] {
        changes.recv_timeout(nori_testdir::STUCK.saturating_sub(started.elapsed()))
            .unwrap_or_else(|_| panic!("still {:?} and {:?}", accounts(&desk), accounts(&phone)));
        relay.sim.settle();
    }
    let shared = |d: &Device, id: &str| {
        let sync = &d.group.as_ref().unwrap().0;
        assert!(sync.unnamed_accounts().is_empty());
        sync.remote_sources(id, std::iter::once(id.to_string())).pop().expect("profile synced").1
    };
    assert_eq!(shared(&desk, "on-desk"), shared(&phone, "on-phone"));
    relay.close();
}

/// A jam is listed on the account's other devices while it runs, whatever profile they have open, and joined
/// from there.
#[test]
fn a_jam_is_listed_on_the_other_paired_devices_while_it_runs() {
    let relay = Relay::new();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let listed = |d: &Device| d.group.as_ref().unwrap().0.nearby_jams();
    let link = opened(&desk);
    let jam = phone.until("the computer's jam", |_| listed(&phone).pop());
    assert_eq!(jam.link, link);
    assert!(listed(&desk).is_empty(), "its own is no jam to join");
    // One that comes later hears of it too, before it has any profile open for remote control.
    let late = Device::account(&relay, DeviceKind::Terminal, "Terminal");
    late.until("the computer's jam", |_| listed(&late).pop());
    let guest = Device::guest(&relay, jam.link, "Phone");
    guest.until("in the jam", |r| r.jam_view()?.queue);
    desk.remote.clone().jam_close();
    phone.until("the jam over", |_| listed(&phone).is_empty().then_some(()));
    late.until("the jam over", |_| listed(&late).is_empty().then_some(()));
    relay.close();
}

/// The computer's files are browsed, changed and streamed while it has another profile open, on their own or
/// as a member of a group, and it plays them once the listener picks it.
#[test]
fn a_computers_files_are_served_while_it_has_another_profile_open() {
    use nori_core::cache_policy::{Page, Read as PageRead};
    use nori_core::settings::ServerKind;
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-shelf");
    let bytes = nori_local::testing::flac(440., &["TITLE=On the computer", "ALBUM=Home", "ARTIST=Test"], None);
    std::fs::write(dir.join("music.flac"), &bytes).unwrap();
    let mut desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.core.session.settings.change(|p| {
        let local = SavedServer { id: "local".into(), name: "Desktop music".into(), kind: ServerKind::Local, folders: vec![dir.display().to_string()], ..Default::default() };
        let group = SavedServer { id: "group".into(), kind: ServerKind::Group, members: vec![p.active_server_id.clone(), local.id.clone()], ..Default::default() };
        StoredPrefs { servers: p.servers.iter().cloned().chain([local, group]).collect(), ..p.clone() }
    });
    desk.group.as_ref().unwrap().0.settings_changed();
    let mut phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    phone.until("the computer's profiles", |_| phone.core.session.settings.with_prefs(|p| p.servers.iter().any(|s| s.is_group() && s.members.len() == 2)).filter(|&b| b));
    let reads = PageRead::Search { query: "computer".into(), songs: 5, artists: 0, albums: 0 };
    let kinds = nori_core::providers::Kinds::builtin();
    kinds.set_files(Arc::new(nori_local::Disk::folders()));
    desk.core.use_kinds(kinds);

    // The phone waits on their page until nori opens on the computer, and is told so to read it.
    phone.reopen(&relay, DeviceKind::Phone, "Phone", ServerKind::Local);
    phone.sim.pass(Duration::from_secs(5));
    assert_eq!(phone.core.library_waits(), Some(nori_core::providers::LibraryWait::Owner));
    let told = phone.shown.changes.load(Ordering::Relaxed);
    desk.remote.clone().serve(true);
    phone.until("the computer's library", |_| phone.core.library_waits().is_none().then_some(()));
    assert!(phone.shown.changes.load(Ordering::Relaxed) > told);
    // The opposite order also has to work. Joining the room must not erase the owner's announcement.
    phone.reopen(&relay, DeviceKind::Phone, "Phone", ServerKind::Local);
    phone.until("the library already being shared", |_| phone.core.library_waits().is_none().then_some(()));
    // Off the network first: through the relay, before its files were ever looked through there.
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let Page::Found { v } = phone.sim.run("search over the relay", phone.client.read_now(reads.clone())).unwrap() else { panic!("no catalog") };
    let song = v.songs[0].clone();
    assert_eq!(song.title, "On the computer");
    phone.core.session.register(v.songs.clone());
    let file = phone.client.file_of(&ItemKey::own(&song.id)).unwrap();
    assert!(file.open().is_err(), "its sound never goes through the relay");
    phone.sim.run("a favorite", phone.client.star(Starrable::Song, song.id.clone(), true, Arc::new(NoMarks))).unwrap();
    *relay.doors_refuse.lock() = None;
    assert_eq!(file.open().unwrap().byte_len(), Some(bytes.len() as u64), "on one network it streams");
    let there = phone.until("the computer listed", |r| r.devices().into_iter().find(|d| d.id == desk.remote.id()));
    assert!(there.elsewhere, "it still has its own profile open");

    // Away from its network the computer still plays its own file.
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    phone.playing(&[&song.id], 0);
    phone.remote.clone().hand_over(desk.remote.id());
    desk.reopen(&relay, DeviceKind::Desktop, "Desk", ServerKind::Local);
    let Op::Replace { songs, .. } = desk.told() else { panic!("the queue did not come") };
    assert_eq!(songs[0].id, song.id);
    // This rig opens each profile on a database of its own.
    desk.sim.run("scan", desk.client.sync_library()).unwrap();

    // Read as soon as the group opens. The read itself waits for the member's new announcement.
    let members = phone.reopen(&relay, DeviceKind::Phone, "Phone", ServerKind::Group);
    let member = Some(members[1].clone());
    let Page::Found { v } = phone.sim.run("search the member", phone.client.clone().read_now_in(member.clone(), reads.clone())).unwrap() else { panic!("no catalog") };
    assert_eq!(v.songs[0].title, "On the computer");
    desk.remote.clone().serve(false);
    phone.sim.pass(Duration::from_secs(1));
    let page = PageRead::AlbumById { id: v.songs[0].album_id.clone().unwrap() };
    let stopped = phone.sim.run("a page once it stopped sharing", phone.client.clone().read_now_in(member, page));
    assert!(matches!(stopped, Err(nori_core::transport::NetError::Api { code: 0, ref reason }) if reason == "this profile has no connected device sharing this library"), "{stopped:?}");
    relay.close();
}

#[test]
fn unpairing_retires_a_library_already_found_on_the_lan() {
    let (relay, mut desk, phone, _dir) = paired_lists();
    let owner = Arc::new(Announced::default());
    *relay.doors_refuse.lock() = None;
    desk.reopen_with(&relay, DeviceKind::Desktop, "Desk", nori_core::settings::ServerKind::Local, Some(owner.clone()));
    let door = owner.0.lock().clone().unwrap();
    phone.remote.clone().watch(true);
    phone.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    phone.until("library on the LAN", |r| r.devices().into_iter().find(|d| d.nearby && d.state.as_ref().is_some_and(|s| !s.library.is_empty())));
    assert!(phone.core.library_waits().is_none());
    // No mDNS goodbye or further poll is needed to stop using this route.
    phone.remote.clone().watch(false);
    let desk_group = &desk.group.as_ref().unwrap().0;
    let phone_group = &phone.group.as_ref().unwrap().0;
    let target = desk_group.devices().into_iter().find(|d| d.name == "Phone").unwrap();
    assert!(desk_group.remove_device(target.device));
    phone.until("unpaired", |_| phone_group.unpaired_by());
    phone.until("the device sharing the library is no longer available", |_| (phone.core.library_waits() == Some(LibraryWait::Owner)).then_some(()));
    assert!(phone.remote.devices().is_empty(), "the old computer is no longer a playback target");
    let press = phone.sim.run("late favorite", phone.client.star(Starrable::Song, "local-1".into(), true, Arc::new(NoMarks)));
    assert!(matches!(press, Err(nori_core::transport::NetError::LibraryUnconfirmed)));
    assert!(!phone.core.starred(Starrable::Song, "local-1", false));
    relay.close();
}

#[test]
fn paired_files_keep_profile_and_device_settings_and_follow_the_owner() {
    use nori_core::settings_pages::SettingsPart;
    let (relay, desk, phone, _dir) = paired_lists();
    let parts = phone.core.rules().settings;
    assert!(parts.contains(&SettingsPart::ServerOptions), "the profile must still be editable");
    assert!(parts.contains(&SettingsPart::Devices), "the reader can pair and turn remote control on");
    assert!(parts.contains(&SettingsPart::Library), "the reader keeps its library preferences");
    assert!(!phone.core.rules().indexed, "only the owner can rescan");
    assert_eq!(desk.remote.jam_start(), nori_core::remote::JamStart::Offered, "the owner can send the local files");
    assert_eq!(phone.remote.jam_start(), nori_core::remote::JamStart::Unsupported, "a paired reader cannot re-share the owner’s files");
    assert!(phone.core.library_waits().is_none());
    desk.remote.clone().serve(false);
    phone.until("library unavailable", |_| (phone.core.library_waits() == Some(LibraryWait::Owner)).then_some(()));
    assert!(desk.core.library_waits().is_none(), "the original needs no other device");
    desk.remote.clone().serve(true);
    phone.until("library available again", |_| phone.core.library_waits().is_none().then_some(()));
    relay.close();
}

/// The owner can edit files while away. The next visit can paint the kept page but must
/// check it again, including when the normal two-minute window has not run out.
#[test]
fn a_paired_library_checks_the_shown_pages_again_when_its_owner_returns() {
    use nori_core::cache_policy::{Page, Read as PageRead};
    use nori_core::client::Write as Change;
    let (relay, desk, phone, _dir) = paired_lists();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sent = seen.clone();
    relay.sync.lose(move |payload| { sent.lock().push(payload.len()); false });
    let count = |read| {
        let mut count = None;
        phone.sim.run("show the page", phone.client.read_each(read, |page| {
            count = Some(match page {
                Page::StarredPage { v } => v.songs.len(),
                Page::Playlists { v } => v.len(),
                _ => panic!("wrong page"),
            });
        })).unwrap();
        count.unwrap()
    };
    let both = || [count(PageRead::StarredItems), count(PageRead::PlaylistList)];
    assert_eq!(both(), [0, 0]);
    seen.lock().clear();
    assert_eq!(both(), [0, 0]);
    assert!(seen.lock().is_empty(), "a second look uses the kept pages");
    desk.remote.clone().serve(false);
    phone.until("library unavailable", |_| (phone.core.library_waits() == Some(LibraryWait::Owner)).then_some(()));
    let Page::Found { v } = desk.sim.run("song", desk.client.read_now(PageRead::Search { query: "test".into(), songs: 1, albums: 0, artists: 0 })).unwrap() else { panic!("no song") };
    let id = v.songs[0].id.clone();
    desk.sim.run("like at home", desk.client.star(Starrable::Song, id.clone(), true, Arc::new(NoMarks))).unwrap();
    desk.sim.run("playlist at home", desk.client.write(Change::CreatePlaylist { name: "Away".into(), song_ids: vec![id.clone()] })).unwrap();
    desk.remote.clone().serve(true);
    phone.until("library available again", |_| phone.core.library_waits().is_none().then_some(()));
    assert_eq!(both(), [1, 1], "the owner edited both while away");
    seen.lock().clear();
    assert_eq!(both(), [1, 1]);
    assert!(seen.lock().is_empty());

    // The owner restores a mark we removed here. The fetched records are identical to the
    // last ones fetched, but the page shown in the meantime had the local press over it.
    phone.sim.run("remove here", phone.client.star(Starrable::Song, id.clone(), false, Arc::new(NoMarks))).unwrap();
    assert_eq!(count(PageRead::StarredItems), 0);
    desk.remote.clone().serve(false);
    phone.until("library unavailable again", |_| (phone.core.library_waits() == Some(LibraryWait::Owner)).then_some(()));
    desk.sim.run("restore at home", desk.client.star(Starrable::Song, id, true, Arc::new(NoMarks))).unwrap();
    desk.remote.clone().serve(true);
    phone.until("owner back", |_| phone.core.library_waits().is_none().then_some(()));
    assert_eq!(count(PageRead::StarredItems), 1, "the current screen gets the restored favorite");
    relay.close();
}

#[test]
fn a_paired_library_keeps_large_local_edits_off_the_relay() {
    use nori_core::cache_policy::{Page, Read as PageRead};
    use nori_core::client::Write as Change;
    let (relay, desk, phone, _dir) = paired_lists();
    let songs = (10..5010).map(|i| Song {
        id: format!("local-{i}"), title: format!("Song {i}"), ..Default::default()
    }).collect::<Vec<_>>();
    nori_core::db::index(&mut desk.core.session.db.get().unwrap().lock(), &[], &[], &songs).unwrap();
    *relay.doors_refuse.lock() = None;
    phone.until("the owner's door", |r| r.devices().into_iter().find(|d| d.state.as_ref().is_some_and(|s| !s.library.is_empty())));
    let billed = phone.billed() + desk.billed();
    let measure = |action| {
        let posts = std::mem::take(&mut *relay.library_posts.lock());
        let frames = phone.billed() + desk.billed() - billed;
        println!("LAN {action}: {posts:?} bytes, {frames} relay frames so far");
        posts
    };
    relay.library_posts.lock().clear();
    let ids = |n| songs.iter().take(n).map(|s| s.id.clone()).collect::<Vec<_>>();
    phone.sim.run("start a list", phone.client.write(Change::CreatePlaylist { name: "Set".to_string(), song_ids: ids(1) })).unwrap();
    let one = measure("create with one song");
    let Page::Playlists { v } = desk.sim.run("set list", desk.client.read_now(PageRead::PlaylistList)).unwrap() else { panic!("no playlists") };
    let id = v[0].id.clone();
    let append = |n| phone.sim.run("append", phone.client.write(Change::AddToPlaylist { id: id.clone(), song_ids: ids(n) }));
    append(50).unwrap();
    let fifty = measure("append 50 songs");
    append(1000).unwrap();
    let thousand = measure("append 1000 songs");
    relay.retry_library_post.store(true, Ordering::Relaxed);
    append(5000).unwrap();
    let five = measure("append 5000 songs");
    let Page::PlaylistPage { v } = desk.sim.run("check order", desk.client.read_now(PageRead::PlaylistById { id })).unwrap() else { panic!("no playlist") };
    assert!(v.songs.iter().map(|s| &s.id).eq(ids(1).iter().chain(ids(50).iter()).chain(ids(1000).iter()).chain(ids(5000).iter())));
    assert_eq!(phone.billed() + desk.billed(), billed, "all four writes belong on the local network");
    assert!(matches!(one.as_slice(), [n] if *n < 175));
    assert!(matches!(fifty.as_slice(), [n] if *n < 500));
    assert!(matches!(thousand.as_slice(), [n] if *n < 6000));
    assert!(matches!(five.as_slice(), [n] if *n < 30000));
    relay.close();
}

/// A library of local files another device of the group reads keeps its favorites and playlists on the
/// device that holds the files: a paired device reads them there and changes them there, through the group
/// room or that device's door. A jam guest reads none of them.
#[test]
fn a_paired_library_keeps_its_favorites_and_playlists_on_its_own_device() {
    use nori_core::browse::LibrarySection;
    use nori_core::cache_policy::{Page, Read as PageRead};
    use nori_core::client::Write as Change;
    let (relay, desk, phone, _dir) = paired_lists();
    let Page::Found { v: found } = phone.sim.run("songs", phone.client.read_now(PageRead::Search { query: "test".into(), songs: 10, albums: 0, artists: 0 })).unwrap() else { panic!("no songs") };
    let songs = found.songs;
    let id = |title: &str| songs.iter().find(|s| s.title == title).unwrap().id.clone();
    assert!(songs.iter().all(|s| !s.starred));
    // The owner still has the old record while the phone's write is waiting for its task.
    let press = phone.client.clone().prepare_star(None, Starrable::Song, id("One"), true, Arc::new(NoMarks)).unwrap();
    for read in [PageRead::StarredItems, PageRead::Search { query: "test".into(), songs: 10, albums: 0, artists: 0 }] {
        phone.sim.run("owner before dispatch", phone.client.read_now(read)).unwrap();
        assert!(phone.core.starred(Starrable::Song, &id("One"), false));
    }
    let sent = Arc::new(Mutex::new(Vec::new()));
    let seen = sent.clone();
    relay.sync.lose(move |payload| {
        seen.lock().push(payload.len());
        false
    });
    phone.sim.run("a like", press.send()).unwrap();
    assert!(phone.core.starred(Starrable::Song, &id("One"), false));
    let like = std::mem::take(&mut *sent.lock());
    let titles = |page: Page| match page {
        Page::StarredPage { v } => v.songs.iter().map(|s| (s.title.clone(), s.starred)).collect::<Vec<_>>(),
        Page::Playlists { v } => v.iter().map(|p| (p.name.clone(), p.song_count.unwrap_or(0) > 0)).collect(),
        Page::PlaylistPage { v } => v.songs.iter().map(|s| (s.title.clone(), s.starred)).collect(),
        page => panic!("not a list: {page:?}"),
    };
    assert_eq!(titles(desk.sim.run("the computer's favorites", desk.client.read_now(PageRead::StarredItems)).unwrap()), [("One".to_string(), true)]);
    assert_eq!(titles(phone.sim.run("the phone's view of them", phone.client.read_now(PageRead::StarredItems)).unwrap()), [("One".to_string(), true)]);
    phone.sim.run("a new playlist", phone.client.write(Change::CreatePlaylist { name: "Road".into(), song_ids: vec![id("Two"), id("Three")] })).unwrap();
    let Page::Playlists { v: lists } = phone.sim.run("its playlists", phone.client.read_now(PageRead::PlaylistList)).unwrap() else { panic!("no playlists") };
    assert_eq!(lists.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Road"]);
    let road = lists[0].id.clone();
    let cover = lists[0].cover_art.clone();
    let Page::Playlists { v: there } = desk.sim.run("the computer's playlists", desk.client.read_now(PageRead::PlaylistList)).unwrap() else { panic!("no playlists") };
    assert_eq!((there.len(), there[0].id.as_str(), there[0].song_count), (1, road.as_str(), Some(2)));

    // On one network: through the computer's door.
    *relay.doors_refuse.lock() = None;
    phone.until("the computer's door", |r| r.devices().into_iter().find(|d| d.state.as_ref().is_some_and(|s| !s.library.is_empty())));
    sent.lock().clear();
    // The platform can retry the same POST internally before reporting back to the core.
    relay.retry_library_post.store(true, Ordering::Relaxed);
    phone.sim.run("a song added", phone.client.write(Change::AddToPlaylist { id: road.clone(), song_ids: vec![id("One")] })).unwrap();
    assert!(sent.lock().is_empty(), "a change through the door costs the sync server nothing");
    let songs_in = |d: &Device| titles(d.sim.run("the playlist", d.client.read_now(PageRead::PlaylistById { id: road.clone() })).unwrap());
    assert_eq!(songs_in(&desk), [("Two".into(), false), ("Three".into(), false), ("One".into(), true)]);
    assert_eq!(songs_in(&phone), songs_in(&desk), "the phone sees what the computer holds, favorites marked");
    // A song the computer does not hold is refused, and changes nothing.
    assert!(phone.sim.run("a song from elsewhere", phone.client.write(Change::AddToPlaylist { id: road.clone(), song_ids: vec!["local-999".into()] })).is_err());
    assert_eq!(songs_in(&desk).len(), 3);
    phone.sim.run("an unlike", phone.client.star(Starrable::Song, id("One"), false, Arc::new(NoMarks))).unwrap();
    assert!(titles(desk.sim.run("no favorites", desk.client.read_now(PageRead::StarredItems)).unwrap()).is_empty());
    relay.sync.lose(|_| false);

    println!("a like over the relay, sealed request and answer: {like:?}");
    assert!(like.len() == 2 && like.iter().all(|&b| b <= 200));

    // A jam guest reads the computer's library, but not its favorites or playlists.
    let guest = Device::guest(&relay, opened(&desk), "Guest");
    guest.until("admission", |r| r.jam_view()?.queue);
    assert!(!guest.core.rules().sections.contains(&LibrarySection::Favourites));
    assert!(guest.sim.run("a guest's like", guest.client.star(Starrable::Song, id("Two"), true, Arc::new(NoMarks))).is_err());
    let search = PageRead::Search { query: "Road".into(), songs: 10, albums: 0, artists: 0 };
    let Page::Found { v } = guest.sim.run("guest search", guest.client.read_now(search)).unwrap() else { panic!("no results") };
    assert!(v.playlists.is_empty(), "a guest's search exposed a private playlist");
    assert!(guest.sim.run("a known private list", guest.client.read_now(PageRead::PlaylistById { id: road.clone() })).is_err());
    desk.remote.clone().jam_close();
    stop(&guest);

    // Removing song zero a second time would take the next song as well.
    relay.lose_library_reply.store(true, Ordering::Relaxed);
    let remove = phone.sim.run("remove without a reply", phone.client.write(Change::RemoveFromPlaylist { id: road.clone(), index: 0 }));
    assert_eq!(songs_in(&desk), [("Three".into(), false), ("One".into(), false)]);
    assert!(remove.is_err(), "the phone has no confirmation of the change");

    // A batch larger than the old door limit still takes one direct trip, including repeated songs.
    let before = phone.billed();
    phone.sim.run("add a large batch", phone.client.write(Change::AddToPlaylist { id: road.clone(), song_ids: vec![id("Three"); 1500] })).unwrap();
    assert_eq!(phone.billed(), before);
    assert_eq!(songs_in(&desk).len(), 1502);

    // A later change on the computer is reflected in the next fresh read, even after the phone
    // pressed the opposite heart earlier in this session.
    desk.sim.run("like again on the computer", desk.client.star(Starrable::Song, id("One"), true, Arc::new(NoMarks))).unwrap();
    assert_eq!(titles(phone.sim.run("reread favorites", phone.client.read_now(PageRead::StarredItems)).unwrap()), [("One".to_string(), true)]);
    desk.sim.run("unlike on the computer", desk.client.star(Starrable::Song, id("One"), false, Arc::new(NoMarks))).unwrap();
    let Page::OneSong { v: Some(one) } = phone.sim.run("reread the song", phone.client.read_now(PageRead::SongById { id: id("One") })).unwrap() else { panic!("no song") };
    assert!(!one.starred, "an older favorites list must not hide a change on the computer");
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    for (name, song) in [("Out", "One"), ("Back", "Two")] {
        desk.sim.run("another playlist", desk.client.write(Change::CreatePlaylist { name: name.into(), song_ids: vec![id(song)] })).unwrap();
    }
    let before = phone.billed() + desk.billed();
    let choices = phone.sim.run("pick a playlist", phone.client.clone().playlist_choices(songs.clone())).unwrap();
    let picker = phone.billed() + desk.billed() - before;
    let held = choices.iter().find(|p| p.playlist.id == road).unwrap().holds;
    let before = phone.billed() + desk.billed();
    let large = phone.sim.run("large list away from home", phone.client.read_now(PageRead::PlaylistById { id: road.clone() }));
    let read = phone.billed() + desk.billed() - before;
    let len = large.as_ref().map(|p| match p { Page::PlaylistPage { v } => v.songs.len(), _ => 0 });
    println!("picker {picker} frames, {} lists, {held} held, cover {cover:?}, large list {read} frames: {len:?}", choices.len());
    assert_eq!((picker, choices.len(), held), (2, 3, 2));
    assert_eq!((read, len.unwrap()), (8, 1502));
    let cover = cover.unwrap();
    assert!(!cover.contains('/') && !cover.contains("cover.png"));
    let url = phone.core.cover_address(cover, 320).unwrap();
    assert!(phone.sim.run("playlist artwork", phone.client.jam_cover(&url)).is_some());
    relay.close();
}

/// The first page fits and the second would hit the outgoing frame limit. A
/// response timeout must not replay the first page or abandon the whole list.
#[test]
fn a_paired_library_resumes_at_the_next_page_after_a_busy_minute() {
    use nori_core::cache_policy::{Page, Read as PageRead};
    for (busy_owner, leaves) in [(true, false), (false, false), (true, true)] {
        let (relay, desk, phone, _dir) = paired_lists();
        let db = desk.core.session.db.get().unwrap();
        let songs = (0..nori_core::providers::FAVORITES_PAGE + 2).map(|i| Song {
            id: format!("local-{}", 10 + i), title: format!("Favorite {i:04}"), starred: true, ..Default::default()
        }).collect::<Vec<_>>();
        nori_core::db::index(&mut db.lock(), &[], &[], &songs).unwrap();
        relay.sim.pass(Duration::from_secs(65));
        let busy = if busy_owner { &desk } else { &phone };
        let group = &busy.group.as_ref().unwrap().0;
        let local = busy.core.session.settings.with_prefs(|p| p.active_server_id.clone()).unwrap();
        // Send 231 unrelated frames. The hub advertises 240, with eight left for controls.
        relay.sync.lose(|_| true);
        for _ in 0..231 {
            assert!(group.remote_say(&local, None, GroupSaid::Gone { id: "unused".into(), instance: None }.message().unwrap()));
        }
        let frames = Arc::new(Mutex::new(Vec::new()));
        let seen = frames.clone();
        let now = relay.sim.clone();
        relay.sync.lose(move |payload| { seen.lock().push((now.now_us(), payload.len())); false });
        let start = relay.sim.now_us();
        let read = phone.client.read_now(PageRead::StarredItems);
        if leaves {
            let stop = async {
                relay.sim.sleep(Duration::from_secs(5)).await;
                desk.remote.clone().serve(false);
            };
            let (page, _) = phone.sim.run("owner left", futures_util::future::join(read, stop));
            assert!(page.is_err());
            assert!(relay.sim.now_us() - start < 6_000_000, "stop waiting as soon as the owner leaves");
            relay.close();
            continue;
        }
        let page = phone.sim.run("resume favorites", read).unwrap();
        let Page::StarredPage { v } = page else { panic!("no favorites") };
        assert!(v.songs.iter().map(|s| &s.id).eq(songs.iter().map(|s| &s.id)));
        let frames = frames.lock();
        assert_eq!(frames.len(), if busy_owner { 6 } else { 4 }, "owner busy {busy_owner}: {frames:?}");
        assert_eq!(frames.iter().filter(|(_, bytes)| *bytes > 1024).count(), 1, "read the full page just once");
        assert!(frames[1].0 - start < 1_000_000);
        assert!((60_000_000..=63_000_000).contains(&(frames.last().unwrap().0 - start)), "{frames:?}");
        drop(frames);
        relay.close();
    }
}

/// A removal on the first page moves the first item of the second page onto it.
/// Joining the two answers by offset would keep the removed song and skip another.
#[test]
fn a_paired_library_never_splices_favorites_from_two_orders() {
    use nori_core::cache_policy::{Page, Read as PageRead};
    let (relay, desk, phone, _dir) = paired_lists();
    let db = desk.core.session.db.get().unwrap();
    let count = nori_core::providers::FAVORITES_PAGE + 2;
    let songs = (0..count).map(|i| Song {
        id: format!("local-{}", 10 + i), title: format!("Favorite {i:04}"), starred: true, ..Default::default()
    }).collect::<Vec<_>>();
    nori_core::db::index(&mut db.lock(), &[], &[], &songs).unwrap();
    let mut edited = false;
    relay.sync.lose(move |payload| {
        if payload.len() > 1024 {
            let c = db.lock();
            if !edited {
                assert_eq!(c.execute("UPDATE items SET starred=0 WHERE server=sid() AND kind=2 AND id='local-10'", []).unwrap(), 1);
                edited = true;
            }
            // Unrelated writes while a page is in flight must not keep restarting it.
            nori_core::db::kv_put(&c, "test-playback", "saved").unwrap();
        }
        false
    });
    let page = phone.sim.run("read changing favorites", phone.client.read_now(PageRead::StarredItems)).unwrap();
    let Page::StarredPage { v } = page else { panic!("no favorites") };
    assert_eq!(v.songs.len(), songs.len() - 1);
    assert_eq!(v.songs[0].id, songs[1].id);
    assert!(v.songs.iter().map(|s| &s.id).eq(songs[1..].iter().map(|s| &s.id)));
    relay.close();
}

/// Only the owner needs to see every star. Its short answer must fill the same
/// shelves, without using the owner's private listening history to rank songs.
#[test]
fn a_paired_library_reads_just_the_favorites_shown_on_all() {
    use nori_core::browse::{library_sorts, LibrarySort};
    use nori_core::cache_policy::{Page, Read as PageRead};
    use nori_core::overview::OVERVIEW_SHELF;
    let (relay, desk, phone, _dir) = paired_lists();
    let db = desk.core.session.db.get().unwrap();
    let songs = (0..502).map(|i| Song {
        id: format!("local-{}", 10 + i), title: format!("Song {}", i / 2),
        starred: true, play_count: i, played: Some("2026-03-16T00:01:05Z".into()), ..Default::default()
    }).collect::<Vec<_>>();
    let albums = (0..27).map(|i| nori_core::Album { id: format!("a{i}"), name: format!("Side {i}"), starred: true, ..Default::default() }).collect::<Vec<_>>();
    let artists = (0..25).map(|i| nori_core::Artist { id: format!("r{i}"), name: format!("Group {i}"), starred: i % 2 == 0, ..Default::default() }).collect::<Vec<_>>();
    nori_core::db::index(&mut db.lock(), &artists, &albums, &songs).unwrap();
    let read = |r| phone.sim.run("paired page", phone.client.read_now(r)).unwrap();
    let index = read(PageRead::ArtistIndex);
    let all = read(PageRead::StarredItems);
    let frames = Arc::new(Mutex::new(Vec::new()));
    let seen = frames.clone();
    relay.sync.lose(move |payload| { seen.lock().push(payload.len()); false });
    for sort in library_sorts() {
        for reversed in [false, true] {
            let seed = 73;
            let make = |page| phone.core.library_overview(vec![page, index.clone()], sort, reversed, seed).unwrap();
            let request = phone.core.library_overview_reads(sort, reversed, seed).remove(0);
            let short = read(request);
            let Page::StarredPage { v } = &short else { panic!("no favorites") };
            let sizes = std::mem::take(&mut *frames.lock());
            println!("All favorites {sort:?} reversed={reversed}: {sizes:?}");
            assert_eq!(v.songs.len(), OVERVIEW_SHELF);
            assert_eq!(v.albums.len(), if sort == LibrarySort::Favorite { OVERVIEW_SHELF } else { 0 });
            assert!(v.artists.is_empty(), "the artist index already has the marks");
            assert!(sizes.len() == 2 && sizes[0] < 300 && sizes[1] < 4096);
            assert_eq!(make(short), make(all.clone()), "{sort:?} reversed={reversed}");
        }
    }
    assert!(phone.core.starred(Starrable::Song, &songs[143].id, false), "a shelf cannot replace the complete list of marks");
    // Opening the full favorites list first must make the subsequent partial
    // reads local. Only the chosen records should go through the client bindings.
    phone.sim.run("show all favorites", phone.client.read_each(PageRead::StarredItems, |_| {})).unwrap();
    frames.lock().clear();
    for sort in library_sorts() {
        let request = phone.core.library_overview_reads(sort, true, 73).remove(0);
        let mut last = None;
        phone.sim.run("from the complete list", phone.client.read_each(request, |page| last = Some(page))).unwrap();
        let short = last.unwrap();
        assert!(matches!(&short, Page::StarredPage { v } if v.songs.len() == OVERVIEW_SHELF));
        let make = |page| phone.core.library_overview(vec![page, index.clone()], sort, true, 73).unwrap();
        assert_eq!(make(short), make(all.clone()));
    }
    let mut saved = Vec::new();
    phone.sim.run("the saved albums", phone.client.read_each(PageRead::StarredAlbums, |page| {
        let Page::Albums { v } = page else { panic!("no albums") };
        saved.push(v.len());
    })).unwrap();
    assert_eq!(saved, [albums.len()]);
    assert!(frames.lock().is_empty(), "the full list already holds every item");
    // Discard the complete answer so the next check starts with only a short shelf.
    phone.client.drop_cached(vec!["page:starred".into()]).unwrap();
    let shown = || {
        let request = phone.core.library_overview_reads(LibrarySort::Favorite, false, 0).remove(0);
        let mut last = None;
        phone.sim.run("show favorites on All", phone.client.read_each(request, |page| {
            if let Page::StarredPage { v } = page { last = Some(v.songs); }
        })).unwrap();
        last.unwrap()
    };
    let before = shown();
    frames.lock().clear();
    assert_eq!(shown(), before);
    assert!(frames.lock().is_empty(), "reopening the shelf needs no messages");
    phone.sim.run("remove the first mark", phone.client.star(Starrable::Song, before[0].id.clone(), false, Arc::new(NoMarks))).unwrap();
    let after = shown();
    assert_eq!(after.len(), OVERVIEW_SHELF, "the next favorite fills the shelf");
    assert_eq!(&after[..OVERVIEW_SHELF - 1], &before[1..]);
    assert_eq!(frames.lock().len(), 4, "one change and one shelf read");
    // Even twenty records can cross the catalog limit. Split just those records,
    // keeping albums after the songs without asking for the other 480 favorites.
    db.lock().execute("UPDATE items SET title=?1 WHERE kind=2 AND id IN (
          SELECT id FROM items WHERE server=sid() AND kind=2 AND starred=1 ORDER BY title_key, id LIMIT 20)", ["long".repeat(7200)]).unwrap();
    frames.lock().clear();
    let request = phone.core.library_overview_reads(LibrarySort::Favorite, false, 0).remove(0);
    let Page::StarredPage { v } = read(request) else { panic!("no favorites") };
    assert_eq!((v.songs.len(), v.albums.len()), (OVERVIEW_SHELF, OVERVIEW_SHELF));
    assert!(v.songs.iter().all(|s| s.title.len() == 28_800));
    assert_eq!(frames.lock().len(), 4, "only the visible records, in two pages");
    relay.close();
}

#[test]
fn a_paired_library_ranks_the_artist_shelf_without_sharing_history() {
    use nori_core::browse::{library_sorts, LibrarySort};
    use nori_core::cache_policy::{Page, Read as PageRead};
    use nori_core::overview::{LibraryShelfItems, OVERVIEW_SHELF};
    let (relay, desk, phone, _dir) = paired_lists();
    let db = desk.core.session.db.get().unwrap();
    let artists: Vec<_> = (0..501).map(|i| nori_core::Artist {
        id: format!("r{i}"), name: format!("Band {}", i / 2), starred: i % 23 == 0, ..Default::default()
    }).collect();
    nori_core::db::index(&mut db.lock(), &artists, &[], &[]).unwrap();
    let read = |r| phone.sim.run("paired artists", phone.client.read_now(r)).unwrap();
    let index = read(PageRead::ArtistIndex);
    let request = |sort, reversed| phone.core.library_overview_reads(sort, reversed, 73)
        .into_iter().find(|r| matches!(r, PageRead::ArtistIndex | PageRead::OverviewArtists { .. })).unwrap();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let seen = frames.clone();
    relay.sync.lose(move |payload| { seen.lock().push(payload.len()); false });
    for sort in library_sorts() {
        for reversed in [false, true] {
            let short = read(request(sort, reversed));
            let sizes = std::mem::take(&mut *frames.lock());
            println!("All artists {sort:?} reversed={reversed}: {sizes:?}");
            let Page::Artists { v } = &short else { panic!("no artists") };
            assert_eq!(v.len(), OVERVIEW_SHELF);
            assert!(sizes.len() == 2 && sizes[0] < 300 && sizes[1] < 2048);
            let make = |page| phone.core.library_overview(vec![page], sort, reversed, 73).unwrap();
            assert_eq!(make(short), make(index.clone()), "{sort:?} reversed={reversed}");
        }
    }
    // A favorite removed here changes which twenty are visible.
    let favorites = || {
        let mut shown = None;
        phone.sim.run("show favorites", phone.client.read_each(request(LibrarySort::Favorite, false), |page| shown = Some(page))).unwrap();
        let Some(Page::Artists { v }) = shown else { panic!("no artists") };
        v
    };
    let before = favorites();
    let first = &before[0].id;
    frames.lock().clear();
    phone.sim.run("remove the first mark", phone.client.star(Starrable::Artist, first.clone(), false, Arc::new(NoMarks))).unwrap();
    let after = favorites();
    assert!(after.iter().all(|a| a.starred && &a.id != first));
    assert_eq!(&after[..OVERVIEW_SHELF - 1], &before[1..]);
    assert_eq!(frames.lock().len(), 4, "one change and one shelf read");
    // With a recent play the phone alone knows who should lead the shelf.
    let played = Song { id: "local-10".into(), title: "Test".into(), artist_id: Some("r500".into()),
        played: Some("2026-03-16T00:01:05Z".into()), play_count: 7, ..Default::default() };
    nori_core::db::index(&mut phone.core.session.db.get().unwrap().lock(), &[], &[], &[played]).unwrap();
    assert!(matches!(request(LibrarySort::Recent, false), PageRead::ArtistIndex));
    let shelves = phone.core.library_overview(vec![index], LibrarySort::Recent, false, 73).unwrap();
    assert!(shelves.iter().any(|s| matches!(&s.items, LibraryShelfItems::Artists { v } if v[0].id == "r500")));
    phone.sim.run("open Artists", phone.client.read_each(PageRead::ArtistIndex, |_| {})).unwrap();
    frames.lock().clear();
    for sort in [LibrarySort::ByName, LibrarySort::Random] {
        let mut shown = None;
        phone.sim.run("All after Artists", phone.client.read_each(request(sort, false), |page| shown = Some(page))).unwrap();
        assert!(matches!(shown, Some(Page::Artists { v }) if v.len() == OVERVIEW_SHELF));
    }
    assert!(frames.lock().is_empty(), "the full index already has the visible artists");
    relay.close();
}

#[test]
fn a_paired_library_album_filter_never_asks_for_songs() {
    use nori_core::browse::{AlbumOrder, AlbumSort};
    use nori_core::cache_policy::Page;
    let (relay, desk, phone, _dir) = paired_lists();
    let db = desk.core.session.db.get().unwrap();
    let songs = (0..1000).map(|i| Song {
        id: format!("local-{}", 10 + i), title: format!("Song {i}"), starred: true, ..Default::default()
    }).collect::<Vec<_>>();
    nori_core::db::index(&mut db.lock(), &[], &[], &songs).unwrap();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let seen = frames.clone();
    relay.sync.lose(move |payload| { seen.lock().push(payload.len()); false });
    let grid = |reversed| {
        let mut last = None;
        let order = AlbumOrder { sort: AlbumSort::ByName, reversed };
        phone.sim.run("favorite albums", phone.client.read_album_grid(order, true, Default::default(), 0, 25, |page| {
            if let Page::Albums { v } = page { last = Some(v); }
        })).unwrap();
        last.unwrap()
    };
    assert!(grid(false).is_empty());
    let sizes = std::mem::take(&mut *frames.lock());
    println!("empty album filter with 1000 liked songs: {sizes:?}");
    assert!(sizes.len() == 2 && sizes.iter().sum::<usize>() < 650);
    let albums = (0..650).map(|i| nori_core::Album { id: format!("a{i}"), name: format!("Side {i}"), starred: true, ..Default::default() }).collect::<Vec<_>>();
    nori_core::db::index(&mut db.lock(), &[], &albums, &[]).unwrap();
    phone.client.drop_cached(vec!["page:".into()]).unwrap();
    let shown = grid(false);
    assert_eq!(shown.len(), 650);
    assert!(shown.iter().map(|a| &a.id).eq(albums.iter().map(|a| &a.id)));
    let sizes = std::mem::take(&mut *frames.lock());
    assert_eq!(sizes.len(), 4, "two pages of albums without songs");
    assert_eq!(grid(true), shown.into_iter().rev().collect::<Vec<_>>());
    assert!(frames.lock().is_empty(), "turning the order around needs no messages");
    for (on, count) in [(false, 649), (true, 650)] {
        phone.sim.run("toggle album", phone.client.star(Starrable::Album, albums[0].id.clone(), on, Arc::new(NoMarks))).unwrap();
        let latest = grid(false);
        assert_eq!(latest.len(), count);
        assert_eq!(latest.iter().any(|a| a.id == albums[0].id), on);
        let sent = std::mem::take(&mut *frames.lock());
        assert_eq!(sent.len(), 2, "a known album press needs only its acknowledgement: {sent:?}");
    }
    // A removal just after the first page must not skip the next album.
    phone.client.drop_cached(vec!["page:".into()]).unwrap();
    let mut changed = false;
    relay.sync.lose(move |payload| {
        if !changed && payload.len() > 1024 {
            assert_eq!(db.lock().execute("UPDATE items SET starred=0 WHERE server=sid() AND kind=1 AND id='a0'", []).unwrap(), 1);
            changed = true;
        }
        false
    });
    let updated = grid(false);
    assert!(updated.iter().map(|a| &a.id).eq(albums[1..].iter().map(|a| &a.id)));
    relay.close();
}

/// The paired catalog has a byte cap. An ordinary library can exceed it in a
/// single artist index, release, compilation credit list or playlist picker.
#[test]
fn a_paired_library_pages_long_indexes_and_detail_views() {
    use nori_core::cache_policy::{Page, Read as PageRead};
    let (relay, desk, phone, _dir) = paired_lists();
    let db = desk.core.session.db.get().unwrap();
    let artists: Vec<_> = (0..5000).map(|i| nori_core::Artist {
        id: format!("local-ar-{i:016x}"), name: format!("Studio musicians {i:04}"), starred: i % 10 == 0, ..Default::default()
    }).collect();
    let mut albums: Vec<_> = (0..505).map(|i| nori_core::Album {
        id: format!("a{i}"), artist_id: Some(artists[0].id.clone()), name: format!("Side {i}"), ..Default::default()
    }).collect();
    albums.push(nori_core::Album { id: "guest".into(), name: "Guest sets".into(), ..Default::default() });
    let songs: Vec<_> = (0..1030).map(|i| Song {
        id: format!("local-{}", 10 + i), title: format!("Concert {i} {}", "Encore ".repeat(24)),
        album_id: Some("guest".into()), artist_id: Some(artists[0].id.clone()), track: i + 1,
        genre: Some(format!("Style {i}")), ..Default::default()
    }).collect();
    nori_core::db::index(&mut db.lock(), &artists, &albums, &songs).unwrap();
    {
        #[derive(serde::Serialize)]
        struct List {
            name: String,
            songs: [&'static str; 1],
        }
        let c = db.lock();
        for i in 0..2001 {
            // Names alone cross the MessagePack page limit, below the 2,048-row limit.
            let list = List { name: format!("Night bus {i:04} {}", "Archives ".repeat(28)), songs: ["local-10"] };
            nori_core::db::kv_store(&c, &format!("local_list/{i:04}"), &list).unwrap();
        }
    }
    let frames = Arc::new(Mutex::new(Vec::new()));
    let seen = frames.clone();
    relay.sync.lose(move |payload| { seen.lock().push(payload.len()); false });
    let read = |r| phone.sim.run("paired catalog", phone.client.read_now(r));
    let measure = |label| {
        let sizes = std::mem::take(&mut *frames.lock());
        println!("{label}: {} sealed bytes in {} frames", sizes.iter().sum::<usize>(), sizes.len());
        assert!(sizes.iter().all(|n| *n <= nori_sync::hub::FRAME_BYTES));
        sizes.len()
    };
    let index = read(PageRead::ArtistIndex);
    let artist_frames = measure("5001 artists");
    let styles = read(PageRead::GenreList);
    let genre_frames = measure("1030 genres");
    let album = read(PageRead::AlbumById { id: "guest".into() });
    let album_frames = measure("1030 tracks");
    let artist = read(PageRead::ArtistById { id: artists[0].id.clone() });
    let detail_frames = measure("505 releases and 1030 guest appearances");
    let lists = read(PageRead::PlaylistList);
    let list_frames = measure("2001 playlists");
    let picker = phone.sim.run("open the picker", phone.client.clone().playlist_choices(songs[..1].to_vec()));
    let picker_frames = measure("2001 matching playlists");
    let Page::Artists { v } = index.unwrap() else { panic!("no artists") };
    assert_eq!(v.len(), artists.len() + 1);
    assert_eq!(v.iter().filter(|a| a.starred).count(), 500);
    assert!(v.iter().filter(|a| a.name.starts_with("Studio")).map(|a| &a.id).eq(artists.iter().map(|a| &a.id)));
    assert_eq!(artist_frames, 6, "three pages without an empty probe");
    let Page::Genres { v } = styles.unwrap() else { panic!("no genres") };
    assert_eq!(v.len(), songs.len());
    assert_eq!(genre_frames, 2, "short genre records should fit in one reply");
    let Page::AlbumPage { v } = album.unwrap() else { panic!("no album") };
    assert!(v.songs.iter().map(|s| &s.id).eq(songs.iter().map(|s| &s.id)));
    assert_eq!(album_frames, 6);
    let Page::ArtistPage { v } = artist.unwrap() else { panic!("no artist") };
    assert_eq!(v.albums.len(), 505);
    assert!(v.songs.iter().map(|s| &s.id).eq(songs.iter().map(|s| &s.id)));
    assert_eq!(detail_frames, 8);
    let Page::Playlists { v } = lists.unwrap() else { panic!("no playlists") };
    assert_eq!(v.len(), 2001);
    assert_eq!(list_frames, 4);
    let choices = picker.unwrap();
    assert_eq!(choices.len(), v.len());
    assert!(choices.iter().all(|choice| choice.holds == 1));
    assert_eq!(picker_frames, 4);
    // The owner rescans after the first page. Discard the partial result rather
    // than joining the beginning of the old index to the end of the new one.
    let owner = Arc::downgrade(&desk.client);
    let mut changed = false;
    relay.sync.lose(move |payload| {
        if !changed && payload.len() > 1024 {
            changed = true;
            let c = db.lock();
            assert_eq!(c.execute("DELETE FROM items WHERE server=sid() AND kind=0 AND name='Studio musicians 0000'", []).unwrap(), 1);
            drop(c);
            owner.upgrade().unwrap().drop_cached(vec!["page:artists".into()]).unwrap();
        }
        false
    });
    let Page::Artists { v } = read(PageRead::ArtistIndex).unwrap() else { panic!("no refreshed artists") };
    assert!(v.iter().filter(|a| a.name.starts_with("Studio")).map(|a| &a.id).eq(artists[1..].iter().map(|a| &a.id)));
    relay.close();
}

/// The server receives a page only when the phone asks for it. Measure the actual sealed
/// frames, including every request, the last full page, and artwork ids.
#[test]
fn a_paired_library_pages_all_three_kinds_of_favorites_and_just_the_shelf_requested() {
    use nori_core::cache_policy::{Page, Read as PageRead};
    let (relay, desk, phone, _dir) = paired_lists();
    // A library's rows and names as they come, not in order: they compress as real ones do.
    let seed = std::cell::Cell::new(0x9e37_79b9_7f4a_7c15u64);
    let next = || {
        let mut x = seed.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        seed.set(x);
        x
    };
    const WORDS: [&str; 24] = ["night", "river", "golden", "echo", "summer", "blue", "heart", "city", "fire", "dream", "wild", "ocean", "light", "ghost", "silver", "rain", "home", "storm", "velvet", "moon", "road", "glass", "shadow", "electric"];
    let name = |words: usize| (0..words).map(|_| WORDS[next() as usize % WORDS.len()]).collect::<Vec<_>>().join(" ");
    let mut used = std::collections::HashSet::new();
    let rows: Vec<u64> = std::iter::from_fn(|| Some(10 + next() % 60_000)).filter(|n| used.insert(*n)).take(5000).collect();
    let ids = |n: usize| rows.iter().take(n).map(|row| format!("local-{row}")).collect::<Vec<_>>();
    let record = Song { suffix: "flac".into(), content_type: "audio/flac".into(), cover_art: Some("cover.png".into()), ..Default::default() };
    let records: Vec<Song> = rows.iter().map(|row| {
        let (album, artist) = (name(2), name(2));
        let hex = |x: u64| format!("{x:016x}");
        Song {
            id: format!("local-{row}"),
            title: name(3),
            album_id: Some(format!("local-al-{}", hex(next()))),
            artist_id: Some(format!("local-ar-{}", hex(next()))),
            cover_art: record.cover_art.as_ref().map(|_| format!("local-art-{}", hex(next()))),
            duration: 120 + (next() % 300) as u32,
            track: (next() % 14) as u32 + 1,
            year: 1970 + (next() % 55) as u32,
            size: 3_000_000 + next() % 40_000_000,
            starred: true,
            album,
            artist,
            ..record.clone()
        }
    }).collect();
    let db = desk.core.session.db.get().unwrap();
    nori_core::db::index(&mut db.lock(), &[], &[], &records).unwrap();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let seen = sent.clone();
    relay.sync.lose(move |payload| { seen.lock().push(payload.len()); false });
    let favorites = || {
        let Page::StarredPage { v } = phone.sim.run("paired favorites", phone.client.read_now(PageRead::StarredItems)).unwrap() else { panic!("no favorites") };
        v
    };
    let shown = || {
        let mut last = None;
        phone.sim.run("show favorites", phone.client.read_each(PageRead::StarredItems, |page| {
            if let Page::StarredPage { v } = page {
                last = Some(v);
            }
        })).unwrap();
        last.unwrap()
    };
    let got = shown();
    let sizes = std::mem::take(&mut *sent.lock());
    let pages = records.len().div_ceil(nori_core::providers::FAVORITES_PAGE as usize);
    println!("opening 5000 likes: {} sealed bytes in {sizes:?}", sizes.iter().sum::<usize>());
    assert_eq!(got.songs.len(), records.len());
    assert_eq!(got.songs.iter().map(|s| &s.id).collect::<std::collections::HashSet<_>>().len(), records.len());
    assert_eq!(sizes.len(), pages * 2, "one request and one reply per page, no empty page");
    // Twelve batches this large still fit in the default 4 MiB minute with room for controls.
    assert!(sizes.iter().sum::<usize>() <= 320 * 1024);
    assert!(sizes.iter().all(|n| *n <= nori_sync::hub::FRAME_BYTES));

    // On return the reader checks the original page. Saving playback state on
    // the same connection must not force another ten pages across the relay.
    desk.remote.clone().serve(false);
    nori_core::db::kv_put(&db.lock(), "test-playback", "saved").unwrap();
    phone.until("library unavailable", |_| (phone.core.library_waits() == Some(LibraryWait::Owner)).then_some(()));
    desk.remote.clone().serve(true);
    phone.until("library available again", |_| phone.core.library_waits().is_none().then_some(()));
    sent.lock().clear();
    assert_eq!(shown().songs, got.songs);
    let unchanged = std::mem::take(&mut *sent.lock());
    println!("unchanged 5000 likes on return: {unchanged:?}");
    assert_eq!(unchanged.len(), 2);
    assert!(unchanged.iter().sum::<usize>() <= 512);

    // One edit while the computer is away should not cost another ten pages.
    for on in [false, true] {
        desk.remote.clone().serve(false);
        phone.until("library unavailable", |_| (phone.core.library_waits() == Some(LibraryWait::Owner)).then_some(()));
        let id = got.songs[512].id.clone();
        desk.sim.run("edit the owner's list", desk.client.star(Starrable::Song, id.clone(), on, Arc::new(NoMarks))).unwrap();
        desk.remote.clone().serve(true);
        phone.until("library available again", |_| phone.core.library_waits().is_none().then_some(()));
        sent.lock().clear();
        let now = shown();
        assert!(now.songs.iter().eq(got.songs.iter().filter(|s| on || s.id != id)));
        let frames = std::mem::take(&mut *sent.lock());
        println!("owner like {on} on return to 5000: {frames:?}");
        assert_eq!(frames.len(), 2);
        assert!(frames.iter().sum::<usize>() <= 1024);
    }

    // A real screen reads the list again after the mark moves. It already has all the
    // records needed for both presses and must not download those ten pages again.
    for (on, expected) in [(false, 4999), (true, 5000)] {
        let id = records[0].id.clone();
        phone.sim.run("move a mark", phone.client.star(Starrable::Song, id.clone(), on, Arc::new(NoMarks))).unwrap();
        let now = shown();
        assert_eq!(now.songs.len(), expected);
        assert_eq!(now.songs.iter().any(|s| s.id == id), on);
        let frames = std::mem::take(&mut *sent.lock());
        println!("like {on} on an open page of 5000, including refresh: {frames:?}");
        assert_eq!(frames.len(), 2, "one change and its answer");
        assert!(frames[0] <= 230 && frames[1] <= 200);
    }

    use nori_core::client::Write as Change;
    phone.sim.run("make a list", phone.client.write(Change::CreatePlaylist { name: "Road".into(), song_ids: ids(1) })).unwrap();
    let Page::Playlists { v: lists } = phone.sim.run("its id", phone.client.read_now(PageRead::PlaylistList)).unwrap() else { panic!("no playlists") };
    sent.lock().clear();
    for n in [1, 50, 1000] {
        let write = Change::AddToPlaylist { id: lists[0].id.clone(), song_ids: ids(n) };
        phone.sim.run("add to a playlist", phone.client.write(write)).unwrap();
        let frames = std::mem::take(&mut *sent.lock());
        println!("adding {n} songs, sealed request and answer: {frames:?}");
        assert_eq!(frames.len(), 2);
        assert!(frames[0] <= 256 + 4 * n && frames[1] <= 200);
    }
    let Page::PlaylistPage { v: list } = desk.sim.run("all edits arrived once", desk.client.read_now(PageRead::PlaylistById { id: lists[0].id.clone() })).unwrap() else { panic!("no list") };
    assert_eq!(list.songs.len(), 1 + 1 + 50 + 1000);
    let shown_list = || {
        let mut last = None;
        let at = nori_core::sources::playlist_at(&lists[0]);
        phone.sim.run("show the list", phone.client.clone().read_each_playlist(lists[0].id.clone(), at, |page| {
            if let Page::PlaylistPage { v } = page { last = Some(v); }
        })).unwrap();
        last.unwrap()
    };
    let shown = shown_list();
    assert_eq!(shown.songs.len(), list.songs.len());
    sent.lock().clear();
    let change = nori_core::sources::PlaylistChange::Move { songs: shown.songs.iter().map(|s| s.id.clone()).collect(), from: 1051, to: 0 };
    phone.sim.run("move a row", phone.client.clone().playlist_change(lists[0].clone(), change)).unwrap();
    let after = shown_list();
    assert_eq!(after.songs[0].id, list.songs[1051].id);
    assert_eq!(after.songs[1].id, list.songs[0].id);
    let moved = std::mem::take(&mut *sent.lock());
    println!("moving one row in 1052 songs including refresh: {moved:?}");
    assert!(moved.len() == 2 && moved[0] <= 300 && moved[1] <= 200);
    let choices = phone.sim.run("selecting a thousand", phone.client.clone().playlist_choices(records[..1000].to_vec())).unwrap();
    let picker = std::mem::take(&mut *sent.lock());
    println!("picker for 1000 songs: {picker:?}");
    assert_eq!(picker.len(), 2);
    assert!(picker[0] <= 3300 && picker[1] <= 560);
    assert_eq!((choices[0].holds, choices[0].adds.len()), (1000, 0));

    let albums = (0..650).map(|i| nori_core::Album { id: format!("a{i}"), name: "Same".into(), starred: true, ..Default::default() }).collect::<Vec<_>>();
    let artists = (0..501).map(|i| nori_core::Artist { id: format!("r{i}"), name: "Same".into(), starred: true, ..Default::default() }).collect::<Vec<_>>();
    nori_core::db::index(&mut db.lock(), &artists, &albums, &[]).unwrap();
    let Page::Albums { v } = phone.sim.run("a small shelf", phone.client.read_now(PageRead::FavouriteAlbums { size: 12 })).unwrap() else { panic!("no shelf") };
    assert_eq!(v.len(), 12);
    let shelf = std::mem::take(&mut *sent.lock());
    println!("twelve-album shelf: {shelf:?}");
    assert!(shelf.len() == 2 && shelf[1] < 340);
    let got = favorites();
    assert_eq!((got.songs.len(), got.albums.len(), got.artists.len()), (5000, 650, 501));
    assert_eq!(sent.lock().len(), 26, "mixed favorites share the page limit");

    // Long titles can put 500 otherwise ordinary songs over the catalog page limit.
    db.lock().execute("UPDATE items SET title=?1 WHERE kind=2 AND starred=1", ["x".repeat(1200)]).unwrap();
    sent.lock().clear();
    let got = favorites();
    assert_eq!(got.songs.len(), 5000);
    assert!(sent.lock().iter().all(|n| *n <= nori_sync::hub::FRAME_BYTES));
    relay.close();
}

/// Pairing creates different local ids, even though both devices open the same two servers.
#[test]
fn paired_groups_route_art_and_transfers_to_the_right_member() {
    use nori_core::settings::ServerKind;
    use nori_core::Keyed;
    use nori_core::scrobble::TrackChange;
    let relay = Relay::new();
    let mut phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let settings = &phone.core.session.settings;
    settings.change(|p| {
        let mut servers = p.servers.clone();
        let other = SavedServer { id: "navidrome".into(), url: "http://second.test".into(), ..servers[0].clone() };
        let group = SavedServer { id: "both".into(), kind: ServerKind::Group, members: vec![servers[0].id.clone(), other.id.clone()], ..Default::default() };
        servers.extend([other, group]);
        StoredPrefs { servers, ..p.clone() }
    });
    phone.group.as_ref().unwrap().0.settings_changed();
    let mut desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.until("the group and both members", |_| desk.core.session.settings.with_prefs(|p| p.servers.iter().any(|s| s.is_group() && s.members.len() == 2)).unwrap().then_some(()));
    let here = phone.reopen(&relay, DeviceKind::Phone, "Phone", ServerKind::Group);
    let there = desk.reopen(&relay, DeviceKind::Desktop, "Desk", ServerKind::Group);
    desk.remote.clone().serve(false);
    assert_ne!(here[1], there[1]);
    let mut songs: Vec<_> = here.iter().map(|member| {
        let mut song = Song { id: "same".into(), cover_art: Some("art".into()), duration: 200, ..Default::default() };
        song.of_source(member);
        song
    }).collect();
    songs.push(public_song());
    phone.core.session.register(songs.clone());
    phone.core.session.set(songs.iter().map(Keyed::key).collect(), Some(1), false, None);
    phone.remote.clone().played(Playing { playing: true, position_ms: 5_000, ..Default::default() });
    desk.remote.clone().watch(true);
    let now = desk.until("the playing phone", |r| r.devices().into_iter().find(|d| d.id == phone.remote.id()).and_then(|d| d.now));
    assert_eq!(now.source.as_ref(), Some(&there[1]));
    let cover = now.cover_art.unwrap();
    assert!(desk.core.cover_address(cover, 320).unwrap().starts_with("http://second.test/"));
    desk.remote.clone().pick(Some(phone.remote.id()));
    let mirror = desk.until("mirrored", |r| r.active().filter(|m| m.rows.len() == 3));
    assert_eq!(mirror.rows[2].song.source, None, "a public song has the same key on a controller");
    let started = nori_core::db::now_ms() - 60_000;
    phone.core.session.scrobble_track(Some(songs[1].key()), TrackChange::Moved, true, relay.sim.now_us() / 1_000 - 60_000, started, 0);
    desk.remote.clone().pick(None);
    let Op::Replace { songs, index: 1, play: true, .. } = desk.told() else { panic!("no playing queue") };
    assert_eq!(songs[2], public_song(), "a public link belongs to no member");
    for (song, member) in songs.iter().zip(there) {
        assert_eq!(song.source.as_ref(), Some(&member));
        assert_eq!(ItemKey::from_text(song.cover_art.as_ref().unwrap()).source, Some(member));
    }
    assert!(matches!(phone.told(), Op::Pause));
    let key = songs[1].key();
    desk.core.session.register(songs);
    let at = relay.sim.now_us() / 1_000;
    desk.core.session.scrobble_track(Some(key.clone()), TrackChange::Moved, true, at, started + 60_000, 0);
    let left = desk.core.session.scrobble_track(None, TrackChange::Ended, false, at + 40_000, started + 100_000, 0);
    assert_eq!((left.counted.map(|s| s.key()), left.counted_at), (Some(key), started));
    relay.close();
}

/// Picked to play here, a device shows the one it takes over from playing until the queue comes: that
/// device's state saying it paused, handing its playback here, is not shown on the way.
#[test]
fn taking_the_playback_here_shows_no_pause_on_the_way() {
    let relay = Relay::new();
    let phone = Puppet::new(&relay, "phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.queued(&["local"]);
    desk.remote.clone().serve(true);
    desk.remote.clone().watch(true);
    let playing = DeviceState { instance: Some(1), seq: 1, playing: true, index: Some(0), len: 1, ..Default::default() };
    phone.here(playing.clone());
    desk.until("the phone playing", |r| r.devices().into_iter().find(|d| d.id == "phone" && d.state.as_ref().is_some_and(|s| s.playing)));
    desk.remote.clone().pick(Some("phone".into()));
    desk.until("the phone shown", |r| r.active().filter(|m| m.id == "phone" && m.playing));
    desk.remote.clone().pick(None);
    let request = || phone.commands().into_iter().find_map(|(from, id, op)| (from == desk.remote.id() && matches!(op, Op::Transfer { ref to, .. } if *to == desk.remote.id())).then_some(id));
    eventually(&relay, "the queue asked for", || request().is_some());

    // The phone pauses, handing its playback here, and says so before its queue arrives, and again
    // after it arrived, while the player here takes it.
    let handed = DeviceState { seq: 2, playing: false, handed_to: Some(desk.remote.id()), ..playing };
    phone.here(handed.clone());
    relay.sim.pass(Duration::from_millis(500));
    assert_eq!(desk.remote.active().map(|m| m.playing), Some(true), "the phone is still shown playing while its queue is on the way");
    let queue = Body::Command { id: 7, jam: None, op: Box::new(Op::Replace {
        songs: vec![Song::only_id("a".into())], index: 0, position_ms: 5_000,
        play: true, order: None, shuffle: false, repeat: 0, transfer: request(), listen: None, mix: None, marks: None, jam: None,
    }) };
    phone.say(Some(&desk), GroupSaid::Event { from: "phone".into(), to: desk.remote.id(), body: queue, at: None });
    assert!(matches!(desk.told(), Op::Replace { play: true, .. }));
    phone.here(DeviceState { seq: 3, ..handed });
    relay.sim.pass(Duration::from_millis(500));
    assert_eq!(desk.remote.active().map(|m| m.playing), Some(true), "the phone is still shown playing while the player here takes its queue");
    relay.close();
}

#[test]
fn returning_here_does_not_wait_for_a_dead_device() {
    for action in ["wait", "play", "play, then the queue", "play, then another device", "edit", "stop"] {
        let relay = Relay::new();
        // Listed in the group's room as playing, it answers nothing.
        let ghost = Puppet::new(&relay, "ghost");
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        desk.queued(&["local"]);
        desk.remote.clone().serve(true);
        desk.remote.clone().watch(true);
        let phone = (action == "play, then another device").then(|| {
            let phone = mine(&relay, DeviceKind::Phone, "Phone");
            phone.queued(&["paused"]);
            listed(&[&desk, &phone]);
            phone
        });
        ghost.here(DeviceState { playing: true, index: Some(0), len: 1, ..Default::default() });
        desk.until("the ghost playing", |r| r.devices().into_iter().find(|d| d.id == "ghost" && d.state.as_ref().is_some_and(|s| s.playing)));
        desk.remote.clone().watch(false);
        desk.remote.clone().pick(Some("ghost".into()));
        assert!(desk.remote.active().is_some());
        desk.remote.clone().pick(None);
        let picked_at = relay.sim.now_us();
        desk.until("the controls here", |r| r.active().is_none().then_some(()));
        assert!(relay.sim.now_us() - picked_at <= 3_000_000, "a dead device holds the controls no longer than a command shows");
        assert_eq!(desk.core.session.playlist(|p| p.ids().to_vec()), [ItemKey::own("local")], "the stored local queue remains usable");
        let request = || ghost.commands().into_iter().find_map(|(from, id, op)| (from == desk.remote.id() && matches!(op, Op::Transfer { ref to, .. } if *to == desk.remote.id())).then_some(id));
        eventually(&relay, "the queue request", || request().is_some());
        let transfer = request();
        match action {
            "play" | "play, then the queue" | "play, then another device" | "stop" => {
                assert!(desk.remote.clone().pressed_here(Press::Play), "Play waits for the queue awaited");
                assert!(desk.remote.play_held());
            }
            "edit" => desk.queued(&["edited"]),
            _ => {},
        }
        if let Some(phone) = &phone {
            phone.remote.clone().hand_over(desk.remote.id());
            assert!(matches!(desk.told(), Op::Replace { songs, play: false, .. } if songs[0].id == "paused"),
                "Play held for the ghost must not start another device's paused queue");
            assert!(!desk.remote.play_held());
            relay.sim.pass(Duration::from_secs(4));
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
        // A late answer, from a device that came back, must respect what happened here.
        let late = Body::Command { id: 999, jam: None, op: Box::new(Op::Replace {
            songs: vec![Song::only_id("remote".into())], index: 0, position_ms: 5_000,
            play: false, order: None, shuffle: false, repeat: 0, transfer, listen: None, mix: None, marks: None, jam: None,
        }) };
        ghost.say(Some(&desk), GroupSaid::Event { from: "ghost".into(), to: desk.remote.id(), body: late, at: None });
        if action == "wait" {
            assert!(matches!(desk.told(), Op::Replace { songs, .. } if songs[0].id == "remote"));
        } else if action == "play, then the queue" {
            assert!(matches!(desk.told(), Op::Replace { songs, play: true, .. } if songs[0].id == "remote"), "the queue handed over plays");
            assert!(!desk.remote.play_held());
            relay.sim.pass(Duration::from_secs(4));
            assert!(desk.ops.try_recv().is_err(), "the held Play does not play here as well");
        } else {
            eventually(&relay, "the late queue refused", || ghost.answers().contains(&(999, Some(Refusal::Stale))));
            assert!(desk.ops.try_recv().is_err(), "a late handoff cannot replace local playback or edits");
        }
        relay.close();
    }
}

/// The phone has ann's profile and another, that one open: the desk lists it all the same, and picking it
/// with music here opens ann's profile there first, then hands it the music. One that takes too long to
/// open it is handed nothing.
#[test]
fn a_device_with_another_profile_open_opens_this_one_when_picked() {
    for late in [false, true] {
        let relay = Relay::new();
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        desk.playing(&["s1", "s2"], 0);
        desk.remote.clone().serve(true);
        let other = SavedServer { id: "other".into(), name: "Other".into(), url: "http://other:1".into(), user: "ann".into(), ..Default::default() };
        let phone = Puppet::on_another(&relay, "phone", vec![other]);
        let listed = desk.until("the phone listed", |r| r.devices().into_iter().find(|d| d.id == "phone"));
        assert!(listed.elsewhere && listed.state.is_none(), "with another profile open");
        desk.remote.clone().pick(Some("phone".into()));
        eventually(&relay, "the phone on ann's profile", || phone.settings.with_prefs(|p| p.active_server_id.clone()).unwrap() == phone.profile);
        if late {
            relay.sim.pass(Duration::from_secs(21));
            let failed = desk.remote.devices().into_iter().find(|d| d.id == "phone").and_then(|d| d.refused);
            assert_eq!(failed, Some(Refusal::Unknown), "a switch that never answers shows why nothing moved");
        }
        // Its client opens the profile again, and its remote says it is there.
        let previous = phone.heard.lock().len();
        phone.opened(&phone.profile.clone());
        eventually(&relay, "a late profile hears the desktop's state", || {
            phone.heard.lock()[previous..].iter().any(|said| matches!(said, GroupSaid::Here { member, .. } if member.id == desk.remote.id() && member.state.is_some()))
        });
        phone.here(DeviceState::default());
        let handed = || phone.commands().into_iter().any(|(_, _, op)| matches!(op, Op::Replace { ref songs, .. } if songs.len() == 2));
        if late {
            relay.sim.pass(Duration::from_secs(5));
            assert!(!handed(), "the pick was let go");
            assert!(desk.ops.try_recv().is_err(), "the music plays on here");
        } else {
            eventually(&relay, "the music handed to the phone", handed);
            assert!(matches!(desk.told(), Op::Pause), "the desk pauses, the phone plays on");
        }
        relay.close();
    }
}

#[test]
fn a_jam_waits_for_the_phone_to_serve_the_switched_profile() {
    let relay = Relay::new();
    let desk = mine(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1", "s2"], 0);
    let other = SavedServer { id: "other".into(), name: "Other".into(), url: "http://other:1".into(), user: "ann".into(), ..Default::default() };
    let phone = Puppet::on_another(&relay, "phone", vec![other]);
    desk.until("phone on another profile", |r| r.devices().into_iter().find(|d| d.id == "phone" && d.elsewhere));
    opened(&desk);
    desk.remote.clone().pick(Some("phone".into()));
    eventually(&relay, "phone switches", || phone.settings.with_prefs(|p| p.active_server_id == phone.profile).unwrap());
    // Remote::new announces the profile before the playback service calls serve(true).
    phone.opened(&phone.profile);
    relay.sim.settle();
    assert!(desk.ops.try_recv().is_err(), "keep playing until the phone can take the jam");
    desk.remote.clone().pick(Some("phone".into()));
    phone.here(DeviceState { takes_jam: true, ..Default::default() });
    eventually(&relay, "the phone takes the jam", || !phone.commands().is_empty());
    assert_eq!(phone.commands().iter().filter(|(_, _, op)| matches!(op, Op::Replace { jam: Some(_), play: true, .. })).count(), 1, "one pick should hand over the jam");
    assert_eq!(desk.told(), Op::Pause);
    relay.close();
}

#[test]
fn only_picking_a_playing_device_opens_its_profile_here() {
    let relay = Relay::new();
    let mut phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    phone.core.session.settings.change(|p| {
        let group = SavedServer { id: "group".into(), kind: nori_core::settings::ServerKind::Group, members: vec![p.active_server_id.clone()], ..Default::default() };
        StoredPrefs { servers: p.servers.iter().cloned().chain([group]).collect(), ..p.clone() }
    });
    phone.group.as_ref().unwrap().0.settings_changed();
    let host = Device::account(&relay, DeviceKind::Desktop, "Host");
    host.queued(&["paused"]);
    let _invite = opened(&host);
    let hosting = &host.core.session.settings;
    let original = hosting.with_prefs(|p| p.active_server_id.clone()).unwrap();
    let idle = Device::account(&relay, DeviceKind::Desktop, "Idle");
    let other = &idle.core.session.settings;
    let stays = other.with_prefs(|p| p.active_server_id.clone()).unwrap();
    idle.until("group on idle device", |_| other.with_prefs(|p| p.servers.iter().any(|s| s.is_group())).filter(|yes| *yes));
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["parked"], 0);
    let settings = &desk.core.session.settings;
    let group = desk.until("synced group", |_| settings.with_prefs(|p| p.servers.iter().find(|s| s.is_group()).map(|s| s.id.clone())).flatten());
    phone.reopen(&relay, DeviceKind::Phone, "Phone", nori_core::settings::ServerKind::Group);
    phone.playing(&["music"], 0);
    host.until("host sees the phone elsewhere", |_| host.group.as_ref().unwrap().0.remote_elsewhere(&original).iter().any(|e| e.playing).then_some(()));
    assert_eq!(hosting.with_prefs(|p| p.active_server_id.clone()).unwrap(), original);
    let sync = &desk.group.as_ref().unwrap().0;
    let here = settings.with_prefs(|p| p.active_server_id.clone()).unwrap();
    desk.until("playing elsewhere", |_| sync.remote_elsewhere(&here).iter().any(|e| e.playing).then_some(()));
    idle.until("idle device sees the phone elsewhere", |_| idle.group.as_ref().unwrap().0.remote_elsewhere(&stays).iter().any(|e| e.playing).then_some(()));
    assert_eq!(other.with_prefs(|p| p.active_server_id.clone()).unwrap(), stays, "another device's profile opens nothing here");
    assert_ne!(here, group);
    assert_eq!(settings.with_prefs(|p| p.active_server_id.clone()).unwrap(), here);
    desk.remote.clone().pick(Some(phone.remote.id()));
    assert_eq!(settings.with_prefs(|p| p.active_server_id.clone()).unwrap(), group);
    assert!(phone.ops.try_recv().is_err());
    relay.close();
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

/// The house plays on and the phone goes its own way, whichever of the two looks for music, until one is
/// connected to the other again; neither queue is lost to the other.
#[test]
fn a_device_disconnected_plays_on_and_neither_follows_the_other_until_connected() {
    let relay = Relay::new();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["h1", "h2"], 0);
    desk.remote.clone().serve(true);
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    phone.queued(&["own"]);
    phone.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    phone.remote.clone().discover_active(true);
    phone.until("the desk followed", |r| r.active());
    let page = |d: &Device, id: &str| d.remote.devices().into_iter().find(|x| x.id == id).and_then(|x| x.page);
    let (desk_id, phone_id) = (desk.remote.id(), phone.remote.id());
    assert_eq!(page(&phone, &desk_id), Some(DevicePage::Disconnect));

    phone.remote.clone().disconnect("another".into());
    assert!(phone.remote.active().is_some(), "tapped for a device that is not the one controlled anymore");
    phone.remote.clone().disconnect(desk_id.clone());
    assert!(phone.remote.active().is_none());
    assert_eq!(page(&phone, &desk_id), Some(DevicePage::Connect));
    phone.remote.clone().discover_active(false);
    phone.remote.clone().discover_active(true);
    relay.sim.pass(Duration::from_secs(30));
    assert!(phone.remote.active().is_none(), "opened again, the app leaves the desk alone");
    assert!(desk.ops.try_recv().is_err(), "the desk was told nothing");

    // Both play. The desk's music ends with nori on its screen: it does not take up the phone's.
    phone.playing(&["run1", "run2"], 0);
    desk.remote.clone().discover_active(true);
    desk.remote.clone().played(Playing { playing: false, position_ms: 9_000, index: Some(0), ..Default::default() });
    relay.sim.pass(Duration::from_secs(30));
    assert!(desk.remote.active().is_none());

    // Connect tapped as the desk just stopped: it is not sent the phone's music.
    phone.until("the desk paused", |r| r.devices().into_iter().find(|d| d.id == desk_id && d.state.as_ref().is_some_and(|s| !s.playing)));
    phone.remote.clone().connect(desk_id.clone());
    relay.sim.pass(Duration::from_secs(5));
    assert!(phone.remote.active().is_none() && desk.ops.try_recv().is_err());

    // Back home, while both play: the phone controls the desk, whose queue stays.
    desk.remote.clone().played(Playing { playing: true, position_ms: 9_000, index: Some(0), ..Default::default() });
    phone.until("the desk playing", |r| r.devices().into_iter().find(|d| d.id == desk_id && d.now.is_some()));
    phone.remote.clone().pick(Some(desk_id.clone()));
    let mirror = phone.until("the desk again", |r| r.active());
    assert_eq!(mirror.rows.iter().map(|r| r.song.id.as_str()).collect::<Vec<_>>(), ["h1", "h2"]);
    assert_eq!(phone.told(), Op::Pause);
    phone.remote.clone().played(Playing { playing: false, position_ms: 6_000, ..Default::default() });
    relay.sim.pass(Duration::from_secs(5));
    assert!(phone.remote.active().is_some(), "its own pause changes nothing");
    assert!(desk.ops.try_recv().is_err(), "nothing replaced the house's queue");
    assert!(phone.core.session.playlist(|p| p.ids().iter().map(|k| k.id.clone()).collect::<Vec<_>>()) == ["run1", "run2"], "its own queue waits here");

    // Disconnected and connected in one go, before the desk's word is back: connected it stays.
    phone.remote.clone().disconnect(desk_id.clone());
    phone.remote.clone().connect(desk_id.clone());
    relay.sim.pass(Duration::from_secs(30));
    assert!(phone.remote.active().is_some() && page(&phone, &desk_id) == Some(DevicePage::Disconnect));

    // Disconnected again, and connected from the other side this time.
    phone.remote.clone().disconnect(desk_id.clone());
    desk.remote.clone().played(Playing { playing: false, position_ms: 9_500, index: Some(0), ..Default::default() });
    phone.remote.clone().played(Playing { playing: true, position_ms: 7_000, index: Some(0), ..Default::default() });
    desk.until("the phone playing", |r| r.devices().into_iter().find(|d| d.id == phone_id && d.now.is_some()));
    assert_eq!(page(&desk, &phone_id), Some(DevicePage::Connect));
    desk.remote.clone().connect(phone_id);
    desk.until("the phone controlled", |r| r.active());
    relay.close();
}

/// Disconnecting holds after the app started again, and on a device that was away when it was chosen.
#[test]
fn devices_stay_disconnected_after_a_restart() {
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-apart");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["h1"], 0);
    desk.remote.clone().serve(true);
    let phone = Device::kept(&relay, &dir, DeviceKind::Phone, "Phone");
    phone.remote.clone().serve(true);
    phone.remote.clone().discover_active(true);
    phone.until("the desk followed", |r| r.active());
    phone.remote.clone().disconnect(desk.remote.id());
    relay.sim.settle();
    phone.remote.clone().stop();
    phone.core.session.settings.writer.flush();
    drop(phone);
    let phone = Device::kept(&relay, &dir, DeviceKind::Phone, "Phone");
    phone.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    phone.remote.clone().discover_active(true);
    phone.until("the desk listed", |r| r.devices().into_iter().find(|d| d.now.is_some()));
    relay.sim.pass(Duration::from_secs(30));
    assert!(phone.remote.active().is_none());
    relay.close();
}

/// The user's name for a device shows wherever remote control names it: the list, the mirror and what
/// the device renamed says it is.
#[test]
fn a_device_renamed_elsewhere_is_listed_and_mirrored_by_its_new_name() {
    let relay = Relay::new();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1"], 0);
    desk.remote.clone().serve(true);
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    phone.remote.clone().watch(true);
    phone.remote.clone().discover_active(true);
    phone.until("the desk followed", |r| r.active());
    let sync = &phone.group.as_ref().unwrap().0;
    assert!(sync.rename_device(desk.group_id(), "House".into()));
    phone.until("the new name in the player", |r| r.active().filter(|m| m.name == "House"));
    phone.until("the new name in the list", |r| r.devices().into_iter().find(|d| d.name == "House"));
    desk.until("its own new name", |r| (r.me().name == "House").then_some(()));
    let this = desk.group.as_ref().unwrap().0.this_device().unwrap();
    assert_eq!((this.name.as_str(), this.own_name.as_str(), this.chosen_name.as_deref()), ("House", "First", Some("House")));
    // The desk says its new name itself by now. Taken back, that is not what the phone goes on showing.
    desk.remote.clone().played(Playing { playing: true, position_ms: 90_000, ..Default::default() });
    relay.sim.settle();
    assert!(sync.rename_device(desk.group_id(), String::new()));
    phone.until("its own name again", |r| r.active().filter(|m| m.name == "First"));
    relay.close();
}

/// The server route is gone and the LAN announcement still carries the original name.
#[test]
fn a_device_renamed_over_lan_is_listed_and_mirrored_without_the_server() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let door = announced.0.lock().clone().expect("the door announced");
    relay.offline(&[&phone, &desk]);

    let sync = &phone.group.as_ref().unwrap().0;
    let own = sync.this_device().unwrap().own_name;
    assert!(sync.rename_device(phone.group_id(), "Kitchen".into()));
    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    let listed = desk.until("the name from the LAN greeting", |r| r.devices().into_iter().find(|d| d.nearby && d.name == "Kitchen"));
    desk.remote.clone().pick(Some(listed.id));
    desk.until("the phone mirrored by its chosen name", |r| r.active().filter(|m| m.name == "Kitchen"));

    // Only Desk is polling. Phone cannot send a greeting back through a door of its own.
    assert!(sync.rename_device(phone.group_id(), String::new()));
    desk.until("the serving device cleared its name", |r| r.active().filter(|m| m.name == own));
    assert!(sync.rename_device(phone.group_id(), "Studio".into()));
    desk.until("the serving device changed its name", |r| r.active().filter(|m| m.name == "Studio"));

    assert!(desk.group.as_ref().unwrap().0.rename_device(phone.group_id(), String::new()));
    desk.until("the original name in the mirror", |r| r.active().filter(|m| m.name == own));
    phone.until("the name cleared through the door", |_| sync.this_device().filter(|d| d.chosen_name.is_none()));
    relay.close();
}

/// Where the music plays, one answer for every client: another device mirrored outranks a plugin's
/// cast, which outranks this device; a jam guest's profile plays its jam; a host plays here.
#[test]
fn the_destination_ranks_mirror_cast_and_here() {
    use nori_core::destination::{destination, Casting, Destination};
    let speaker = || Some(Casting { device: "Speaker".into(), sink: true });
    assert_eq!(destination(None, None), Destination::Here { hosting: false }, "remote control off");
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
    let link = opened(&desk);
    assert_eq!(destination(Some(desk.remote.clone()), None), Destination::Here { hosting: true });
    let gus = Device::guest(&relay, link, "Gus");
    assert_eq!(destination(Some(gus.remote.clone()), None), Destination::Guest);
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
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    let desk = Device::found(&relay, ann(), DeviceKind::Desktop, "Desk", Some(Arc::new(Announced::default())));
    let other = nori_core::settings::SavedServer { id: "acct2".into(), url: SERVER.into(), ..Default::default() };
    let source = phone.core.clone().open_source(String::new(), other, relay.clone(), Default::default()).unwrap();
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
    // A direct press was waiting for its task before the phone forwarded the next one.
    let old = phone.client.clone().prepare_star(None, Starrable::Song, "a".into(), false, Arc::new(NoMarks)).unwrap();
    // Liked from the phone's player, starred on the desk: the phone's pages show it as well.
    assert!(phone.remote.clone().star_where_playing(nori_core::ItemKey::own("a"), true));
    relay.sim.run("delayed local press", old.send()).unwrap();
    assert_eq!(relay.asked_for("unstar"), 0, "the newer forwarded star wins");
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
fn active_discovery_waits_for_a_disconnected_player_to_return() {
    let relay = Relay::new();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1"], 0);
    desk.remote.clone().serve(true);
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let id = desk.remote.id();
    let playing = |r: &Remote| r.devices().into_iter().find(|d| d.id == id).and_then(|d| d.state).filter(|s| s.playing);
    phone.until("desk playing", playing);

    let (sync, net) = phone.group.as_ref().unwrap();
    net.drop_all();
    relay.sim.settle();
    assert_ne!(sync.state(), SyncState::Connected);
    assert!(playing(&phone.remote).is_some(), "the picker still lists the desk as last heard");
    phone.remote.clone().discover_active(true);
    assert!(phone.remote.active().is_none(), "a cached playing state cannot take over the controls");
    phone.until("the desk playing again after reconnect", |r| r.active().filter(|m| m.id == id && m.playing));
    relay.close();
}

#[test]
fn active_discovery_uses_lan_without_a_relay() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let desk = Device::found(&relay, ann(), DeviceKind::Desktop, "Desk", Some(announced.clone()));
    desk.playing(&["s1", "s2"], 1);
    desk.remote.clone().serve(true);
    let browsing = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(browsing.clone()));
    // Announced as the group's devices sign now, with the phone in it.
    let door = announced.0.lock().clone().unwrap();
    relay.offline(&[&desk, &phone]);
    let said = relay.sim.now_us();
    desk.remote.clone().played(Playing { playing: true, position_ms: 10_000, rate: 1.25, ..Default::default() });
    relay.sim.pass(Duration::from_secs(40));
    phone.remote.clone().discover_active(true);
    assert!(browsing.1.load(Ordering::Relaxed));
    phone.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    let mirror = phone.until("the playing LAN device", |r| r.active());
    let now = relay.sim.now_us();
    assert_eq!(mirror.position_at(now), 10_000 + (now - said) / 800, "the song started before discovery");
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
            desk.remote.clone().send(phone.remote.id(), Op::Transfer { to: desk.remote.id(), listen_handoff: true, sources: Vec::new(), takes_jam: true });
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
        assert!(phone.core.session.scrobble_playing(false, now, nori_core::db::now_ms()).is_none());
        desk.core.session.scrobble_track(Some(ItemKey::own("long")), TrackChange::Moved, true, now, nori_core::db::now_ms(), 0);
        let donor = phone.core.session.scrobble_track(None, TrackChange::Ended, false, now, nori_core::db::now_ms(), 0);
        let receiver = desk.core.session.scrobble_track(None, TrackChange::Ended, false, now + heard, nori_core::db::now_ms() + heard, 0);
        assert_eq!(donor.counted, None, "the old device no longer owns the listen");
        assert_eq!(receiver.counted.map(|s| s.id).as_deref(), Some("long"), "time heard on both devices qualifies");
        assert_eq!(receiver.counted_at, started, "the original start belongs to the same listen");
        phone.core.session.settings.writer.flush();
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
    let mut prefs = session.settings.current().unwrap();
    prefs.crossfade_sec = 6;
    session.settings.put(prefs);
    phone.playing(&["s1", "s2", "s1", "s3"], 1);
    session.window();
    let entries = session.playlist(|p| p.seqs().to_vec());
    let plan = session.planner.plan_for(&ItemKey::own("s1"), entries[0]).expect("a crossfade out of s1");
    let later = session.planner.plan_for(&ItemKey::own("s1"), entries[2]).unwrap();
    assert_eq!(later.incoming_id, ItemKey::own("s3"));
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

    desk.remote.clone().send(phone.remote.id(), Op::Transfer { to: desk.remote.id(), listen_handoff: true, sources: Vec::new(), takes_jam: true });
    let queue = desk.told();
    desk.took(&queue);
    match queue {
        Op::Replace { index, position_ms, mix, .. } => {
            assert_eq!(index, 0, "the song mixed out of goes on");
            assert!((197_000..198_000).contains(&position_ms), "where it was heard, at {position_ms}");
            assert_eq!(mix.map(|m| (m.from, m.into)), Some((0, "s2".to_string())));
        }
        op => panic!("{op:?}"),
    }
    desk.core.session.window();
    let first = desk.core.session.playlist(|p| p.seqs()[0]);
    assert_eq!(desk.core.session.planner.plan_for(&ItemKey::own("s1"), first), Some(plan), "the desk mixes on by the phone's plan");
    relay.close();
}

#[test]
fn two_devices_control_each_other_through_their_group() {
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
    desk.remote.clone().send(phone_id.clone(), Op::Transfer { to: desk.remote.id(), listen_handoff: true, sources: Vec::new(), takes_jam: true });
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

#[test]
fn a_request_that_starts_an_empty_jam_keeps_its_credit_off_later_copies() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    let gus = Device::guest(&relay, opened(&host), "Gus");
    gus.remote.clone().watch(true);
    gus.until("the jam", |r| r.jam_view().filter(|v| v.members.len() == 2));
    let song = Song { id: "s5".into(), title: "Blue".into(), ..Default::default() };
    gus.remote.clone().jam_act(Op::Request { song: song.clone() });
    let pending = host.until("the request", |r| r.jam_view()?.pending.first().cloned());
    host.remote.clone().jam_act(Op::Decide { request: pending.request, accept: true });
    assert_eq!(host.told(), Op::Add { songs: vec![song.clone()], next: false });

    let queue = &host.core.session;
    queue.register(vec![song]);
    queue.take(0, vec![ItemKey::own("s5")], vec![Hand::Last]);
    assert_eq!(queue.playlist(|p| p.hand(0)), Hand::No, "the first batch can shuffle");
    // The host queues another copy before the next playback report.
    queue.take(1, vec![ItemKey::own("s5")], vec![Hand::Last]);
    host.remote.clone().played(Playing { playing: true, index: Some(0), ..Default::default() });
    let added = host.remote.jam_added();
    assert_eq!(added.get(&0).map(String::as_str), Some("Gus"));
    assert!(!added.contains_key(&1));
    gus.until("the first copy credited", |r| (r.jam_added() == added).then_some(()));
    queue.remove(0, 1);
    assert!(host.remote.jam_added().is_empty(), "only the host's copy remains");
    relay.close();
}

#[test]
fn a_jam_takes_requests_through_its_host() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2"], 0);
    let link = opened(&host);
    assert!(link.starts_with("https://app.nori.fm/jam#s=https%3A%2F%2Fsync.nori.fm&k=") && link.contains("&h="), "{link}");
    assert_eq!(host.remote.jam_start(), JamStart::Hosting);
    assert_eq!(host.sim.run("started again", host.remote.clone().jam_open()).unwrap(), None, "one jam at a time");

    let guest_of = |name: &str, invite: String| {
        let d = Device::guest(&relay, invite, name);
        d.remote.clone().watch(true);
        d
    };
    let gus = guest_of("Gus", link.replace("nori.fm", "norifm.com"));
    let dee = guest_of("Dee", link.clone());

    let view = gus.until("the host's queue", |r| r.jam_view().filter(|v| v.queue.is_some() && v.members.len() == 3));
    assert!(!view.hosting);
    assert_eq!(view.queue.unwrap().entries.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["s1", "s2"]);
    // The guests enter on their own threads: either may be heard first.
    let mut roles: Vec<(String, Role)> = view.members.iter().map(|m| (m.name.clone(), m.role)).collect();
    roles.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(roles, [("Dee".to_string(), Role::Guest), ("Gus".into(), Role::Guest), ("Host".into(), Role::Host)]);
    let dee_id = view.members.iter().find(|m| m.name == "Dee").unwrap().id.clone();

    // The host makes Dee an admin.
    host.remote.clone().jam_act(Op::Promote { member: dee_id, admin: true });
    dee.until("Dee's role", |r| r.jam_view().filter(|v| v.members.iter().any(|m| m.name == "Dee" && m.role == Role::Admin)));

    assert!(!view.remote_songs);
    host.remote.clone().jam_remote_songs_offered();
    host.until("external providers detected", |r| r.jam_view().filter(|j| j.remote_songs_offered));
    host.remote.clone().jam_remote_songs(true);
    gus.until("provider permission", |r| r.jam_view().filter(|v| v.remote_songs));

    // A guest's provider song waits, untouched, until an admin accepts it.
    let wish = Song { id: "ext-deezer-song-9".into(), title: "Wish".into(), is_external: true, ..Default::default() };
    gus.remote.clone().jam_act(Op::Request { song: wish.clone() });
    let pending = dee.until("the request", |r| r.jam_view().and_then(|v| v.pending.first().cloned()));
    assert!(pending.provider && pending.from_name == "Gus");
    assert!(host.ops.try_recv().is_err(), "not queued yet");

    // Dee's own request goes straight in.
    let blue = Song { id: "s5".into(), title: "Blue".into(), ..Default::default() };
    dee.remote.clone().jam_act(Op::Request { song: blue.clone() });
    assert_eq!(host.told(), Op::Add { songs: vec![blue.clone()], next: false });

    // What the host plays, as a guest's player shows it: the song, the queue around it, who added each.
    host.core.session.register(vec![blue]);
    host.core.session.take(2, vec![ItemKey::own("s5")], vec![Hand::Last]);
    let said_before = relay.sim.now_us();
    host.remote.clone().played(Playing { playing: true, position_ms: 9_000, index: Some(0), ..Default::default() });
    let m = gus.until("the host's queue in Gus's player", |r| r.jam_playing().filter(|m| m.rows.len() == 3));
    assert_eq!(m.rows.iter().map(|r| r.song.id.as_str()).collect::<Vec<_>>(), ["s1", "s5", "s2"], "requests play before the host's list resumes");
    assert_eq!((m.name.as_str(), m.at, m.playing), ("Host", Some(0), true));
    assert_eq!((m.next, m.previous), (None, None), "a guest's skips reach nowhere");
    let admin = dee.until("the host's queue in Dee's player", |r| r.jam_playing().filter(|m| m.rows.len() == 3));
    assert_eq!((admin.next, admin.previous), (Some(1), None), "an admin's skip the host's queue");
    let latest = 9_000 + (relay.sim.now_us() - said_before) / 1_000;
    assert!((9_000..=latest).contains(&m.position_ms), "the published position advances from the report: {} outside 9000..={latest}", m.position_ms);
    assert_eq!(gus.remote.jam_added().get(&1).map(String::as_str), Some("Dee"));
    assert!(host.remote.jam_playing().is_none(), "the host plays it itself");

    dee.remote.clone().jam_act(Op::Decide { request: pending.request, accept: true });
    assert_eq!(host.told(), Op::Add { songs: vec![wish], next: false });
    gus.until("the request gone", |r| r.jam_view().filter(|v| v.pending.is_empty()));
    host.core.session.take(3, vec![ItemKey::own("ext-deezer-song-9")], vec![Hand::Last]);
    let added = host.remote.jam_added();
    assert_eq!(added.get(&2).map(String::as_str), Some("Gus"), "added by who asked, not who accepted");
    assert_eq!(added.get(&1).map(String::as_str), Some("Dee"));
    assert_eq!(added.len(), 2, "the host's own songs are nobody's: {added:?}");

    // Auto-accept appends a guest's pick even when they asked to play it next.
    assert!(!host.remote.jam_view().unwrap().auto_accept);
    host.remote.clone().jam_auto_accept(true);
    assert!(host.remote.jam_view().unwrap().auto_accept);
    let pick = Song { id: "s6".into(), title: "Green".into(), ..Default::default() };
    gus.remote.clone().jam_add(vec![pick.clone()], true);
    assert_eq!(host.told(), Op::Add { songs: vec![pick], next: false });
    host.core.session.take(4, vec![ItemKey::own("s6")], vec![Hand::Last]);
    assert_eq!(host.remote.jam_added().get(&3).map(String::as_str), Some("Gus"));
    assert!(host.remote.jam_view().unwrap().pending.is_empty());
    // A second copy must not overwrite the first guest's credit, even when it moves.
    gus.remote.clone().jam_add(vec![Song { id: "s5".into(), ..Default::default() }], false);
    assert!(matches!(host.told(), Op::Add { .. }));
    host.core.session.take(5, vec![ItemKey::own("s5")], vec![Hand::Last]);
    host.remote.clone().played(Playing { playing: true, index: Some(0), ..Default::default() });
    assert_eq!(host.remote.jam_added()[&1], "Dee");
    assert_eq!(host.remote.jam_added()[&4], "Gus");
    host.core.session.move_range(4, 5, 1);
    host.remote.clone().played(Playing { playing: true, index: Some(0), ..Default::default() });
    gus.until("the two requests after moving one", |r| {
        let added = r.jam_added();
        (added.get(&1)?.as_str() == "Gus" && added.get(&2)?.as_str() == "Dee").then_some(())
    });
    host.remote.clone().jam_auto_accept(false);

    // A station a guest names comes without the address it gave: the host would open any this device reaches.
    let station = Song { id: "radio:9".into(), title: "FM 4".into(), path: Some("http://192.168.0.1/".into()), ..Default::default() };
    dee.remote.clone().jam_act(Op::Request { song: station.clone() });
    assert_eq!(host.told(), Op::Add { songs: vec![Song { path: None, ..station }], next: false });

    // Even an admin cannot install a public address through undo.
    dee.remote.clone().jam_act(Op::Restore { song: public_song(), index: 0 });
    assert_eq!(dee.until("the share refused", |r| r.jam_view().and_then(|v| v.refused)), Refusal::NotAllowed);
    assert!(host.ops.try_recv().is_err());

    // A guest cannot accept, and is told.
    gus.remote.clone().jam_act(Op::Request { song: Song { id: "s4".into(), ..Default::default() } });
    let pending = gus.until("Gus's second request", |r| r.jam_view().and_then(|v| v.pending.first().cloned()));
    gus.remote.clone().jam_act(Op::Decide { request: pending.request, accept: true });
    assert_eq!(gus.until("the refusal", |r| r.jam_view().and_then(|v| v.refused)), Refusal::NotAllowed);

    host.remote.clone().jam_close();
    assert_eq!(host.remote.jam_start(), JamStart::Offered);
    assert!(host.remote.jam_added().is_empty(), "no jam, no names");
    assert!(host.remote.jam_view().is_none(), "the host is in no jam once it ended it");

    let provider_asked: Vec<String> = relay.asked().into_iter().filter(|a| a.contains("ext-")).collect();
    assert!(provider_asked.is_empty(), "the relay never looked the provider song up: {provider_asked:?}");
    relay.close();
}

/// What a device's mDNS announces, by service.
#[derive(Default)]
struct NearbyHeard(Mutex<Vec<(nori_core::sync::NearbyService, Option<nori_core::sync::NearbyAnnouncement>)>>);

impl nori_core::sync::Nearby for NearbyHeard {
    fn announce(&self, service: nori_core::sync::NearbyService, what: Option<nori_core::sync::NearbyAnnouncement>) {
        self.0.lock().push((service, what));
    }
    fn browse(&self, _: nori_core::sync::NearbyService, _: bool) {}
}

#[test]
fn a_jam_shown_to_people_nearby_is_announced_only_while_it_runs() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    let heard = Arc::new(NearbyHeard::default());
    host.group.as_ref().unwrap().0.nearby_with(heard.clone());
    let jams = || heard.0.lock().iter().filter(|(s, _)| *s == nori_core::sync::NearbyService::Jam).map(|(_, a)| a.clone()).collect::<Vec<_>>();
    host.playing(&["s1"], 0);
    let link = opened(&host);
    assert!(jams().is_empty() && !host.remote.jam_view().unwrap().nearby, "off unless the host turns it on");
    host.remote.clone().jam_nearby(true);
    assert!(host.remote.jam_view().unwrap().nearby);
    let [Some(shown)] = &jams()[..] else { panic!("announced once: {:?}", jams()) };
    let txt: String = shown.txt.iter().map(|t| t.value.as_str()).collect();
    assert!(txt.contains(&link) && txt.contains("Host"), "its invite and its host's name: {txt}");
    host.remote.clone().jam_close();
    assert_eq!(jams().last(), Some(&None), "withdrawn when the jam ends");
    host.remote.clone().jam_nearby(true);
    assert_eq!(jams().len(), 2, "no jam, nothing to show");
}

#[test]
fn a_host_that_stops_serving_still_shows_its_jams_queue() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.remote.clone().serve(true);
    host.playing(&["s1", "s2"], 0);
    opened(&host);
    host.until("the queue", |r| r.jam_view()?.queue);
    host.remote.clone().serve(false);
    let queue = host.remote.jam_view().and_then(|v| v.queue).map(|q| q.entries.len());
    assert_eq!(queue, Some(2));

    // Serving again, the group hears its state anew though nothing but time moved.
    let watcher = Puppet::new(&relay, "watcher");
    // The host's words reach the room late, so it may come in after the watcher said who it is: the
    // watcher answers the host's question, as a device does.
    eventually(&relay, "the host in the room", || watcher.heard.lock().iter().any(|s| matches!(s, GroupSaid::Here { member, .. } if member.id == host.remote.id())));
    watcher.opened(&watcher.profile.clone());
    host.remote.clone().serve(true);
    eventually(&relay, "the host's state said again", || watcher.heard.lock().iter().any(|s| matches!(s, GroupSaid::Here { member, .. } if member.id == host.remote.id() && member.state.is_some())));
    relay.close();
}

/// Paused, with nothing on its screen, on a metered network, a device says nothing and still hears what
/// another device of its group asks of it at once.
#[test]
fn out_of_sight_on_mobile_data_a_paused_device_hears_its_group() {
    let relay = Relay::new();
    relay.metered.store(true, Ordering::Relaxed);
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().played(Playing { playing: false, position_ms: 5_000, volume: Some(40), ..Default::default() });
    phone.remote.clone().serve(true);
    desk.remote.clone().serve(true);
    let id = phone.remote.id();
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == id));
    phone.remote.clone().sight(Sight::Nothing);
    let said = phone.billed();
    relay.sim.pass(Duration::from_secs(400));
    assert_eq!(phone.billed(), said, "nothing said while it waits");
    desk.remote.clone().send(id, Op::Play);
    relay.sim.pass(Duration::from_secs(1));
    assert_eq!(phone.ops.try_recv().ok(), Some(Op::Play), "asked to play, it hears within a second");
    phone.remote.stop();
    desk.remote.stop();
    relay.close();
}

#[test]
fn library_discovery_follows_the_foreground_while_playing() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    let _desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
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
fn a_late_mirrored_like_cannot_reverse_an_accepted_unstar() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let desk = Device::found(&relay, ann(), DeviceKind::Desktop, "Desk", Some(announced.clone()));
    desk.playing(&["a", "b"], 0);
    desk.remote.clone().serve(true);
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    relay.offline(&[&desk, &phone]);
    relay.door_late.store(true, Ordering::Relaxed);
    let door = announced.0.lock().clone().unwrap();
    phone.remote.clone().discover_active(true);
    phone.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    phone.until("the desk mirrored", |r| r.active().filter(|m| m.rows.len() == 2));

    for id in ["a", "b"] {
        let key = ItemKey::own(id);
        relay.sim.run("like on the desk", desk.client.star(Starrable::Song, id.into(), true, Arc::new(NoMarks))).unwrap();
        assert_eq!(phone.remote.mirrored_starred(&key), Some(false));

        // Both the car library and a plugin can write directly while the phone mirrors the desk.
        let (reply, held) = futures_channel::oneshot::channel();
        *relay.unstar_reply.lock() = Some(held);
        let mut remove = std::pin::pin!(async {
            if id == "a" {
                phone.client.clone().star_in(None, Starrable::Song, id.into(), false, Arc::new(NoMarks)).await
            } else {
                phone.client.star(Starrable::Song, id.into(), false, Arc::new(NoMarks)).await
            }
        });
        assert!(futures_util::FutureExt::now_or_never(remove.as_mut()).is_none());
        assert!(relay.unstar_reply.lock().is_none(), "the server took the unstar");
        phone.until("the older like in the poll", |r| r.mirrored_starred(&key).filter(|on| *on));
        assert!(!phone.core.starred(Starrable::Song, id, true), "still unstarred while the reply is held");
        reply.send(()).unwrap();
        relay.sim.run("unstar reply", remove).unwrap();
        relay.sim.pass(Duration::from_secs(30));
        assert!(!phone.core.starred(Starrable::Song, id, true), "phone kept the unstar");
        assert!(!desk.core.starred(Starrable::Song, id, true), "desk received the unstar");
        assert_eq!(phone.remote.mirrored_starred(&key), Some(false));
    }
    assert_eq!((relay.asked_for("star"), relay.asked_for("unstar")), (2, 2));
    relay.close();
}

#[test]
fn nearby_favorites_update_without_playback_commands() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.remote.clone().serve(true);
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let door = announced.0.lock().clone().expect("the door announced");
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
fn nearby_devices_need_no_server() {
    let relay = Relay::new();
    let ann = |password: &str| ServerConfig { url: SERVER.into(), user: "ann".into(), password: password.into(), ..Default::default() };
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann("pw"), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let door = announced.0.lock().clone().expect("the door announced");
    let txt = || door.txt.clone();

    // A device of another group on the network does not list the door.
    let other = Device::new(&relay, ServerConfig { user: "bob".into(), ..ann("pw") }, DeviceKind::Desktop, "Bob");
    other.remote.clone().watch(true);
    other.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, txt());
    assert!(other.remote.devices().is_empty());

    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, txt());
    let seen = desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.state.is_some()));
    assert!(seen.nearby && seen.name == "Phone");
    let said = desk.billed();
    desk.remote.clone().send(seen.id.clone(), Op::Pause);
    assert_eq!(phone.told(), Op::Pause);
    assert_eq!(desk.billed(), said, "the command went to the door, not the sync server");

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

    // Its word comes late through the door; the sync server's clock, which both know, says when it was
    // heard.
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

    // A device of the same account in another group is not shown the door.
    let stranger = Device::new(&relay, ann("old"), DeviceKind::Desktop, "Old");
    stranger.remote.clone().watch(true);
    stranger.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, txt());
    assert!(stranger.remote.devices().is_empty(), "the announced group tag differs");
}

/// mDNS says a door went away of a device still there (an announcement missed while the network slept):
/// the device mirrored through it stays mirrored while its door answers, and goes once it does not.
#[test]
fn a_mirrored_door_whose_announcement_went_stays_while_it_answers() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let door = announced.0.lock().clone().expect("the door announced");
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

#[test]
fn closing_and_reopening_the_picker_discards_the_first_poll() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let door = announced.0.lock().clone().unwrap();
    relay.offline(&[&desk, &phone]);
    relay.door_late.store(true, Ordering::Relaxed);
    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    relay.sim.settle();
    desk.remote.clone().watch(false);
    relay.door_late.store(false, Ordering::Relaxed);
    phone.remote.clone().played(Playing { playing: false, position_ms: 9_000, ..Default::default() });
    desk.remote.clone().watch(true);
    let state = |r: &Remote| r.devices().into_iter().find(|d| d.nearby)?.state;
    desk.until("the newer poll", |r| state(r).filter(|s| !s.playing));
    relay.sim.pass(Duration::from_millis(300));
    assert!(!state(&desk.remote).unwrap().playing, "the first poll undid a pause");
    relay.close();
}

/// A door whose announcement went that nothing follows leaves the devices at once.
#[test]
fn a_door_whose_announcement_went_leaves_the_picker_once_closed() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.until("playing through the group", |r| r.devices().into_iter().find(|d| d.state.as_ref().is_some_and(|s| s.playing)));
    let door = announced.0.lock().clone().expect("the door announced");
    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, door.txt.clone());
    desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.state.is_some()));

    phone.remote.clone().played(Playing { playing: false, position_ms: 9_000, ..Default::default() });
    desk.until("the pause through the door", |r| r.devices().into_iter().find(|d| d.nearby && d.state.as_ref().is_some_and(|s| !s.playing)));
    desk.remote.clone().lan_lost(door.name.clone());
    let nearby = || desk.remote.devices().into_iter().map(|d| (d.id, d.nearby)).collect::<Vec<_>>();
    assert_eq!(nearby(), [(phone.remote.id(), true)], "nearby while the open picker follows it");
    desk.remote.clone().watch(false);
    assert_eq!(nearby(), [(phone.remote.id(), false)], "no longer nearby once nothing follows it, listed through the group");
    desk.remote.clone().discover_active(true);
    assert!(!desk.remote.mirroring(), "losing the door undid a pause");
    assert!(!desk.remote.devices().into_iter().find(|d| d.id == phone.remote.id()).unwrap().state.unwrap().playing);
    relay.close();
}

/// A mirrored device's playhead runs on by the sync server's clock, which both devices know: nothing is
/// said for it, on screen or off.
#[test]
fn a_mirrored_playhead_runs_on_without_a_message() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().watch(false);
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored whole, playing", |r| r.active().filter(|m| m.playing && m.rows.len() == 2));
    let said = (desk.billed(), phone.billed());
    for sight in [Sight::Screen, Sight::Notification, Sight::Screen] {
        desk.remote.clone().sight(sight);
        relay.sim.pass(Duration::from_secs(60));
    }
    assert_eq!((desk.billed(), phone.billed()), said, "a minute each, on screen and off");
    let now = relay.sim.now_us();
    let shown = desk.remote.active().unwrap().position_at(now);
    assert!((185_000..=186_000).contains(&shown), "three minutes on from 5 s: {shown}");
    relay.close();
}

/// Nothing shows the mirrored device: what it says still arrives, and nothing is asked of it.
#[test]
fn a_mirrored_device_out_of_sight_is_asked_nothing() {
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
    desk.until("the phone mirrored whole, paused", |r| r.active().filter(|m| !m.playing && m.rows.len() == 2));

    desk.remote.clone().sight(Sight::Nothing);
    let said = desk.billed();
    phone.remote.clone().played(Playing { playing: true, position_ms: 5_000, ..Default::default() });
    desk.until("the phone playing", |r| r.active().filter(|m| m.playing));
    relay.sim.pass(Duration::from_secs(60));
    assert_eq!(desk.billed(), said, "the desk said nothing");
    desk.remote.clone().sight(Sight::Screen);
    relay.close();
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

    // Gone: no longer followed, and another device's news asks nothing of the desk.
    phone.remote.clone().serve(false);
    desk.until("the phone gone", |r| r.active().is_none().then_some(()));
    assert!(!desk.remote.mirroring());
    let other = Device::account(&relay, DeviceKind::Phone, "Other");
    other.playing(&["s1"], 0);
    other.remote.clone().serve(true);
    desk.until("the other device", |r| r.devices().into_iter().find(|d| d.name == "Other"));
    let said = desk.billed();
    other.remote.clone().played(Playing { playing: false, position_ms: 9_000, ..Default::default() });
    desk.until("its news", |r| r.devices().into_iter().find(|d| d.name == "Other").and_then(|d| d.state).filter(|s| !s.playing));
    assert_eq!(desk.billed(), said, "the desk says nothing with nothing to follow");
    relay.close();
}

#[test]
fn a_page_past_the_end_of_a_queue_that_shrank_is_empty() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Puppet::new(&relay, "desk");
    phone.playing(&["s1", "s2", "s3"], 0);
    phone.remote.clone().serve(true);
    let asked = Body::Command { id: 1, jam: None, op: Box::new(Op::Page { from: 10, count: 50, waits: true, since: None }) };
    desk.say(Some(&phone), GroupSaid::Event { from: "desk".into(), to: phone.remote.id(), body: asked, at: None });
    eventually(&relay, "an empty page", || desk.heard.lock().iter().any(|s| matches!(s, GroupSaid::Event { body: Body::Page { from: 10, entries, .. }, .. } if entries.is_empty())));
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
    let say = || phone.remote.clone().played(Playing { playing: true, position_ms: 5_000, index: None, volume: Some(40), ..Default::default() });
    say();
    let shorter = desk.until("the removal", |r| r.active().filter(|m| m.rows.len() == 4));
    assert!(m.rows[3].sequence.is_some());
    assert_eq!(shorter.rows[2].sequence, m.rows[3].sequence);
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
    say();
    let restored = desk.until("the undo", |r| r.active().filter(|m| m.rows.len() == 5));
    assert_eq!(restored.rows[3].sequence, m.rows[3].sequence);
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

/// How the phone's queue plays on (AutoMix, autofill) shows on the desk controlling it as it is set there, and
/// the desk sets it: seen at once, done by the phone. No other setting of the phone's can be set from the desk.
#[test]
fn a_device_sets_how_the_queue_it_controls_plays_on() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let set = |d: &Device, name: &str, value: &str| assert!(d.core.session.settings.edit_by_name(name, value).is_some(), "{name}={value}");
    let modes = |auto_mix: &str, auto_fill: &str| Some(nori_core::settings_model::QueueModes { auto_mix: auto_mix.into(), auto_fill: auto_fill.into() });
    let mode = |name: &str, value: &str| Op::QueueMode { name: name.into(), value: value.into() };
    for d in [&phone, &desk] {
        set(d, "autoMix", "OFF");
        set(d, "autoFill", "SONGS");
    }
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    desk.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone's settings", |r| r.active().filter(|m| m.modes == modes("OFF", "SONGS")));

    set(&phone, "autoMix", "DJ");
    desk.until("AutoMix turned on on the phone", |r| r.active().filter(|m| m.modes == modes("DJ", "SONGS")));

    desk.remote.clone().send(phone_id.clone(), mode("autoFill", "OFF"));
    assert_eq!(desk.remote.active().unwrap().modes, modes("DJ", "OFF"), "shown at once");
    assert_eq!(phone.told(), mode("autoFill", "OFF"));
    // The phone's next state says it was done, before its player has set it.
    phone.remote.clone().volume_changed(Some(41));
    let said = desk.until("the phone's answer", |r| r.active().filter(|m| m.volume == Some(41)));
    assert_eq!(said.modes, modes("DJ", "OFF"), "the pick stays until the phone shows it");
    set(&phone, "autoFill", "OFF");
    phone.remote.clone().played(Playing { playing: true, position_ms: 6_000, index: None, volume: Some(40), ..Default::default() });
    assert_eq!(desk.core.session.settings.prefs(nori_core::settings_model::queue_modes), modes("OFF", "SONGS").unwrap(), "the desk's own stay");

    for op in [mode("autoMix", "LOUD"), mode("theme", "DARK")] {
        desk.remote.clone().send(phone_id.clone(), op);
    }
    desk.until("the refusal", |r| r.active().filter(|m| m.refused == Some(Refusal::Unknown) && m.modes == modes("DJ", "OFF")));
    desk.remote.clone().send(phone_id.clone(), Op::Pause);
    assert_eq!(phone.told(), Op::Pause, "neither reached the player");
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
    let own = |d: &Device| d.core.session.settings.prefs(nori_core::settings_model::queue_modes);
    assert!(phone.core.session.settings.edit_by_name("autoMix", "DJ").is_some());
    assert_ne!(own(&phone), own(&desk));

    phone.remote.clone().hand_over(desk_id.clone());
    assert_eq!(song(&phone.remote).as_deref(), Some("p2"));
    assert_eq!(phone.remote.active().unwrap().modes, Some(own(&desk)), "its queue plays on as the desk is set, not as the phone was");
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

/// A phone taking the queue can change its mind before it arrives, for instance by
/// playing something of its own. Only an explicit refusal brings playback back.
#[test]
fn a_refused_handoff_returns_the_controls_to_the_sender() {
    use nori_core::scrobble::TrackChange;

    for paused in [false, true] {
        let relay = Relay::new();
        let desk = mine(&relay, DeviceKind::Desktop, "Desk");
        let phone = Puppet::new(&relay, "phone");
        desk.playing(&["s1"], 0);
        desk.until("the phone", |r| {
            phone.here(DeviceState { seq: 1, ..Default::default() });
            r.devices().into_iter().find(|d| d.id == "phone" && d.state.is_some())
        });
        let started = nori_core::db::now_ms() - 60_000;
        desk.core.session.scrobble_track(Some(ItemKey::own("s1")), TrackChange::Moved, true, relay.sim.now_us() / 1_000 - 60_000, started, 0);
        let op = Op::Transfer { to: "phone".into(), listen_handoff: true, sources: Vec::new(), takes_jam: true };
        phone.say(Some(&desk), GroupSaid::Event { from: "phone".into(), to: desk.remote.id(), body: Body::Command { id: 7, jam: None, op: Box::new(op) }, at: None });
        pauses(&desk);
        let (from, id, _) = relay.sim.until("the queue", || phone.commands().into_iter().find(|(_, _, op)| matches!(op, Op::Replace { transfer: Some(7), .. })));
        if paused {
            desk.remote.clone().send("phone".into(), Op::Pause);
        }
        phone.say(Some(&desk), GroupSaid::Event { from: "phone".into(), to: from, body: Body::Ack { id, refusal: Some(Refusal::Stale) }, at: None });
        desk.until("refused", |r| r.devices().into_iter().find(|d| d.id == "phone" && d.refused == Some(Refusal::Stale)));
        assert!(desk.remote.active().is_none(), "the phone never took this queue");
        if !paused {
            assert_eq!(desk.told(), Op::Play);
        }
        assert!(desk.ops.try_recv().is_err(), "a later pause wins");
        let now = relay.sim.now_us() / 1_000;
        assert!(desk.core.session.scrobble_playing(true, now, nori_core::db::now_ms()).is_none());
        let left = desk.core.session.scrobble_track(None, TrackChange::Ended, false, now + 40_000, started + 100_000, 0);
        assert_eq!((left.counted.map(|s| s.id), left.counted_at), (Some("s1".into()), started));
        desk.core.session.settings.writer.flush();
        let history = desk.core.history_recent(10, None, true).unwrap().0;
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].started_ms, started);
        assert!(history[0].heard_ms >= 100_000);
        relay.close();
    }
}

/// The controller may see a valid destination that the device playing the queue
/// can't reach or can't use with that source.
#[test]
fn a_refused_move_from_another_device_keeps_controlling_that_device() {
    for speaker in [false, true] {
        let relay = Relay::new();
        let tablet = mine(&relay, DeviceKind::Phone, "Tablet");
        let desk = mine(&relay, DeviceKind::Desktop, "Desk");
        let phone = Puppet::new(&relay, "phone");
        let playing = DeviceState { instance: Some(1), seq: 1, playing: true, index: Some(0), len: 1, ..Default::default() };
        tablet.until("both", |r| {
            phone.here(playing.clone());
            (r.devices().iter().filter(|d| d.state.is_some()).count() == 2).then_some(())
        });
        tablet.remote.clone().pick(Some("phone".into()));
        tablet.until("the phone shown", |r| r.active().filter(|m| m.id == "phone" && m.playing));
        relay.sim.pass(Duration::from_secs(5));
        let dest = desk.remote.id();
        if speaker {
            tablet.remote.clone().cast_on(speaker_via(dest.clone()));
        } else {
            tablet.remote.clone().pick(Some(dest.clone()));
        }
        let (from, id, _) = relay.sim.until("the move", || phone.commands().into_iter().find(|(_, _, op)| matches!(op, Op::Transfer { to, .. } if to == &dest)));
        // Neither another command from the phone nor a local edit is the incoming queue.
        let volume = Op::Volume { percent: 42 };
        phone.say(Some(&desk), GroupSaid::Event { from: "phone".into(), to: dest.clone(), body: Body::Command { id: 8, jam: None, op: Box::new(volume.clone()) }, at: None });
        assert_eq!(desk.told(), volume);
        desk.queued(&["parked"]);
        tablet.until("the unrelated edit", |r| r.devices().into_iter().find(|d| d.id == dest && d.state.as_ref().is_some_and(|s| s.len == 1)));
        phone.say(Some(&tablet), GroupSaid::Event { from: "phone".into(), to: from, body: Body::Ack { id, refusal: Some(Refusal::OtherSource) }, at: None });
        tablet.until("the refusal", |r| r.devices().into_iter().find(|d| d.refused == Some(Refusal::OtherSource)));
        assert_eq!(tablet.remote.active().unwrap().id, "phone");
        assert!(tablet.remote.devices().iter().any(|d| d.id == dest && d.refused == Some(Refusal::OtherSource)));
        assert!(tablet.ops.try_recv().is_err(), "a controller never plays this queue");
        relay.sim.pass(Duration::from_secs(4));
        assert!(desk.ops.try_recv().is_err(), "a refused transfer must not cast the desk's old queue");
        relay.close();
    }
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

#[test]
fn hand_offs_in_a_circle_are_followed_once() {
    let relay = Relay::new();
    let (phone, laptop) = (Puppet::new(&relay, "phone"), Puppet::new(&relay, "laptop"));
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.remote.clone().watch(true);
    let entries = vec![nori_remote::wire::Entry { index: 0, id: "s1".into(), duration: 200, ..Default::default() }];
    let handed = |to: &str| DeviceState { instance: Some(1), seq: 2, index: Some(0), len: 1, entries: entries.clone(), handed_to: Some(to.into()), ..Default::default() };
    phone.here(handed("laptop"));
    laptop.here(handed("phone"));
    desk.until("both", |r| (r.devices().iter().filter(|d| d.state.is_some()).count() == 2).then_some(()));
    desk.remote.clone().pick(Some("phone".into()));
    assert_eq!(desk.remote.active().map(|m| m.id), Some("laptop".to_string()));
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
    // The phone's state is on its way as the desk sends.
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
fn an_old_playing_state_cannot_undo_a_pause_on_discovery() {
    let relay = Relay::new();
    let phone = Puppet::new(&relay, "phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.remote.clone().discover_active(true);
    let paused = DeviceState { seq: 2, index: Some(0), ..Default::default() };
    phone.here(paused.clone());
    desk.until("the paused phone", |r| r.devices().into_iter().find(|d| d.id == phone.id));
    phone.here(DeviceState { seq: 1, playing: true, ..paused });
    relay.sim.settle();
    assert!(!desk.remote.mirroring(), "a late update started following a paused phone");
    assert_eq!(desk.remote.devices().into_iter().find(|d| d.id == phone.id).unwrap().state.unwrap().seq, 2);
    relay.close();
}

#[test]
fn a_controller_returning_mid_song_shows_the_audible_position() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let said = relay.sim.now_us();
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    desk.remote.clone().discover_active(true);
    desk.until("the phone playing", |r| r.active());
    let off = |m: nori_core::remote::Mirror| {
        let now = relay.sim.now_us();
        m.position_at(now) - heard_at(5_000, said, now)
    };
    let seq = |r: &Remote| r.devices().into_iter().find_map(|d| d.state).map(|s| s.seq);
    // The phone publishes on entering the room, before it knows the server's clock.
    let before = seq(&desk.remote);
    phone.group.as_ref().unwrap().1.drop_all();
    relay.sim.settle();
    let held = off(desk.remote.active().expect("the phone stays shown through its short drop"));
    assert!(held.abs() <= 5, "the controller is {held} ms off while the phone reconnects");
    desk.until("the phone back", |r| (seq(r) > before).then_some(()));
    relay.sim.pass(Duration::from_secs(45));
    let (sync, net) = desk.group.as_ref().unwrap();
    net.drop_all();
    relay.sim.settle();
    assert!(desk.remote.mirroring() && sync.state() != SyncState::Connected, "and through this device's own");
    desk.until("connected again", |_| (sync.state() == SyncState::Connected).then_some(()));
    relay.sim.settle();
    let off = off(desk.remote.active().expect("following on"));
    assert!(off.abs() <= 5, "the controller is {off} ms off after reconnecting");
    relay.close();
}

fn public_song() -> Song {
    Song {
        id: nori_model::shared_song("https://music.example/nd/share/Ab1", "s1"),
        path: Some("https://music.example/nd/share/s/h.eyJpZCI6InMxIn0.s".into()),
        title: "One".into(),
        duration: 200,
        ..Default::default()
    }
}

#[test]
fn a_public_song_needs_no_route_to_paired_files() {
    use nori_core::Keyed;
    let (relay, owner, reader, _dir) = paired_lists();
    let song = public_song();
    owner.core.session.register(vec![song.clone()]);
    owner.core.session.set(vec![song.key(), ItemKey::own("local")], Some(0), false, None);
    owner.remote.clone().played(Playing { playing: true, position_ms: 5_000, ..Default::default() });
    owner.remote.clone().pick(Some(reader.remote.id()));
    assert!(owner.ops.try_recv().is_err(), "a queue with a local file still needs a route");

    owner.core.session.remove(1, 2);
    owner.remote.clone().played(Playing { playing: true, position_ms: 6_000, ..Default::default() });
    reader.until("the public song alone", |r| r.devices().into_iter().find(|d| d.id == owner.remote.id() && d.state.as_ref().is_some_and(|s| s.len == 1)));
    reader.remote.clone().pick(Some(owner.remote.id()));
    reader.until("the owner mirrored", |r| r.active());
    reader.remote.clone().pick(None);
    reader.took(&reader.told());
    assert_eq!(owner.told(), Op::Pause);
    assert!(reader.client.file_of(&song.key()).is_none());
    assert_eq!(reader.client.resolve_now(&song.key()).unwrap().url, song.path.unwrap());
    relay.close();
}

/// Play Next on a mirrored row sends only the fields displayed. The song already playing and
/// the second copy must still have their stream when the browser hands the queue to the desktop.
#[test]
fn a_public_song_plays_after_requeueing_and_handoff() {
    use nori_core::Keyed;
    let relay = Relay::new();
    let web = Device::account(&relay, DeviceKind::Browser, "Web");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let song = public_song();
    web.core.session.register(vec![song.clone()]);
    web.core.session.set(vec![song.key()], Some(0), false, None);
    web.remote.clone().played(Playing { playing: true, position_ms: 5_000, ..Default::default() });
    web.remote.clone().serve(true);
    desk.remote.clone().serve(true);
    web.until("the desk", |r| r.devices().into_iter().find(|d| d.id == desk.remote.id()));
    desk.remote.clone().watch(true);
    let shown = desk.until("the song on the web", |r| r.devices().into_iter().find(|d| d.id == web.remote.id()).and_then(|d| d.now));
    let row = shown.song();
    assert!(row.path.is_none());
    desk.remote.clone().send(web.remote.id(), Op::Add { songs: vec![row], next: true });
    let Op::Add { songs, .. } = web.told() else { panic!("no song queued") };
    web.core.session.register(songs);
    web.core.session.take(1, vec![song.key()], vec![Hand::Next]);
    web.remote.clone().pick(Some(desk.remote.id()));
    let op = desk.told();
    assert!(matches!(&op, Op::Replace { songs, index: 0, play: true, .. } if songs.len() == 2 && songs.iter().all(|s| s.path == song.path)));
    desk.took(&op);
    assert_eq!(desk.client.resolve_now(&song.key()).unwrap().url, song.path.unwrap());
    relay.close();
}

#[test]
fn a_handoff_keeps_the_place_held_while_buffering() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1"], 0);
    phone.remote.clone().played(Playing { playing: true, buffering: true, position_ms: 12_000, index: Some(0), ..Default::default() });
    phone.remote.clone().serve(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.name == "Phone"));
    relay.sim.pass(Duration::from_secs(8));
    desk.remote.clone().send(phone.remote.id(), Op::Transfer { to: desk.remote.id(), listen_handoff: true, sources: Vec::new(), takes_jam: true });
    let Op::Replace { position_ms, play: true, .. } = desk.told() else { panic!("no playback transferred") };
    assert_eq!(position_ms, 12_000);
    relay.close();
}

#[test]
fn a_mirrored_playhead_is_where_the_device_is_heard() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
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
    let phone_id = phone.remote.id();

    // The desk mirrors the phone through the group and its door.
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let door = announced.0.lock().clone().expect("the door announced");
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, door.txt.clone());
    desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.id == phone_id && d.nearby));
    desk.remote.clone().watch(false);
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored", |r| r.active());
    let desk_id = desk.remote.id();
    let asked = || relay.asked().into_iter().filter(|a| a.starts_with("lan ") && a.contains(&format!("dev={desk_id}")) && !a.contains("noriRemote.send")).collect::<Vec<_>>();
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
    assert_eq!(asked(), before, "no poll after the stop");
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

    // A client quitting right after the stop has told the group.
    relay.sim.settle();
    let said = phone.billed();
    phone.remote.clone().stop();
    phone.remote.sent();
    let sent = phone.billed() - said;
    assert!((1..=2).contains(&sent), "send the final departure and profile close, got {sent} messages");
    desk.until("the phone gone", |r| r.devices().is_empty().then_some(()));
    relay.close();
}

/// A device's remote made again at once, as switching to another profile of the same account does,
/// stays listed though the one before said it is gone after.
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
    let first = desk.until("the phone", listed);

    phone.remote.clone().stop();
    let again = Device::kept(&relay, &dir, DeviceKind::Phone, "Phone");
    assert_eq!(again.remote.id(), phone_id, "the same device");
    again.playing(&["s1"], 0);
    again.remote.clone().serve(true);
    again.until("the new remote's state said", |_| listed(&desk.remote).filter(|s| s.instance > first.instance));
    // The remote before says it is gone only now, after the new one said it is here.
    let gone = GroupSaid::Gone { id: phone_id.clone(), instance: first.instance };
    phone.group.as_ref().unwrap().0.remote_say(&phone.core.session.settings.with_prefs(|p| p.active_server_id.clone()).unwrap(), None, gone.message().unwrap());
    desk.sim.pass(Duration::from_secs(5));
    assert!(listed(&desk.remote).is_some(), "the desk lost the phone");
    relay.close();
}

/// A device whose connection to the sync server dropped stays listed as last heard while it comes back,
/// which takes a second or two. A drop that lasts hides it, and it is listed again once it is back.
#[test]
fn far_devices_stay_listed_through_a_short_drop_and_are_hidden_by_one_that_lasts() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    let listed = |r: &Remote| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state);
    let first = desk.until("the phone", listed);

    for dropped in [&desk, &phone] {
        let (sync, net) = dropped.group.as_ref().unwrap();
        net.drop_all();
        relay.sim.settle();
        assert_ne!(sync.state(), SyncState::Connected);
        assert!(listed(&desk.remote).is_some(), "listed as last heard while a connection comes back");
        desk.until("connected again", |_| (sync.state() == SyncState::Connected).then_some(()));
        // Listed, and in reach again: what is said to it arrives.
        desk.remote.clone().send(phone_id.clone(), Op::Pause);
        assert_eq!(phone.told(), Op::Pause);
        assert!(listed(&desk.remote).is_some());
    }
    assert!(listed(&desk.remote).unwrap().seq > first.seq, "the phone said its state again once it was back");

    let (_, net) = desk.group.as_ref().unwrap();
    net.blackhole(true);
    net.drop_all();
    desk.until("the phone hidden while this device stays out of reach", |r| r.devices().is_empty().then_some(()));
    net.blackhole(false);
    desk.until("and listed again once it is back", listed);
    relay.close();
}

/// A computer that sleeps keeps its connection, and the sync server may not notice: the first press it
/// does not answer finds out. Awake again it is listed again, and does not carry out what was pressed.
#[test]
fn a_computer_that_sleeps_leaves_the_list_and_does_not_obey_late() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1", "s2"], 0);
    desk.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    let id = desk.remote.id();
    let listed = |r: &Remote| r.devices().into_iter().find(|d| d.id == id && d.state.is_some()).map(|_| ());
    phone.until("the desk", listed);
    phone.remote.clone().pick(Some(id.clone()));
    phone.until("the desk's controls", |r| r.active());
    relay.sim.pass(Duration::from_secs(120));
    assert!(phone.remote.active().is_some(), "nothing is asked of a device no one presses anything for");

    let net = &desk.group.as_ref().unwrap().1;
    net.sleep(true);
    let start = relay.sim.now_us();
    phone.remote.clone().send(id.clone(), Op::Next);
    phone.until("the controls back here", |r| (r.active().is_none() && r.devices().is_empty()).then_some(()));
    let after = (relay.sim.now_us() - start) / 1_000_000;
    assert!((10..15).contains(&after), "gone {after} s after the press");

    relay.sim.pass(Duration::from_secs(120));
    net.sleep(false);
    phone.until("the desk listed again", listed);
    relay.sim.pass(Duration::from_secs(5));
    assert!(desk.ops.try_recv().is_err(), "it does not play on when it is opened");
    phone.remote.clone().send(id, Op::Next);
    assert_eq!(desk.told(), Op::Next, "a new press arrives");
    relay.close();
}

/// A controller whose clock is wrong is obeyed once its clock is known, also after a silence.
#[test]
fn a_controller_with_a_wrong_clock_is_obeyed() {
    let relay = Relay::new();
    let phone = Puppet::new(&relay, "phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1", "s2"], 0);
    desk.remote.clone().serve(true);
    phone.here(DeviceState::default());
    desk.until("the phone", |r| (!r.devices().is_empty()).then_some(()));
    let press = |id: u64, op: Op| {
        let at = Some(relay.sim.unix_ms() - 10 * 60 * 1000);
        phone.say(Some(&desk), GroupSaid::Event { from: "phone".into(), to: desk.remote.id(), body: Body::Command { id, jam: None, op: Box::new(op) }, at });
        eventually(&relay, "its answer", || phone.answers().iter().any(|(answered, _)| *answered == id));
        desk.ops.try_recv().ok()
    };
    assert_eq!(press(1, Op::Next), None, "it could have waited 10 minutes");
    relay.sim.pass(Duration::from_secs(6));
    assert_eq!(press(2, Op::Next), Some(Op::Next), "pressed again, it did not");
    for id in 3..6 {
        relay.sim.pass(Duration::from_secs(300));
        assert_eq!(press(id, Op::Pause), Some(Op::Pause), "after a silence too");
    }
    relay.close();
}

/// A device slower to answer than a press shows is not lost: it obeys, and stays listed all along.
#[test]
fn a_device_slow_to_answer_stays_listed() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1", "s2"], 0);
    desk.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    let id = desk.remote.id();
    let listed = |r: &Remote| r.devices().into_iter().any(|d| d.id == id && d.state.is_some());
    phone.until("the desk", |r| listed(r).then_some(()));
    let net = &desk.group.as_ref().unwrap().1;
    net.sleep(true);
    phone.remote.clone().send(id.clone(), Op::Next);
    relay.sim.pass(Duration::from_secs(6));
    assert!(listed(&phone.remote), "listed as last heard");
    // Pressed while it is taken for away: said once it is heard.
    phone.remote.clone().send(id.clone(), Op::Pause);
    net.sleep(false);
    assert_eq!(desk.told(), Op::Next);
    assert_eq!(desk.told(), Op::Pause);
    for _ in 0..20 {
        relay.sim.pass(Duration::from_secs(1));
        assert!(listed(&phone.remote));
    }
    relay.close();
}

/// A mirrored device that leaves the lists is no longer shown as the one played on: it stops serving,
/// its connection drops, or this device's does.
#[test]
fn a_mirrored_device_that_leaves_the_lists_is_no_longer_mirrored() {
    for how in ["stops serving", "drops", "drops here"] {
        let relay = Relay::new();
        let phone = Puppet::new(&relay, "phone");
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        phone.here(DeviceState { playing: true, index: Some(0), len: 1, ..Default::default() });
        desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == "phone").and_then(|d| d.state));
        desk.remote.clone().pick(Some("phone".into()));
        desk.until("the phone mirrored", |r| r.active());

        match how {
            "stops serving" => phone.say(None, GroupSaid::Here { member: Box::new(Member { id: "phone".into(), name: "phone".into(), kind: DeviceKind::Phone, state: None }), ask: false, instance: None, catalogs: vec![] }),
            "drops" => phone.net.drop_all(),
            _ => desk.group.as_ref().unwrap().1.drop_all(),
        }
        desk.until("the phone hidden", |r| r.devices().is_empty().then_some(()));
        desk.until(&format!("the phone no longer mirrored once it {how}"), |r| r.active().is_none().then_some(()));
        relay.close();
    }
}

/// A device whose app is closed takes its player away from the one showing it: what was shown stays, paused
/// here where it was, in place of the older queue of this device's own.
#[test]
fn a_mirrored_device_that_goes_leaves_its_queue_here_paused() {
    for shuffled in [false, true] {
        let relay = Relay::new();
        let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
        phone.queued(&["old"]);
        phone.remote.clone().serve(true);
        phone.remote.clone().discover_active(true);
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        let ids: Vec<String> = (0..80).map(|n| format!("s{n}")).collect();
        desk.playing(&ids.iter().map(String::as_str).collect::<Vec<_>>(), 60);
        desk.core.session.shuffle(shuffled);
        desk.remote.clone().played(Playing { playing: true, position_ms: 5_000, index: None, volume: Some(40), ..Default::default() });
        desk.remote.clone().serve(true);
        let shown = phone.until("the whole queue", |r| r.active().filter(|m| m.rows.len() == 80));
        relay.sim.pass(Duration::from_secs(3));

        desk.remote.clone().stop();
        phone.until("the desk gone", |r| r.active().is_none().then_some(()));
        let Op::Replace { songs, index, position_ms, play, order, shuffle, .. } = phone.told() else { panic!("not a queue") };
        assert!(!play, "nothing starts by itself");
        assert_eq!(songs.iter().map(|s| s.id.clone()).collect::<Vec<_>>(), ids, "in list order");
        assert_eq!(index, 60, "at its song");
        assert!((8_000..9_000).contains(&position_ms), "where it was: {position_ms}");
        assert_eq!(shuffle, shuffled);
        assert_eq!(order, shuffled.then(|| shown.rows.iter().map(|r| r.index).collect()), "in the order it played");
        relay.sim.pass(Duration::from_secs(1));
        assert!(phone.ops.try_recv().is_err(), "once");
        relay.close();
    }
}

/// This device plays by itself, or another one plays on: the queue of the one that went is left alone.
#[test]
fn a_mirrored_device_that_goes_leaves_nothing_where_another_plays() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    phone.remote.clone().serve(true);
    phone.remote.clone().discover_active(true);
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1"], 0);
    desk.remote.clone().serve(true);
    phone.until("the desk followed", |r| r.active().filter(|m| m.name == "Desk"));
    let term = Device::account(&relay, DeviceKind::Terminal, "Term");
    term.playing(&["s2"], 0);
    term.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    phone.until("the terminal heard", |r| r.devices().into_iter().find(|d| d.name == "Term").and_then(|d| d.state));
    desk.remote.clone().stop();
    phone.until("the terminal followed", |r| r.active().filter(|m| m.name == "Term"));
    relay.sim.pass(Duration::from_secs(1));
    assert!(phone.ops.try_recv().is_err());
    relay.close();
}

/// A reconnect takes a second or two. The device this one controls stays picked through it, paused or
/// playing, and a press made meanwhile arrives once the room is back.
#[test]
fn a_short_drop_keeps_the_picked_device_and_delivers_a_press_made_meanwhile() {
    for how in ["drops here", "drops there"] {
        let relay = Relay::new();
        let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        desk.queued(&["s1", "s2"]);
        desk.remote.clone().serve(true);
        let desk_id = desk.remote.id();
        phone.remote.clone().watch(true);
        phone.until("the paused desk", |r| r.devices().into_iter().find(|d| d.id == desk_id).and_then(|d| d.state));
        phone.remote.clone().pick(Some(desk_id.clone()));
        phone.until("the desk mirrored", |r| r.active());

        let dropped = if how == "drops here" { &phone } else { &desk };
        dropped.group.as_ref().unwrap().1.drop_all();
        relay.sim.settle();
        assert!(phone.remote.mirroring(), "the paused desk is still shown while the connection {how}");
        phone.remote.clone().send(desk_id.clone(), Op::Play);
        assert_eq!(desk.told(), Op::Play, "the press arrives once the connection that {how} is back");
        assert!(phone.remote.mirroring(), "and the desk is still the one controlled");
        relay.close();
    }
}

#[test]
fn the_answer_to_a_remote_command_saves_a_probe() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1", "s2"], 0);
    desk.remote.clone().serve(true);
    let desk_id = desk.remote.id();
    phone.remote.clone().watch(true);
    phone.until("desk", |r| r.devices().into_iter().find(|d| d.id == desk_id).and_then(|d| d.state));
    phone.remote.clone().pick(Some(desk_id.clone()));
    assert!(phone.until("playing", |r| r.active()).playing);
    relay.sim.settle();
    let (_, net) = phone.group.as_ref().unwrap();
    let (_, player) = desk.group.as_ref().unwrap();
    let pings = || net.pings.load(Ordering::Relaxed);
    let before = pings();
    for _ in 0..5 {
        for op in [Op::Pause, Op::Play] {
            phone.remote.clone().send(desk_id.clone(), op.clone());
            assert_eq!(desk.told(), op);
            relay.sim.pass(Duration::from_millis(300));
        }
    }
    assert_eq!(pings(), before, "the player's replies already checked the connection");
    let opened = net.opened.load(Ordering::Relaxed);
    player.lag(|_, _| Duration::from_millis(400));
    phone.remote.clone().send(desk_id, Op::Pause);
    assert_eq!(desk.told(), Op::Pause);
    relay.sim.pass(Duration::from_secs(2));
    assert_eq!(pings(), before + 1, "a slow player still triggers one probe");
    assert_eq!(net.opened.load(Ordering::Relaxed), opened);
    assert!(desk.ops.try_recv().is_err(), "a late answer did not repeat the command");
    relay.close();
}

/// A connection that died without a word (a phone leaving Wi-Fi, a laptop waking up) still looks open.
/// A press finds that out at once instead of at the next keep-alive, and arrives over the new
/// connection, once; what it was foreseen to do shows the whole time.
#[test]
fn a_press_on_a_silently_dead_connection_arrives_once_it_is_found_out() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["s1", "s2"], 0);
    desk.remote.clone().serve(true);
    let desk_id = desk.remote.id();
    phone.remote.clone().watch(true);
    phone.until("the desk playing", |r| r.devices().into_iter().find(|d| d.id == desk_id).and_then(|d| d.state));
    phone.remote.clone().pick(Some(desk_id.clone()));
    assert!(phone.until("the desk mirrored", |r| r.active()).playing);
    relay.sim.settle();

    let (sync, net) = phone.group.as_ref().unwrap();
    let (opened, pings) = (net.opened.load(Ordering::Relaxed), net.pings.load(Ordering::Relaxed));
    net.blackhole(true);
    let pressed = relay.sim.now_us();
    phone.remote.clone().send(desk_id.clone(), Op::Pause);
    relay.sim.settle();
    assert_eq!(net.pings.load(Ordering::Relaxed), pings, "the command goes first");
    relay.sim.pass(Duration::from_millis(100));
    assert_eq!(net.pings.load(Ordering::Relaxed), pings + 1, "no answer, check the connection");
    assert!(desk.ops.try_recv().is_err(), "nothing arrives over the dead connection");
    relay.sim.pass(Duration::from_millis(650));
    assert_ne!(sync.state(), SyncState::Connected, "found out");
    assert!(!phone.remote.active().expect("the desk stays the one controlled").playing, "and shown paused, as pressed");
    net.blackhole(false);
    assert_eq!(desk.told(), Op::Pause);
    let took_ms = (relay.sim.now_us() - pressed) / 1000;
    assert!(took_ms < 1_500, "the press took {took_ms} ms to arrive");
    assert_eq!(net.opened.load(Ordering::Relaxed), opened + 1);
    desk.remote.clone().played(Playing { playing: false, position_ms: 5_000, index: None, volume: Some(40), ..Default::default() });
    relay.sim.pass(Duration::from_secs(5));
    assert!(desk.ops.try_recv().is_err(), "carried out once");
    assert!(!phone.remote.active().expect("still mirrored").playing);
    relay.close();
}

/// A drop that lasts is told: the device controlled leaves the lists and the controls come back here.
#[test]
fn a_drop_that_lasts_ends_the_mirror() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.queued(&["s1", "s2"]);
    desk.remote.clone().serve(true);
    let desk_id = desk.remote.id();
    phone.remote.clone().watch(true);
    phone.until("the paused desk", |r| r.devices().into_iter().find(|d| d.id == desk_id).and_then(|d| d.state));
    phone.remote.clone().pick(Some(desk_id.clone()));
    phone.until("the desk mirrored", |r| r.active());

    relay.offline(&[&phone, &desk]);
    phone.until("the desk gone", |r| r.active().is_none().then_some(()));
    assert!(phone.remote.devices().is_empty(), "a device out of reach is not listed");
    relay.close();
}

/// A long queue is asked for once: a device back with it unchanged after a drop that hid it says so in one
/// answer. One whose queue is another in any way is asked for all of it, also where its revision says
/// nothing of that.
#[test]
fn a_mirrored_queue_is_read_again_after_a_drop_only_if_it_changed() {
    for (how, again) in [("nothing", false), ("a song out", false), ("shuffle", true), ("a far heart", true), ("a far heart liked by the mirror", true), ("far tags", true)] {
        let relay = Relay::new();
        let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        let ids: Vec<String> = (0..1_000).map(|n| format!("s{n}")).collect();
        desk.playing(&ids.iter().map(String::as_str).collect::<Vec<_>>(), 60);
        desk.remote.clone().serve(true);
        let desk_id = desk.remote.id();
        phone.remote.clone().watch(true);
        phone.until("the desk", |r| r.devices().into_iter().find(|d| d.id == desk_id).and_then(|d| d.state));
        phone.remote.clone().pick(Some(desk_id.clone()));
        phone.until("the whole queue", |r| r.active().filter(|m| m.rows.len() == 1_000));

        let net = &phone.group.as_ref().unwrap().1;
        net.blackhole(true);
        net.drop_all();
        phone.until("the desk gone", |r| r.active().is_none().then_some(()));
        let far = || ItemKey::own("s900");
        let rev = desk.core.session.playlist(|p| p.rev());
        match how {
            "a song out" => { desk.core.session.remove(900, 901); }
            "shuffle" => { desk.core.session.shuffle(true); }
            "a far heart" => relay.sim.run("a like", desk.client.star(Starrable::Song, "s900".into(), true, Arc::new(NoMarks))).unwrap(),
            "a far heart liked by the mirror" => relay.sim.run("a like", async {
                desk.client.star(Starrable::Song, "s900".into(), true, Arc::new(NoMarks)).await?;
                phone.client.star(Starrable::Song, "s900".into(), true, Arc::new(NoMarks)).await
            }).unwrap(),
            "far tags" => desk.core.session.register(vec![Song { id: "s900".into(), title: "Corrected".into(), duration: 200, ..Default::default() }]),
            _ => {}
        }
        assert_eq!(desk.core.session.playlist(|p| p.rev()) != rev, matches!(how, "a song out" | "shuffle"), "{how}: the revision");
        desk.remote.clone().played(Playing { playing: true, position_ms: 5_000, index: None, volume: Some(40), ..Default::default() });
        let said = desk.billed();
        net.blackhole(false);
        phone.until("the desk again", |r| r.devices().into_iter().find(|d| d.id == desk_id).and_then(|d| d.state));
        phone.remote.clone().pick(Some(desk_id.clone()));
        let there: Vec<(String, String, bool)> = desk.core.session.playlist(|p| p.play_order().map(|i| p.ids()[i].clone()).collect::<Vec<_>>()).into_iter().map(|k| {
            let title = desk.core.session.songs(vec![k.clone()]).remove(0).title;
            (k.id.clone(), title, how.contains("heart") && k == far())
        }).collect();
        phone.until(how, |r| r.active().filter(|m| m.rows.len() >= 999).inspect(|m| {
            let shown: Vec<_> = m.rows.iter().map(|r| (r.song.id.clone(), r.song.title.clone(), r.song.starred)).collect();
            assert!(shown == there, "{how}: rows that are not the desk's");
        }));
        relay.sim.settle();
        let said = desk.billed() - said;
        assert!(if again { said >= 6 } else { said < 6 }, "{how}: the desk said {said} messages");
        relay.close();
    }
}

/// An edit of a mirrored queue is asked for once and told in one answer, over the relay and at the door, in
/// list order or shuffled, with songs in it twice and one id from two sources; a large one is read anew.
#[test]
fn an_edit_of_a_mirrored_queue_is_told_alone() {
    for (at_door, shuffled) in [(false, false), (false, true), (true, false), (true, true)] {
        let relay = Relay::new();
        let announced = Arc::new(Announced::default());
        let desk = Device::found(&relay, ann(), DeviceKind::Desktop, "Desk", Some(announced.clone()));
        let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
        let ids: Vec<String> = (0..700).map(|n| format!("s{}", n % 500)).collect();
        desk.playing(&ids.iter().map(String::as_str).collect::<Vec<_>>(), 60);
        let other: Vec<Song> = (300..350).map(|n| Song { id: format!("s{n}"), title: "Another".into(), source: Some("other".into()), ..Default::default() }).collect();
        desk.core.session.register(other.clone());
        desk.core.session.edit_splice(|p| { p.add(other.iter().map(nori_core::Keyed::key).collect(), Hand::Last); None }, other.clone());
        desk.core.session.shuffle(shuffled);
        let say = || desk.remote.clone().played(Playing { playing: true, position_ms: 5_000, index: None, volume: Some(40), ..Default::default() });
        say();
        desk.remote.clone().serve(true);
        if at_door {
            let door = announced.0.lock().clone().expect("the door announced");
            relay.offline(&[&desk, &phone]);
            phone.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
        }
        phone.remote.clone().watch(true);
        let desk_id = desk.remote.id();
        phone.until("the desk", |r| r.devices().into_iter().find(|d| d.id == desk_id && d.nearby == at_door).and_then(|d| d.state));
        phone.remote.clone().pick(Some(desk_id.clone()));
        let there = || desk.core.session.playlist(|p| (p.rev(), p.play_order().map(|i| (i as u32, p.ids()[i].id.clone(), p.ids()[i].source.clone(), Some(p.seqs()[i]))).collect::<Vec<_>>()));
        let same = |what: &str| {
            let (rev, rows) = there();
            phone.until(what, |r| r.active().filter(|m| m.rev == rev && m.rows.iter().map(|r| (r.index, r.song.id.clone(), r.song.source.clone(), r.sequence)).eq(rows.iter().cloned())));
            relay.sim.settle();
        };
        same("the whole queue");
        // Past the first poll, held at the door from now on.
        say();
        relay.sim.settle();
        let asked = || phone.billed() + relay.asked().iter().filter(|a| a.contains("noriRemote.send")).count();
        let add = |n: usize, hand: Hand| {
            let songs: Vec<Song> = (0..n).map(|k| Song { id: format!("new{n}-{k}"), title: "New".into(), ..Default::default() }).collect();
            desk.core.session.register(songs.clone());
            desk.core.session.edit_splice(|p| { p.add(songs.iter().map(|s| ItemKey::own(s.id.clone())).collect(), hand); None }, songs.clone());
        };
        let edits: [(&str, bool, &dyn Fn()); 11] = [
            ("ninety added next", false, &|| add(90, Hand::Next)),
            ("a hundred by autofill", false, &|| add(100, Hand::Auto)),
            ("a song removed", false, &|| { desk.core.session.remove(400, 401); }),
            ("a song added next", false, &|| add(1, Hand::Next)),
            ("ten added at the end", false, &|| add(10, Hand::Auto)),
            ("a song moved", false, &|| { desk.core.session.move_range(500, 501, 80); }),
            ("three at once", false, &|| { desk.core.session.remove(10, 14); add(2, Hand::Last); desk.core.session.move_range(80, 81, 600); }),
            ("a range moved", false, &|| { desk.core.session.move_range(100, 120, 300); }),
            ("shuffle the other way", true, &|| { desk.core.session.shuffle(!shuffled); }),
            ("and one removed after", false, &|| { desk.core.session.remove(300, 301); }),
            ("many added", true, &|| add(150, Hand::Next)),
        ];
        for (what, pages, edit) in edits {
            let before = asked();
            edit();
            say();
            same(what);
            let asked = asked() - before;
            assert!(if pages { asked > 3 } else { asked == 1 }, "{what}, at the door: {at_door}, shuffled: {shuffled}: asked {asked} times");
        }

        // The answer on its way lost: it is asked again.
        if !at_door {
            let mut heard = 0;
            relay.sync.lose(move |_| { heard += 1; heard == 3 });
            desk.core.session.remove(200, 201);
            say();
            same("an edit whose answer was lost");
        }

        // A heart given there far from the song playing is no edit; the next one brings it all the same.
        let (_, rows) = there();
        let far = rows.iter().rev().find(|r| r.2.is_none()).unwrap().1.clone();
        relay.sim.run("a like", desk.client.star(Starrable::Song, far.clone(), true, Arc::new(NoMarks))).unwrap();
        desk.core.session.remove(20, 21);
        say();
        same("the edit after a like");
        phone.until("the heart", |r| r.active().filter(|m| m.rows.iter().filter(|r| r.song.starred).all(|r| r.song.id == far) && m.rows.iter().any(|r| r.song.starred)));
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

/// A jam's guest sees the host's timing even if the guest opened the lyrics first. Only the host and
/// admins may move the lyrics, just as with seeking.
#[test]
fn a_jam_guest_shows_the_hosts_lyrics() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    let (song, measured, answer) = sung();
    *relay.lrclib.lock() = Some(answer);
    host.core.session.register(vec![song.clone()]);
    host.core.session.set(vec![ItemKey::own(song.id.clone())], Some(0), false, None);
    host.core.analysis_finish(&nori_core::Keyed::key(&song), measured).unwrap().expect("measured");
    host.remote.clone().played(Playing { playing: true, position_ms: 5_000, ..Default::default() });
    let link = opened(&host);
    let gus = Device::guest(&relay, link, "Gus");
    gus.remote.clone().watch(true);
    gus.until("the host's song", |r| r.jam_playing());

    // A guest opens the view first. The server has neither this song nor lyrics for it.
    let waiting = lyrics_view(&gus, &song.id);
    relay.sim.settle();
    assert!(relay.asked_for("getSong") > 0);
    assert!(waiting.0.lock().is_empty());

    let at_host = lyrics_view(&host, &song.id);
    let checked = host.until("the host's lyrics checked", |_| at_host.timing().filter(|t| matches!(t, LyricsTiming::Automatic { .. })));
    gus.until("host lyrics after an unsuccessful lookup", |_| (waiting.timing() == Some(checked)).then_some(()));
    let before = relay.asked_for("getSong");
    let at_gus = lyrics_view(&gus, &song.id);
    gus.until("the host's lyrics at Gus", |_| (at_gus.timing() == Some(checked)).then_some(()));
    assert_eq!(*at_gus.0.lock(), at_host.0.lock().last().cloned().into_iter().collect::<Vec<_>>(), "only the host's, nothing of Gus's own");

    assert_eq!(relay.asked_for("getSong"), before, "no lookup once the host sent lyrics");
    let shown = at_gus.0.lock().last().cloned().unwrap();
    assert_eq!(gus.core.lyrics_nudge(ItemKey::own(song.id.clone()), shown, 1).lyrics.timing, checked, "not a guest's to move");
    relay.close();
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

    // An edit from a different answer can have identical lines but a different source of word times.
    let current = at_desk.0.lock().last().cloned().unwrap();
    let mut stale = current.clone();
    stale.lyrics.word_timed = !current.lyrics.word_timed;
    desk.core.lyrics_nudge(ItemKey::own(song.id.clone()), stale, 1);
    relay.sim.settle();
    assert_eq!(at_desk.0.lock().last(), Some(&current));
    assert_eq!(on_phone.0.lock().last(), Some(&current));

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

/// (on the desk, what it did), in order.
type Steps = &'static [(bool, Did)];

/// The same listening history can lead to different choices when picking a device and casting through it.
fn devices_after(relay: &Arc<Relay>, case: &str, steps: &[(bool, Did)]) -> (Device, Device) {
    let phone = Device::account(relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(relay, DeviceKind::Desktop, "Desk");
    phone.remote.clone().serve(true);
    desk.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    let state = || desk.remote.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state);
    for &(on_desk, did) in steps {
        let (d, ids) = if on_desk { (&desk, ["d1", "d2"]) } else { (&phone, ["p1", "p2"]) };
        match did {
            Did::Played => d.playing(&ids, 0),
            Did::Paused => d.remote.clone().played(Playing { playing: false, position_ms: 6_000, ..Default::default() }),
            Did::Queued => d.queued(&ids),
        }
        // Separate the timestamps so the devices can tell which played last.
        relay.sim.pass(Duration::from_secs(1));
        if !on_desk {
            let playing = matches!(did, Did::Played);
            relay.sim.until(&format!("{case}: the phone's state"), || state().filter(|s| s.playing == playing && s.index.is_some()));
        }
    }
    relay.sim.until(&format!("{case}: the phone"), state);
    (desk, phone)
}

fn assert_desk_queue(op: &Op, case: &str) {
    let Op::Replace { songs, index: 0, .. } = op else { panic!("{case}: expected the desk's queue, got {op:?}") };
    assert_eq!(songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["d1", "d2"], "{case}");
}

/// Picking the phone from the desk moves the active device's playback there: the desk's when the desk
/// is the active device, none when the phone is.
#[test]
fn picking_a_device_moves_the_active_ones_playback() {
    use Did::*;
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
        let (desk, phone) = devices_after(&relay, case, steps);
        let phone_id = phone.remote.id();
        desk.remote.clone().pick(Some(phone_id.clone()));
        assert_eq!(desk.ops.try_recv().ok(), matches!(want, Picked::Transfers).then_some(Op::Pause), "{case}");
        assert_eq!(desk.until(case, |r| r.active()).id, phone_id, "{case}: followed");
        match want {
            Picked::Transfers => {
                let queue = phone.told();
                assert_desk_queue(&queue, case);
                phone.took(&queue);
                // Waited for in the mirror the pick goes by, not in the device list read before it.
                desk.until(&format!("{case}: the queue there"), |r| r.active().filter(|m| m.at.is_some() && m.rows.first().is_some_and(|e| e.song.id == "d1")));
                // Picked back, the queue comes here again.
                desk.remote.clone().pick(None);
                assert_desk_queue(&desk.told(), case);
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
    let cases: &[(&str, Steps, Picked)] = &[
        ("the phone played last", &[(true, Played), (true, Paused), (false, Played), (false, Paused)], Picked::Transfers),
        ("the desk plays", &[(false, Played), (false, Paused), (true, Played)], Picked::Transfers),
        ("the phone plays", &[(true, Played), (true, Paused), (false, Played)], Picked::Mirrors),
    ];
    for (case, steps, want) in cases {
        let relay = Relay::new();
        let (desk, phone) = devices_after(&relay, case, steps);
        let output = nori_remote::wire::CastOutput { plugin: "p".into(), id: "kitchen".into(), name: "Kitchen".into(), look: Default::default() };
        desk.remote.clone().cast_on(nori_core::remote::ReachedOutput { device: phone.remote.id(), via: "Phone".into(), output: output.clone() });
        relay.sim.pass(Duration::from_millis(300));
        if matches!(want, Picked::Transfers) {
            let queue = phone.ops.try_recv().unwrap_or_else(|_| panic!("{case}: no queue"));
            assert_desk_queue(&queue, case);
            assert!(phone.ops.try_recv().is_err(), "{case}: wait for the queue before casting");
            phone.took(&queue);
            relay.sim.pass(Duration::from_millis(300));
        }
        assert_eq!(phone.ops.try_recv(), Ok(Op::CastTo { output }), "{case}");
        assert!(phone.ops.try_recv().is_err(), "{case}: the phone casts once");
        relay.close();
    }
}

/// A jam's host and its guests each learn the sync server's clock in the jam's room, and a guest plays
/// the host's place by it, however late the host's words reach the server.
#[test]
fn jam_guests_listen_along_by_the_sync_servers_clock() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.lag();
    host.playing(&["s1", "s2"], 0);
    let link = opened(&host);
    host.remote.clone().jam_along(true);
    let gus = Device::guest(&relay, link, "Gus");
    let leads = Arc::new(Leads::default());
    gus.remote.follow_with(Some(leads.clone()));
    gus.remote.clone().listen(true);

    let said = relay.sim.now_us();
    host.remote.clone().played(Playing { playing: true, position_ms: 30_000, rate: 1.25, index: Some(0), volume: None, ..Default::default() });
    gus.until("the host's place", |_| leads.last().flatten().filter(|l| l.ms >= 30_000.0));
    // Both bursts of time exchanges are over within three seconds.
    relay.sim.pass(Duration::from_secs(3));
    let l = leads.last().flatten().expect("a lead");
    let now = relay.sim.now_us();
    let off = l.ms + (now - l.at_us) as f64 / 1000.0 * l.rate - (30_000.0 + (now - said) as f64 / 1000.0 * 1.25);
    assert!(off.abs() <= 5.0, "the guest plays {off:.1} ms off the host: {l:?}, said {said}, now {now}");

    // The guest's queue and player should agree even after a delayed seek.
    host.group.as_ref().unwrap().1.lag(|_, _| Duration::from_millis(320));
    host.remote.clone().played(Playing { playing: true, position_ms: 60_000, rate: 1.25, index: Some(0), ..Default::default() });
    let view = gus.until("the seek", |r| r.jam_view().filter(|v| v.queue.as_ref().is_some_and(|s| s.position_ms >= 60_000)));
    let queue = nori_remote::position_now(&view.queue.unwrap(), view.age_ms);
    let player = gus.remote.jam_playing().unwrap().position_at(relay.sim.now_us());
    assert!((queue - player).abs() <= 2, "queue {queue} ms, player {player} ms");
    relay.close();
}

#[test]
fn the_paired_hosts_queue_shows_the_seek_while_the_answer_is_in_flight() {
    let relay = Relay::new();
    let phone = mine(&relay, DeviceKind::Phone, "Phone");
    let desk = mine(&relay, DeviceKind::Desktop, "Desk");
    listed(&[&desk, &phone]);
    desk.playing(&["s1"], 0);
    opened(&desk);
    phone.remote.clone().pick(Some(desk.remote.id()));
    phone.until("paired host", |r| r.jam_view().filter(|v| v.hosting));
    phone.remote.clone().send(desk.remote.id(), Op::Seek { ms: 56_000 });
    let view = phone.remote.jam_view().unwrap();
    let position = nori_remote::position_now(&view.queue.unwrap(), view.age_ms);
    assert_eq!(phone.remote.active().unwrap().position_at(relay.sim.now_us()), 56_000);
    assert_eq!(position, 56_000);
    relay.close();
}

#[test]
fn a_transfer_uses_the_entry_playing_even_before_the_queue_has_caught_up() {
    let relay = Relay::new();
    let phone = mine(&relay, DeviceKind::Phone, "Phone");
    let desk = mine(&relay, DeviceKind::Desktop, "Desk");
    listed(&[&desk, &phone]);
    desk.playing(&["a", "b", "a"], 0);
    desk.remote.clone().played(Playing { playing: true, position_ms: 21_000, index: Some(2), ..Default::default() });
    desk.remote.clone().pick(Some(phone.remote.id()));
    assert!(matches!(phone.told(), Op::Replace { index: 2, position_ms: 21_000, .. }));
    relay.close();
}

/// A guest can follow the lyrics without asking for the audio. The delay of the
/// host's seek must not become a permanent offset on that guest's screen.
#[test]
fn a_guest_only_watching_uses_the_hosts_clock_for_a_delayed_seek() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Desktop, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    let guest = Device::guest(&relay, link, "Guest");
    let leads = Arc::new(Leads::default());
    guest.remote.follow_with(Some(leads.clone()));
    guest.until("watching", |r| r.jam_playing());
    relay.sim.pass(Duration::from_secs(3));
    host.group.as_ref().unwrap().1.lag(|_, time| if time { Duration::ZERO } else { Duration::from_millis(320) });
    let sent = relay.sim.now_us();
    host.remote.clone().played(Playing { playing: true, position_ms: 20_000, index: Some(0), rate: 1.25, ..Default::default() });
    let view = guest.until("delayed seek", |r| r.jam_view().filter(|v| v.queue.as_ref().is_some_and(|s| s.position_ms >= 20_000)));
    let now = relay.sim.now_us();
    let position = guest.remote.jam_playing().unwrap().position_at(now);
    let expected = 20_000 + (now - sent) * 5 / 4_000;
    assert!(position.abs_diff(expected) <= 1, "guest at {position}, host at {expected}");
    assert!(position.abs_diff(nori_remote::position_now(&view.queue.unwrap(), view.age_ms)) <= 1);
    assert!(leads.last().flatten().is_none(), "watching never starts the guest player");
    guest.remote.clone().sight(Sight::Nothing);
    host.remote.clone().played(Playing { playing: false, position_ms: 21_000, index: Some(0), ..Default::default() });
    guest.until("paused", |r| r.jam_playing().filter(|v| !v.playing));
    let before = guest.billed();
    relay.sim.pass(Duration::from_secs(181));
    assert_eq!(guest.billed(), before, "no hidden playhead ticking");
    relay.close();
}

/// Guests listen along from the start, the host never told again: let into its room only after the jam
/// started here, it learns the room's clock then.
#[test]
fn a_jam_host_let_in_late_times_its_guests() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Desktop, "Host");
    host.playing(&["s1"], 0);
    relay.sync.wall(true);
    let link = host.sim.run("a jam opened", host.remote.clone().jam_open()).unwrap().expect("a jam opened");
    relay.sim.pass(Duration::from_secs(1));
    relay.sync.wall(false);
    let room = room_of(&link);
    eventually(&relay, "the host in its room", || relay.sync.members(&room) == 1);
    host.remote.clone().played(Playing { playing: true, position_ms: 30_000, rate: 1.0, index: Some(0), ..Default::default() });
    let guest = Device::guest(&relay, link, "Phone");
    let leads = Arc::new(Leads::default());
    guest.remote.follow_with(Some(leads.clone()));
    guest.remote.clone().listen(true);
    guest.until("a playback lead", |_| leads.0.lock().iter().flatten().next().cloned());
    relay.close();
}

#[test]
fn a_guest_reconnecting_during_clock_sync_starts_within_seconds() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Desktop, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    relay.sim.pass(Duration::from_secs(3));
    let guest = Device::guest(&relay, link, "Phone");
    let leads = Arc::new(Leads::default());
    guest.remote.follow_with(Some(leads.clone()));
    let net = &guest.group.as_ref().unwrap().1;
    net.lag(|_, time| if time { Duration::from_millis(100) } else { Duration::ZERO });
    guest.remote.clone().listen(true);
    // Disconnect with the last time request still in flight.
    relay.sim.pass(Duration::from_millis(1_800));
    net.drop_all();
    net.lag(|_, _| Duration::ZERO);
    relay.sim.pass(Duration::from_secs(10));
    assert!(leads.last().flatten().is_some_and(|l| l.playing), "the guest is still silent after reconnecting");
    relay.close();
}

#[test]
fn a_guest_starts_with_the_settled_clock() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Desktop, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    host.remote.clone().jam_along(true);
    // The host's burst of time exchanges is over within three seconds.
    relay.sim.pass(Duration::from_secs(3));
    let said = relay.sim.now_us();
    host.remote.clone().played(Playing { playing: true, position_ms: 30_000, rate: 1.0, index: Some(0), ..Default::default() });
    let guest = Device::guest(&relay, link, "Phone");
    let leads = Arc::new(Leads::default());
    guest.remote.follow_with(Some(leads.clone()));
    guest.remote.clone().listen(true);
    guest.until("the first playback lead", |_| leads.0.lock().iter().flatten().next().cloned());
    let first = leads.0.lock().iter().flatten().next().cloned().expect("the first lead");
    let off = first.ms + (said - first.at_us) as f64 / 1000.0 - 30_000.0;
    assert!(off.abs() < 5.0, "the first lead starts {off:.1} ms off the host");
    relay.close();
}

/// The leads a guest's player was given, newest last.
#[derive(Default)]
struct Leads(Mutex<Vec<Option<Lead>>>);

impl Follower for Leads {
    fn lead(&self, lead: Option<Lead>) {
        self.0.lock().push(lead);
    }
}

impl Leads {
    fn last(&self) -> Option<Option<Lead>> {
        self.0.lock().last().cloned()
    }
}

#[test]
fn jam_guests_listen_along_where_the_host_is_heard() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    // Its words reach the server late: their pages (the seek bar, the lyrics) show the place heard,
    // not where it was as the word arrived.
    host.lag();
    host.playing(&["s1", "s2"], 0);
    let link = opened(&host);
    host.remote.clone().jam_along(true);
    let guest_of = |name: &str| {
        let d = Device::guest(&relay, link.clone(), name);
        let leads = Arc::new(Leads::default());
        d.remote.follow_with(Some(leads.clone()));
        d.remote.clone().listen(true);
        (d, leads)
    };
    let (gus, gus_leads) = guest_of("Gus");
    let (dee, dee_leads) = guest_of("Dee");

    let said = relay.sim.now_us();
    host.remote.clone().played(Playing { playing: true, position_ms: 30_000, rate: 1.25, index: Some(0), volume: None, ..Default::default() });
    for (g, leads) in [(&gus, &gus_leads), (&dee, &dee_leads)] {
        g.until("the host's place", |_| leads.last().flatten().filter(|l| l.ms >= 30_000.0));
        assert_eq!(g.remote.jam_view().map(|v| v.listening), Some(Listening::Playing));
    }
    // The burst of time exchanges is over within three seconds.
    relay.sim.pass(Duration::from_secs(3));
    for leads in [&gus_leads, &dee_leads] {
        let l = leads.last().flatten().expect("a lead");
        assert_eq!((l.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), l.index, l.rate, l.playing), (vec!["s1", "s2"], 0, 1.25, true));
        let now = relay.sim.now_us();
        let off = l.ms + (now - l.at_us) as f64 / 1000.0 * l.rate - (30_000.0 + (now - said) as f64 / 1000.0 * 1.25);
        assert!(off.abs() <= 10.0, "the guest plays {off:.1} ms off the host");
    }
    let said = relay.sim.now_us();
    host.remote.clone().played(Playing { playing: true, position_ms: 40_000, rate: 1.25, index: Some(0), volume: None, ..Default::default() });
    for g in [&gus, &dee] {
        let m = g.until("the host's new place", |r| r.jam_playing().filter(|m| m.position_ms >= 40_000));
        let now = relay.sim.now_us();
        let off = m.position_at(now) as f64 - (40_000.0 + (now - said) as f64 / 1000.0 * 1.25);
        assert!(off.abs() <= 10.0, "the guest shows the host's place {off:.1} ms off");
    }

    // The host stops letting its guests listen along: they stop. The view and the follower are told
    // one after the other, so the wait is for both.
    host.remote.clone().jam_along(false);
    for (g, leads) in [(&gus, &gus_leads), (&dee, &dee_leads)] {
        g.until("the host's no, nothing to follow", |r| r.jam_view().filter(|v| v.listening == Listening::HostOff && leads.last() == Some(None)));
    }
    host.remote.clone().jam_along(true);
    gus.until("listening again", |r| r.jam_view().filter(|v| v.listening == Listening::Playing));

    // Away from the host's network, with no account of Gus's own on the host's server, and no share
    // (this server shares nothing): the song is skipped here while it plays there, the jam itself
    // still there. One guest's failure cannot diagnose the rest of the room.
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let resolver = gus.client.stream_resolver().expect("a guest resolves its streams");
    assert!(matches!(resolver.resolve("jam-song:0/s1"), Some(Err(_))));
    gus.until("offer P2P before skipping", |r| r.jam_view().filter(|v| v.peer_prompt && v.unplayable.is_empty()));
    assert!(!host.remote.jam_view().unwrap().peer_prompt);
    gus.remote.clone().jam_peer_answer(false);
    assert!(resolver.resolve("jam-song:0/s1").unwrap().is_err());
    let view = gus.until("the song skipped here", |r| r.jam_view().filter(|v| v.unplayable == ["s1"] && gus_leads.last() == Some(None)));
    assert_eq!((view.members.len(), view.listening), (3, Listening::Playing));
    assert_eq!(host.remote.jam_view().unwrap().guests, JamGuests::Listen);
    assert!(dee.remote.jam_view().unwrap().unplayable.is_empty());
    gus.remote.clone().listen(false);
    assert_eq!(gus.remote.jam_view().map(|v| v.listening), Some(Listening::Watching));
    relay.close();
}

#[test]
fn a_guest_leaving_its_jam_stops_playing_along_at_once() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2"], 0);
    let link = opened(&host);
    host.remote.clone().jam_along(true);
    let gus = Device::guest(&relay, link, "Gus");
    let leads = Arc::new(Leads::default());
    gus.remote.follow_with(Some(leads.clone()));
    gus.remote.clone().listen(true);
    host.remote.clone().played(Playing { playing: true, position_ms: 30_000, rate: 1.0, index: Some(0), volume: None, ..Default::default() });
    gus.until("the host's place", |_| leads.last().flatten());

    gus.remote.clone().jam_leave();
    assert_eq!(leads.last(), Some(None), "nothing to follow once left");
    let given = leads.0.lock().len();
    host.remote.clone().played(Playing { playing: true, position_ms: 60_000, rate: 1.0, index: Some(1), volume: None, ..Default::default() });
    gus.remote.clone().stop();
    assert_eq!(leads.0.lock().len(), given, "the host is followed no more");
    relay.close();
}

#[test]
fn an_unusable_relay_is_rejected_before_switching_profiles() {
    let relay = Relay::new();
    let seal = nori_sync::JamSeal::hosting();
    let link = nori_remote::app_invite("http://public.example", &seal.key_text(), &seal.host_text());
    let join = jam_join(relay.clone(), nori_core::settings_store::Settings::new(), None, link, "Me".into());
    assert!(matches!(relay.sim.run("invalid invite", join), Err(nori_core::remote::JamError::InvalidInvite)));
    relay.close();
}

/// Its own invite, to the jam open or one it ended (also after the app started again), changes nothing
/// and asks nothing.
#[test]
fn a_device_knows_its_own_jams_invites_and_ended_ones() {
    let dir = nori_testdir::TempDir::new("remote-invites");
    let relay = Relay::new();
    let host = Device::kept(&relay, &dir, DeviceKind::Phone, "Host");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let join = |d: &Device, link: &str| relay.sim.run("a request", jam_join(relay.clone(), d.core.session.settings.clone(), Some(d.remote.clone()), link.into(), "Me".into())).unwrap();
    let link = opened(&host);
    let (_, invite) = link.split_once('#').expect("a web invite");
    let app_link = format!("nori://jam?{invite}");
    assert_eq!((join(&host, &link), join(&host, &app_link)), (JamJoin::Own, JamJoin::Own));

    host.remote.clone().jam_close();
    assert_eq!(join(&host, &link), JamJoin::Ended);
    host.remote.clone().stop();
    let again = Device::kept(&relay, &dir, DeviceKind::Phone, "Host");
    assert_eq!(join(&again, &link), JamJoin::Ended, "after the app started again");
    assert_eq!(join(&again, &app_link), JamJoin::Ended);
    assert!(again.remote.jam_view().is_none());

    let desks = opened(&desk);
    assert!(matches!(join(&again, &desks), JamJoin::Joined { .. }), "another device of the account may join");
    relay.close();
}

/// A LAN jam host's two doors: the first fails, after a while on the clock; the second takes the join and
/// keeps the time it was signed with, beside the clock's as it came.
struct Doors {
    sim: Arc<Native>,
    joins: Mutex<Vec<(i64, i64)>>,
}

#[async_trait::async_trait]
impl Transport for Doors {
    async fn get(&self, url: String, _timeout_ms: u32) -> Result<TransportResponse, TransportError> {
        if url.starts_with("http://127.0.0.1:1/") {
            self.sim.sleep(Duration::from_secs(30)).await;
            return Err(TransportError::Failed { kind: FailureKind::Connect, detail: Some("timed out".into()) });
        }
        let signed = nori_remote::lan::query(&url, "ts").and_then(|ts| ts.parse().ok()).expect("a signed join");
        self.joins.lock().push((signed, self.sim.unix_ms()));
        Ok(TransportResponse { status: 200, body: Vec::new(), headers: Vec::new() })
    }

    async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> {
        self.get(request.url, 0).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> nori_core::transport::Network {
        nori_core::transport::Network::Unmetered
    }
}

/// A LAN join reaches the host's second address once the first failed slowly, signed with the time it
/// is sent there: the door checks it against its clock.
#[test]
fn a_lan_join_is_signed_as_each_door_is_asked() {
    let relay = Relay::new();
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let doors = Arc::new(Doors { sim: relay.sim.clone(), joins: Mutex::default() });
    let link = "nori://jam?s=http://127.0.0.1:1&s=http://127.0.0.1:2&k=lan-sesame".to_string();
    let joined = relay.sim.run("a join", jam_join(doors.clone(), desk.core.session.settings.clone(), Some(desk.remote.clone()), link, "Me".into())).unwrap();
    assert!(matches!(joined, JamJoin::Joined { .. }), "{joined:?}");
    let joins = doors.joins.lock().clone();
    assert_eq!(joins.len(), 1);
    assert_eq!(joins[0].0, joins[0].1, "signed as sent");
    relay.close();
}

/// A guest of `host`'s jam `link`, listening along: its leads.
fn listening_guest(relay: &Arc<Relay>, host: &Device, link: String) -> (Device, Arc<Leads>) {
    host.remote.clone().jam_along(true);
    let gus = Device::guest(relay, link, "Gus");
    let leads = Arc::new(Leads::default());
    gus.remote.follow_with(Some(leads.clone()));
    gus.remote.clone().listen(true);
    host.remote.clone().played(Playing { playing: true, position_ms: 30_000, rate: 1.0, index: Some(0), volume: None, ..Default::default() });
    gus.until("the host's place", |_| leads.last().flatten());
    (gus, leads)
}

#[test]
fn a_guest_can_stop_listening_and_rejoin_the_live_song() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2"], 0);
    let link = opened(&host);
    host.remote.clone().jam_along(true);
    let gus = Device::guest(&relay, link, "Gus");
    let leads = Arc::new(Leads::default());
    gus.remote.follow_with(Some(leads.clone()));
    let button = |state| gus.until("guest audio", |r| r.jam_controls().filter(|c| c.audio == state));
    button(Some(JamAudio::Muted));
    gus.remote.clone().listen(true);
    button(Some(JamAudio::Listening));
    gus.until("first song", |_| leads.last().flatten());
    gus.remote.clone().listen(false);
    button(Some(JamAudio::Paused));
    assert_eq!(leads.last(), Some(None));
    // While the host is paused too, the guest may come back, and hears the host's play.
    let host_plays = |on| host.remote.clone().played(Playing { playing: on, index: Some(0), rate: 1.0, ..Default::default() });
    host_plays(false);
    gus.until("the host's pause", |r| r.jam_playing().filter(|m| !m.playing));
    button(Some(JamAudio::Paused));
    gus.remote.clone().listen(true);
    button(Some(JamAudio::HostPaused));
    host_plays(true);
    button(Some(JamAudio::Listening));
    gus.remote.clone().listen(false);
    button(Some(JamAudio::Paused));
    host.playing(&["s1", "s2"], 1);
    host.remote.clone().played(Playing { playing: true, index: Some(1), position_ms: 41_000, rate: 1.0, ..Default::default() });
    button(Some(JamAudio::Paused));
    assert_eq!(leads.last(), Some(None), "a host resume cannot undo a local pause");
    gus.remote.clone().listen(true);
    let lead = gus.until("the live song", |_| leads.last().flatten().filter(|l| l.songs[l.index].id == "s2" && l.ms >= 41_000.0));
    assert!(lead.playing);
    assert!(host.ops.try_recv().is_err());
    host.remote.clone().jam_along(false);
    button(None);
    relay.close();
}

#[test]
fn a_guest_follows_its_host_resuming_after_a_pause() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2"], 0);
    let link = opened(&host);
    let (gus, leads) = listening_guest(&relay, &host, link);
    // The target can arrive while the guest still has the old queue cursor.
    host.remote.clone().played(Playing { playing: true, buffering: true, position_ms: 5_000, rate: 0.0, index: Some(1), ..Default::default() });
    let target = gus.until("a pending jump", |_| leads.last().flatten().filter(|l| l.preparing));
    assert_eq!((target.index, target.ms, target.playing), (1, 5_000.0, false));
    host.remote.clone().played(Playing { playing: false, position_ms: 31_000, rate: 1.0, index: Some(0), volume: None, ..Default::default() });
    gus.until("the host's pause", |_| leads.last().flatten().filter(|l| !l.playing && !l.preparing));
    host.remote.clone().played(Playing { playing: true, position_ms: 31_000, rate: 1.0, index: Some(0), volume: None, ..Default::default() });
    let l = gus.until("the host playing again", |_| leads.last().flatten().filter(|l| l.playing)).clone();
    assert!((l.ms - 31_000.0).abs() < 50.0, "the guest starts where the host resumed, not {}", l.ms);
    relay.close();
}

/// A computer that sleeps, or a page the browser froze, leaves its socket open, and the sync server may
/// not notice: the guest does, when the host's song ended and nothing came, or a request got no answer.
#[test]
fn a_guest_notices_that_its_host_fell_asleep() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Desktop, "Host");
    host.playing(&["s1", "s2", "s3"], 0);
    let guest = Device::guest(&relay, opened(&host), "Gus");
    let net = &host.group.as_ref().unwrap().1;
    let gone = |r: &Remote| r.jam_view().filter(|v| v.host_gone).map(|_| ());
    let here = |r: &Remote| r.jam_view().filter(|v| !v.host_gone && v.lists_people()).map(|_| ());
    guest.until("the host's queue", |r| r.jam_view().filter(|v| v.queue.is_some() && v.lists_people()));

    // In the middle of a song nothing is expected of it.
    let start = relay.sim.now_us();
    net.sleep(true);
    relay.sim.pass(Duration::from_secs(190));
    assert_eq!(gone(&guest.remote), None, "the song still plays");
    guest.until("the host's sleep noticed", gone);
    let after = (relay.sim.now_us() - start) / 1_000_000;
    assert!((215..235).contains(&after), "told {after} s after the host went, with 195 s left of its song");

    // It wakes on the same connection, somewhere else than the guest thinks, and answers what waited.
    net.sleep(false);
    guest.until("the host back", here);
    host.remote.clone().played(Playing { playing: true, position_ms: 42_000, index: Some(1), ..Default::default() });
    guest.until("the host's place", |r| r.jam_view().and_then(|v| v.queue).filter(|q| q.index == Some(1)));

    // Paused it has nothing to say, however long, and is not asked.
    host.remote.clone().played(Playing { playing: false, position_ms: 42_000, index: Some(1), ..Default::default() });
    guest.until("the pause", |r| r.jam_view().and_then(|v| v.queue).filter(|q| !q.playing));
    net.sleep(true);
    relay.sim.pass(Duration::from_secs(20 * 60));
    assert_eq!(gone(&guest.remote), None, "a paused host may be silent");
    let start = relay.sim.now_us();
    guest.remote.clone().jam_act(Op::Request { song: Song { id: "s9".into(), ..Default::default() } });
    guest.until("the host's sleep noticed by a request", gone);
    let after = (relay.sim.now_us() - start) / 1_000_000;
    assert!((12..20).contains(&after), "told {after} s after the request");

    // The request waited for it. Awake for less than 5 minutes later, the jam goes on.
    relay.sim.pass(Duration::from_secs(4 * 60));
    net.sleep(false);
    guest.until("the host back again", here);
    host.until("the request", |r| r.jam_view().filter(|v| v.pending.iter().any(|p| p.song.id == "s9")));
    assert!(guest.shown.ended.lock().is_empty());

    // Asleep for longer, it is over for the guest.
    net.sleep(true);
    guest.remote.clone().jam_act(Op::Next);
    guest.until("the end", |_| (!guest.shown.ended.lock().is_empty()).then_some(()));
    relay.close();
}

/// A host that says what it plays when it plays it is never asked whether it is there, and one whose
/// song runs past its stated length only now and then.
#[test]
fn a_host_that_speaks_on_time_is_not_asked() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2", "s3", "s4"], 0);
    let guest = Device::guest(&relay, opened(&host), "Gus");
    guest.until("the host's queue", |r| r.jam_view().filter(|v| v.queue.is_some() && v.lists_people()));
    let play = |index, position_ms| host.remote.clone().played(Playing { playing: true, position_ms, index: Some(index), ..Default::default() });
    // Count requests separately from clock samples. Ten minutes covers either
    // three or four samples, depending on where the interval starts.
    let times = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sent = times.clone();
    guest.group.as_ref().unwrap().1.lag(move |_, time| {
        if time { sent.fetch_add(1, Ordering::Relaxed); }
        Duration::ZERO
    });
    let requests = || guest.billed() - times.load(Ordering::Relaxed);
    let said = |run: &dyn Fn()| {
        let before = requests();
        run();
        requests() - before
    };
    host.remote.clone().played(Playing { playing: false, position_ms: 5_000, index: Some(0), ..Default::default() });
    relay.sim.pass(Duration::from_secs(60));
    let quiet = said(&|| relay.sim.pass(Duration::from_secs(600)));

    // Three songs, each said 10 seconds after the last ended, as from a deep buffer.
    let on_time = said(&|| for index in 1..4 {
        play(index, 10_000);
        relay.sim.pass(Duration::from_secs(200));
    });
    assert_eq!(on_time, quiet, "nothing was asked");

    // The last one's end never comes: asked about once a minute, it answers, and stays.
    let long = said(&|| for _ in 0..10 {
        relay.sim.pass(Duration::from_secs(60));
        assert!(guest.remote.jam_view().is_some_and(|v| !v.host_gone));
    });
    assert_eq!(quiet, 0, "a paused host is not asked");
    assert!((5..=10).contains(&long), "{long} requests");
    relay.close();
}

#[test]
fn a_guest_hears_its_jam_end_and_stops_playing_along() {
    // Ended by the host, this guest sent out by it, or the host gone for 5 minutes (the sync server out of
    // reach).
    for how in ["closed", "kicked", "gone"] {
        let relay = Relay::new();
        let host = Device::account(&relay, DeviceKind::Phone, "Host");
        host.playing(&["s1", "s2"], 0);
        let link = opened(&host);
        let (gus, leads) = listening_guest(&relay, &host, link);
        match how {
            "closed" => host.remote.clone().jam_close(),
            "kicked" => {
                let you = gus.until("its place in the jam", |r| r.jam_view()).you;
                host.until("its guest", |r| r.jam_view().filter(|v| v.members.iter().any(|m| m.id == you)));
                host.remote.clone().jam_act(Op::Kick { member: you });
            }
            _ => {
                relay.sync.wall(true);
                host.group.as_ref().unwrap().1.drop_all();
                relay.sim.pass(Duration::from_secs(4 * 60));
                assert!(gus.shown.ended.lock().is_empty(), "the host may come back for 5 minutes");
                assert!(gus.remote.jam_view().is_some_and(|v| v.host_gone));
            }
        }
        gus.until(&format!("the end, {how}"), |_| (!gus.shown.ended.lock().is_empty()).then_some(()));
        assert_eq!(*gus.shown.ended.lock(), [Some("Host".to_string())], "{how}");
        assert_eq!(leads.last(), Some(None), "nothing to follow");
        assert!(gus.remote.jam_view().is_none());
        gus.remote.clone().stop();
        assert_eq!(gus.shown.ended.lock().len(), 1, "told once");
        assert!(host.shown.ended.lock().is_empty(), "the host was in no one's jam");
        if how == "gone" {
            host.until("the host's jam over too", |r| r.jam_view().is_none().then_some(()));
        }
        relay.close();
    }
}

#[test]
fn a_guest_profile_opened_after_its_jam_ended_hears_so_at_once() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    let link = opened(&host);
    host.remote.clone().jam_close();
    let room = room_of(&link);
    eventually(&relay, "the host gone from the room", || relay.sync.members(&room) == 0);
    // The app opens on the guest profile: no host in the jam's room, which ends once it has been empty
    // of one for 5 minutes.
    let gus = Device::guest(&relay, link, "Gus");
    gus.remote.clone().watch(true);
    relay.sim.pass(Duration::from_secs(4 * 60));
    assert!(gus.shown.ended.lock().is_empty());
    gus.until("the end", |_| (!gus.shown.ended.lock().is_empty()).then_some(()));
    assert_eq!(*gus.shown.ended.lock(), [None], "no host was ever seen");
    relay.close();
}

#[test]
fn a_guest_leaves_at_once_offline() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2"], 0);
    let link = opened(&host);
    let (gus, leads) = listening_guest(&relay, &host, link);
    relay.sync.wall(true);
    gus.group.as_ref().unwrap().1.drop_all();
    gus.remote.clone().jam_leave();
    assert_eq!(leads.last(), Some(None), "its music stops here at once");
    gus.remote.clone().stop();
    assert!(gus.shown.ended.lock().is_empty(), "left, not ended by the host");
    relay.close();
}

/// As in Spotify's Jam: an admin's player controls reach the host's playback, every listener's; a plain
/// guest's pause holds only its own listening (the platform's to carry out), and it skips nothing.
#[test]
fn jam_controls_reach_by_role() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2"], 0);
    let link = opened(&host);
    host.remote.clone().jam_along(true);
    let guest_of = |name: &str| {
        let d = Device::guest(&relay, link.clone(), name);
        d.remote.follow_with(Some(Arc::new(Leads::default())));
        d.remote.clone().listen(true);
        d.remote.clone().played(Playing { playing: true, position_ms: 30_000, index: Some(0), ..Default::default() });
        d
    };
    let gus = guest_of("Gus");
    let dee = guest_of("Dee");
    host.remote.clone().played(Playing { playing: true, position_ms: 30_000, index: Some(0), ..Default::default() });
    let dee_id = dee.until("the jam", |r| r.jam_view().filter(|v| v.members.len() == 3)).you;
    host.remote.clone().jam_act(Op::Promote { member: dee_id, admin: true });
    let admin = dee.until("Dee's role", |r| r.jam_controls().filter(|c| c.controls.skip == Reach::Jam));
    let controls = Controls { play_pause: Reach::Jam, skip: Reach::Jam, seek: Reach::Jam, reorder: Reach::Jam, volume: Reach::Here };
    assert_eq!(admin, JamControls { controls, audio: Some(JamAudio::Listening), asks: false, playing: true, paused_here: false, waiting: false });

    // The guest's own pause: carried out here, nothing sent; the jam plays on.
    gus.until("Gus's controls", |r| r.jam_controls().filter(|c| c.playing));
    assert_eq!(gus.remote.clone().jam_press(Op::Pause), Reach::Here);
    gus.remote.clone().played(Playing { playing: false, held: true, position_ms: 31_000, index: Some(0), ..Default::default() });
    let paused = gus.until("paused here", |r| r.jam_controls().filter(|c| c.paused_here));
    let controls = Controls { play_pause: Reach::Here, skip: Reach::Nowhere, seek: Reach::Nowhere, reorder: Reach::Nowhere, volume: Reach::Here };
    assert_eq!(paused, JamControls { controls, audio: Some(JamAudio::Paused), asks: true, playing: false, paused_here: true, waiting: false });
    // Playing on, its music does not come: that is no pause.
    gus.remote.clone().played(Playing { playing: false, position_ms: 31_000, index: Some(0), ..Default::default() });
    gus.until("no pause", |r| r.jam_controls().filter(|c| c.playing && !c.paused_here && c.audio == Some(JamAudio::Listening)));
    gus.remote.clone().played(Playing { playing: true, buffering: true, waiting: true, position_ms: 31_000, index: Some(0), ..Default::default() });
    gus.until("the network", |r| r.jam_controls().filter(|c| c.playing && c.waiting));
    gus.remote.clone().played(Playing { playing: false, held: true, position_ms: 31_000, index: Some(0), ..Default::default() });
    gus.until("paused here again", |r| r.jam_controls().filter(|c| c.paused_here));
    gus.remote.clone().listen(true);
    assert_eq!(gus.told(), Op::Play, "a media-key pause resumes on this device");
    for op in [Op::Next, Op::Seek { ms: 1_000 }, Op::Move { from: 0, to: 1, rev: 0 }] {
        assert_eq!(gus.remote.clone().jam_press(op), Reach::Nowhere);
    }
    assert_eq!(gus.remote.clone().jam_press(Op::Play), Reach::Here, "play joins the jam again");
    // A guest's control sent all the same (an older client) is refused.
    gus.remote.clone().jam_act(Op::Next);
    assert_eq!(gus.until("the refusal", |r| r.jam_view().and_then(|v| v.refused)), Refusal::NotAllowed);
    assert!(host.ops.try_recv().is_err(), "nothing from the plain guest");
    // Promoted while paused here, the toggle joins the jam again here.
    let gus_id = gus.remote.jam_view().unwrap().you;
    host.remote.clone().jam_act(Op::Promote { member: gus_id, admin: true });
    gus.until("Gus promoted", |r| r.jam_controls().filter(|c| c.controls.skip == Reach::Jam && c.paused_here));
    assert_eq!(gus.remote.jam_op(Press::Toggle), Some(Op::Play));
    assert_eq!(gus.remote.clone().jam_press(Op::Play), Reach::Here);
    assert!(host.ops.try_recv().is_err(), "nothing for the host");

    // The admin's pause and skip are the host's.
    assert_eq!(dee.remote.clone().jam_press(Op::Pause), Reach::Jam);
    assert_eq!(host.told(), Op::Pause);
    assert_eq!(dee.remote.clone().jam_press(Op::Next), Reach::Jam);
    assert_eq!(host.told(), Op::Next);
    let blue = Song {
        id: "s5".into(),
        title: "Blue".into(),
        ..Default::default()
    };
    let replace = Op::Replace {
        songs: vec![blue.clone()],
        index: 0,
        position_ms: 0,
        play: true,
        order: None,
        shuffle: false,
        repeat: 0,
        transfer: None, listen: None, mix: None, marks: None, jam: None,
    };
    assert_eq!(dee.remote.clone().jam_press(replace.clone()), Reach::Jam);
    assert_eq!(
        host.told(),
        replace,
        "an admin's tap plays rather than requesting a queue addition"
    );
    host.core.session.register(vec![blue]);
    host.core
        .session
        .set(vec![ItemKey::own("s5")], Some(0), false, None);
    host.remote.clone().played(Playing {
        playing: true,
        index: Some(0),
        ..Default::default()
    });
    dee.until("the admin's new queue", |r| {
        r.jam_playing()
            .filter(|m| m.rows.len() == 1 && m.rows[0].song.id == "s5")
    });
    let song = Song {
        id: "s4".into(),
        title: "Four".into(),
        ..Default::default()
    };
    let add = Op::Add {
        songs: vec![song.clone()],
        next: false,
    };
    assert_eq!(dee.remote.clone().jam_press(add.clone()), Reach::Jam);
    assert_eq!(host.told(), add);
    host.core.session.register(vec![song]);
    host.core
        .session
        .take(1, vec![ItemKey::own("s4")], vec![Hand::Last]);
    host.remote.clone().played(Playing {
        playing: true,
        index: Some(0),
        ..Default::default()
    });
    dee.until("the admin's queue addition", |r| {
        r.jam_playing()
            .filter(|m| m.rows.iter().any(|row| row.song.id == "s4"))
    });
    assert!(dee.remote.jam_view().unwrap().pending.is_empty());
    assert_eq!(
        dee.remote.jam_added().get(&1).map(String::as_str),
        Some("Dee")
    );
    relay.close();
}

/// A jam guest's pick by its role (`jam_play`, `jam_add`): a plain guest's is asked of the host, the
/// song it would start; an admin's goes straight into the jam's queue.
#[test]
fn a_jam_pick_is_asked_or_sent_by_role() {
    use nori_core::jam_pick::Picked;
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2"], 0);
    let link = opened(&host);
    host.remote.clone().jam_along(true);
    let guest_of = |name: &str| {
        let d = Device::guest(&relay, link.clone(), name);
        d.remote.follow_with(Some(Arc::new(Leads::default())));
        d.remote.clone().listen(true);
        d
    };
    let (gus, dee) = (guest_of("Gus"), guest_of("Dee"));
    host.remote.clone().played(Playing { playing: true, position_ms: 30_000, index: Some(0), ..Default::default() });
    let dee_id = dee.until("the jam", |r| r.jam_view().filter(|v| v.members.len() == 3)).you;
    host.remote.clone().jam_act(Op::Promote { member: dee_id, admin: true });
    dee.until("Dee's role", |r| r.jam_controls().filter(|c| !c.asks));
    gus.until("Gus's controls", |r| r.jam_controls());
    let song = |id: &str| Song { id: id.into(), title: id.into(), ..Default::default() };

    assert_eq!(gus.remote.clone().jam_play(vec![song("s7"), song("s8")], 1, false), Picked::Asked { title: "s8".into() });
    host.until("Gus's request", |r| r.jam_view().filter(|v| v.pending.len() == 1 && v.pending[0].song.id == "s8"));
    assert!(host.ops.try_recv().is_err(), "asked, not played");

    assert_eq!(dee.remote.clone().jam_add(vec![song("s9")], true), Picked::Sent);
    assert_eq!(host.told(), Op::Add { songs: vec![song("s9")], next: true });
    relay.close();
}

/// Starting a jam brings the playback back to this device. Picked while it runs, another of my devices gets
/// both: the queue, and the jam to host.
#[test]
fn a_jam_starts_here_and_goes_with_the_playback() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored", |r| r.active().filter(|m| m.id == phone_id));

    relay.sim.run("a request", desk.remote.clone().jam_open()).unwrap();
    assert_eq!(phone.told(), Op::Pause);
    let queue = desk.told();
    assert!(matches!(queue, Op::Replace { play: true, .. }));
    desk.took(&queue);
    desk.until("playing here", |r| r.active().is_none().then_some(()));

    desk.remote.clone().pick(Some(phone_id.clone()));
    assert!(matches!(phone.told(), Op::Replace { .. }));
    phone.until("the jam on the phone", |r| r.jam_view().filter(|v| v.hosting && v.device.is_none()));
    desk.until("the phone's jam", |r| r.jam_view().filter(|v| v.hosting && v.device.as_deref() == Some("Phone")));
    relay.close();
}

/// `d` (its remote on, its picker open) as another of my devices.
fn mine(relay: &Arc<Relay>, kind: DeviceKind, name: &str) -> Device {
    let d = Device::account(relay, kind, name);
    d.remote.clone().serve(true);
    d.remote.clone().watch(true);
    d
}

/// Each of `devices` lists every other one.
fn listed(devices: &[&Device]) {
    for d in devices {
        for other in devices.iter().filter(|o| o.remote.id() != d.remote.id()) {
            let id = other.remote.id();
            d.until("my other device", |r| r.devices().into_iter().find(|d| d.id == id && d.state.as_ref().is_some_and(|s| s.takes_jam)));
        }
    }
}

/// The jam's host as guest `d` sees it, once `name` is it and says what plays.
fn hosted_by(d: &Device, name: &str) -> JamView {
    d.until("the jam's host", |r| r.jam_view().filter(|v| v.host() == name && v.queue.is_some()))
}

/// `from` is told to pause, and does.
fn pauses(from: &Device) {
    assert_eq!(from.told(), Op::Pause);
    from.remote.clone().played(Playing { playing: false, index: Some(0), ..Default::default() });
}

/// The queue handed to `to` with the jam, taken and playing there.
fn plays_on(to: &Device) -> i64 {
    let queue = to.told();
    let Op::Replace { songs, position_ms, jam: None, .. } = &queue else { panic!("not the queue: {queue:?}") };
    let ids: Vec<&str> = songs.iter().map(|s| s.id.as_str()).collect();
    to.took(&queue);
    to.playing(&ids, 0);
    *position_ms
}

fn speaker_via(device: String) -> nori_core::remote::ReachedOutput {
    let output = nori_remote::wire::CastOutput { plugin: "p".into(), id: "kitchen".into(), name: "Kitchen".into(), look: Default::default() };
    nori_core::remote::ReachedOutput { device, via: "Desk".into(), output }
}

/// Beta.2 advertises speakers and reports the last command it obeyed, but has no queue receipt.
#[test]
fn casting_through_an_older_desktop_waits_for_the_handed_queue() {
    use nori_remote::wire::{Entry, Obeyed};

    for case in ["idle", "paused", "paged", "refused", "same revision", "other command", "other receipt", "other occurrence", "other source"] {
        let relay = Relay::new();
        let phone = mine(&relay, DeviceKind::Phone, "Phone");
        let desk = Puppet::new(&relay, "desk");
        let mut ids = vec!["a", "a", "b"];
        if case == "paged" { ids.resize(50, "c"); }
        phone.playing(&ids, 1);
        let output = speaker_via(desk.id.clone()).output;
        let announce = |state: DeviceState| {
            let member = Member { id: desk.id.clone(), name: "Desk".into(), kind: DeviceKind::Desktop, state: Some(state) };
            desk.say(None, GroupSaid::Here { member: Box::new(member), ask: false, instance: Some(1), catalogs: vec![] });
        };
        let mut old = DeviceState { instance: Some(1), seq: 1, outputs: vec![output.clone()], takes_jam: true, listen_handoff: true, ..Default::default() };
        if matches!(case, "paused" | "same revision") {
            old.rev = 7;
            old.index = Some(1);
            old.len = 3;
            old.entries = ids.iter().enumerate().map(|(i, id)| Entry { index: i as u32, turn: i as u32, id: id.to_string(), ..Default::default() }).collect();
            if case == "paused" { old.entries[2].id = "old".into(); }
        }
        let speaker = phone.until("speaker advertised by the desktop", |r| {
            announce(old.clone());
            r.outputs().into_iter().find(|o| o.device == desk.id)
        });
        phone.remote.clone().cast_on(speaker);
        assert_eq!(phone.told(), Op::Pause);
        phone.remote.clone().played(Playing { playing: false, index: Some(1), ..Default::default() });
        let (from, id, op) = relay.sim.until("the phone's queue", || desk.commands().into_iter().find(|(_, _, op)| matches!(op, Op::Replace { .. })));
        let Op::Replace { songs, index, jam: None, .. } = op else { panic!("expected a non-jam transfer") };
        assert_eq!(index, 1);
        let ack = |refusal| desk.say(Some(&phone), GroupSaid::Event { from: desk.id.clone(), to: from.clone(), body: Body::Ack { id, refusal }, at: None });
        let casts = || desk.commands().into_iter().filter_map(|(_, _, op)| match op { Op::CastTo { output } => Some(output), _ => None }).collect::<Vec<_>>();
        let obeyed = vec![Obeyed { from: from.clone(), id }];
        let entries = songs.iter().enumerate().map(|(i, song)| Entry::of(i as u32, i as u32, song, None)).collect();
        let mut playing = DeviceState { seq: 4, rev: old.rev + 1, len: songs.len() as u32, index: Some(index), entries, playing: true, obeyed: obeyed.clone(), ..old.clone() };
        match case {
            "same revision" => playing.rev = old.rev,
            "other command" => playing.obeyed[0].id += 1,
            "other receipt" => playing.received_queue = Some(Obeyed { from: from.clone(), id: id + 1 }),
            "other occurrence" => playing.index = Some(0),
            "other source" => playing.entries[2].source = Some("another".into()),
            _ => {}
        }
        match case {
            "paused" => {
                ack(None);
                // Acceptance can precede installation. Even a new revision may still have the wrong tail.
                announce(DeviceState { seq: 2, obeyed: obeyed.clone(), ..old.clone() });
                announce(DeviceState { seq: 3, rev: old.rev + 1, playing: true, obeyed, ..old });
            }
            "paged" => {
                ack(None);
                announce(DeviceState { entries: playing.entries[..42].to_vec(), ..playing.clone() });
            }
            _ => announce(playing.clone()),
        }
        relay.sim.pass(Duration::from_millis(300));
        assert!(casts().is_empty(), "{case}: wait for acceptance and the new queue");
        assert_eq!(phone.shown.casts_stopped.load(Ordering::Relaxed), 0);
        match case {
            "paused" => announce(DeviceState { rev: playing.rev + 1, ..playing }),
            "paged" => {
                let (_, id, _) = desk.commands().into_iter().find(|(_, _, op)| matches!(op, Op::Page { from: 42, .. })).expect("the rest of the queue");
                let body = Body::Page { id, rev: playing.rev, from: 42, entries: playing.entries.split_off(42), digest: None, edit: None, waits: true };
                desk.say(Some(&phone), GroupSaid::Event { from: desk.id.clone(), to: from.clone(), body, at: None });
            }
            _ => ack((case == "refused").then_some(Refusal::NotAllowed)),
        }
        relay.sim.pass(Duration::from_millis(300));
        let cast = matches!(case, "idle" | "paused" | "paged");
        assert_eq!(casts(), if cast { vec![output] } else { vec![] }, "{case}: cast only the accepted queue");
        assert_eq!(phone.shown.casts_stopped.load(Ordering::Relaxed), usize::from(cast));
        relay.close();
    }
}

#[test]
fn casting_through_a_device_waits_for_it_to_take_the_queue_or_jam() {
    for (paired, jam) in [(false, true), (true, true), (true, false)] {
        let relay = Relay::new();
        let phone = mine(&relay, DeviceKind::Phone, "Phone");
        let desk = mine(&relay, DeviceKind::Desktop, "Desk");
        let tv = mine(&relay, DeviceKind::Tv, "TV");
        listed(&[&phone, &desk, &tv]);
        phone.playing(&["s1"], 0);
        if jam { opened(&phone); }
        let controller = if paired {
            tv.until("the phone plays", |r| r.devices().into_iter().find(|d| d.id == phone.remote.id() && d.now.is_some()));
            tv.remote.clone().pick(Some(phone.remote.id()));
            if jam {
                tv.until("the phone hosts", |r| r.jam_view().filter(|v| v.device.as_deref() == Some("Phone")));
            }
            &tv
        } else {
            &phone
        };
        let speaker = speaker_via(desk.remote.id());
        controller.remote.clone().cast_on(speaker.clone());
        assert_eq!(phone.shown.casts_stopped.load(Ordering::Relaxed), 0);
        pauses(&phone);
        plays_on(&desk);
        assert_eq!(desk.told(), Op::CastTo { output: speaker.output });
        eventually(&relay, "the previous cast ends", || phone.shown.casts_stopped.load(Ordering::Relaxed) == 1);
        relay.close();
    }
}

#[test]
fn picking_a_device_left_playing_moves_the_jam_hosted_here_on_the_first_tap() {
    let relay = Relay::new();
    let phone = mine(&relay, DeviceKind::Phone, "Phone");
    let desk = mine(&relay, DeviceKind::Desktop, "Desk");
    desk.playing(&["house"], 0);
    listed(&[&phone, &desk]);
    let id = desk.remote.id();
    phone.until("desk playing", |r| r.devices().into_iter().find(|d| d.id == id && d.page == Some(DevicePage::Connect)));
    phone.remote.clone().pick(Some(id.clone()));
    phone.until("desk controlled", |r| r.active());
    phone.remote.clone().disconnect(id.clone());
    assert!(phone.remote.active().is_none());

    phone.playing(&["party"], 0);
    let link = opened(&phone);
    phone.remote.clone().pick(Some(id));
    pauses(&phone);
    plays_on(&desk);
    desk.until("the same jam on the desk", |r| {
        r.jam_view().filter(|v| v.hosting && v.device.is_none() && v.link.as_deref() == Some(link.as_str()))?
            .queue.filter(|q| q.playing && q.entries.iter().any(|e| e.id == "party"))
    });
    relay.close();
}

/// Hosting, one of my devices hands the playback to another, which hosts the jam on: the same invite, guests,
/// roles, requests and settings. It goes back the same way, taken from there or asked for by a third.
#[test]
fn a_jam_moves_between_my_devices_with_its_guests() {
    let relay = Relay::new();
    let (phone, desk, tv) = (mine(&relay, DeviceKind::Phone, "Phone"), mine(&relay, DeviceKind::Desktop, "Desk"), mine(&relay, DeviceKind::Tv, "TV"));
    listed(&[&phone, &desk, &tv]);
    phone.playing(&["s1", "s2"], 0);
    let link = opened(&phone);
    let bo = Device::guest(&relay, link.clone(), "Bo");
    let bo_id = bo.until("Bo in", |r| r.jam_view().filter(|v| v.queue.is_some())).you;
    phone.remote.clone().jam_act(Op::Promote { member: bo_id.clone(), admin: true });
    phone.remote.clone().jam_ask_first(true);
    phone.remote.clone().jam_nearby(true);
    let cy = Device::guest(&relay, link.clone(), "Cy");
    let cy_id = cy.until("Cy waits", |r| r.jam_view().filter(|v| v.waiting)).you;
    let dee = Device::guest(&relay, link.clone(), "Dee");
    dee.until("Dee waits", |r| r.jam_view().filter(|v| v.waiting));
    let dee_id = dee.remote.id();
    phone.until("Dee knocks", |r| r.jam_view().filter(|v| v.knocking.len() == 2));
    phone.remote.clone().jam_act(Op::Admit { member: dee_id, accept: true });
    dee.until("Dee in", |r| r.jam_view().filter(|v| !v.waiting && v.queue.is_some()));
    dee.remote.clone().jam_act(Op::Request { song: Song { id: "wish".into(), title: "Wish".into(), ..Default::default() } });
    phone.until("the wish", |r| r.jam_view().filter(|v| v.pending.len() == 1));

    let as_it_was = |on: &Device, name: &str| {
        let v = on.until(name, |r| r.jam_view().filter(|v| v.hosting && v.device.is_none() && v.members.len() == 3 && v.knocking.len() == 1));
        assert_eq!(v.link.as_deref(), Some(link.as_str()), "{name}: the same invite");
        assert!(v.ask_first && v.nearby, "{name}: its settings");
        assert_eq!(v.pending[0].song.id, "wish", "{name}: its requests");
        assert!(v.members.iter().any(|m| m.id == bo_id && m.role == Role::Admin), "{name}: {:?}", v.members);
        assert_eq!(v.knocking[0].id, cy_id, "{name}");
        for guest in [&bo, &dee] {
            let v = hosted_by(guest, name);
            assert!(!v.waiting && !v.host_gone && guest.shown.ended.lock().is_empty(), "{name}: no guest sees the jam end");
            guest.until("what plays there", |r| r.jam_view()?.queue.filter(|q| q.playing && q.entries.iter().any(|e| e.id == "s1")));
        }
        assert!(cy.until("Cy still waits", |r| r.jam_view().filter(|v| v.host() == name)).waiting);
        assert_eq!([&phone, &desk, &tv].iter().filter(|d| d.core.session.settings.has_app_value(HOSTED)).count(), 1, "{name}: one device keeps the jam");
        eventually(&relay, "one host and three guests in the room", || relay.sync.members(&room_of(&link)) == 4);
    };

    // Bo listens, all along.
    let leads = Arc::new(Leads::default());
    bo.remote.follow_with(Some(leads.clone()));
    bo.remote.clone().listen(true);
    bo.until("the music", |_| leads.last().flatten().filter(|l| l.playing));
    let heard = leads.0.lock().len();
    // Neither one who listens nor one who watches is shown a pause.
    let pauses_shown = Arc::new(Mutex::new(Vec::new()));
    for (name, guest) in [("Bo", &bo), ("Dee", &dee)] {
        let (remote, seen) = (Arc::downgrade(&guest.remote), pauses_shown.clone());
        *guest.shown.look.lock() = Some(Box::new(move || {
            let Some(r) = remote.upgrade() else { return };
            let (note, playing) = (r.jam_view().and_then(|v| v.note()), r.jam_controls().is_some_and(|c| c.playing));
            if note.is_some() || !playing && name == "Bo" {
                seen.lock().push((name, note, playing));
            }
        }));
    }

    // Picked on the host. The music went on meanwhile, as the guests hear it.
    let at = phone.until("its place", |r| r.jam_view()?.queue);
    // A setting chosen while the old host still shows the jam follows it.
    phone.remote.clone().pick(Some(desk.remote.id()));
    phone.remote.clone().jam_auto_accept(true);
    pauses(&phone);
    let from = plays_on(&desk);
    assert!((0..400).contains(&(from - at.position_ms)), "left at {} ms, goes on from {from} ms", at.position_ms);
    assert!(desk.core.session.runs_on(from).is_some(), "its player starts where the guests are by then");
    phone.until("the jam gone from the phone", |r| r.jam_view().filter(|v| v.device.as_deref() == Some("Desk")));
    as_it_was(&desk, "Desk");
    desk.until("the setting chosen during the move", |r| r.jam_view().filter(|v| v.auto_accept));
    // An admin's button reaches the new host.
    bo.remote.clone().jam_press(Op::Next);
    assert_eq!(desk.told(), Op::Next);

    // Asked for by a third of my devices.
    let (desk_id, phone_id) = (desk.remote.id(), phone.remote.id());
    tv.remote.clone().pick(Some(desk_id.clone()));
    tv.until("the desk's jam", |r| r.jam_view().filter(|v| v.hosting && v.device.as_deref() == Some("Desk")));
    tv.until("the phone paused", |r| r.devices().into_iter().find(|d| d.id == phone_id && d.state.as_ref().is_some_and(|s| !s.playing)));
    tv.remote.clone().pick(Some(phone_id.clone()));
    pauses(&desk);
    plays_on(&phone);
    as_it_was(&phone, "Phone");

    // Taken by the third.
    tv.until("the phone's jam", |r| r.active().filter(|m| m.id == phone_id && m.playing));
    tv.until("the phone's jam", |r| r.jam_view().filter(|v| v.device.as_deref() == Some("Phone")));
    tv.remote.clone().pick(None);
    pauses(&phone);
    plays_on(&tv);
    as_it_was(&tv, "TV");
    // The host's devices pause and start in turn; the guest's music goes on through each move.
    relay.sim.pass(Duration::from_secs(5));
    let leads = leads.0.lock();
    assert_eq!(*pauses_shown.lock(), []);
    assert!(leads.len() > heard && leads[heard..].iter().all(|l| l.as_ref().is_some_and(|l| l.playing)), "{:?}", leads[heard..].iter().map(|l| l.as_ref().map(|l| l.playing)).collect::<Vec<_>>());
    drop(leads);
    relay.close();
}

/// The door and the group can both carry the same press. The second copy must not
/// move playback after the reason for refusing the first has gone away.
#[test]
fn a_retried_transfer_keeps_its_refusal() {
    let relay = Relay::new();
    let host = mine(&relay, DeviceKind::Desktop, "Desk");
    let phone = Puppet::new(&relay, "phone");
    host.playing(&["s1"], 0);
    opened(&host);
    host.until("the older phone", |r| {
        phone.here(DeviceState { seq: 1, ..Default::default() });
        r.devices().into_iter().find(|d| d.id == "phone" && d.state.is_some())
    });
    let ask = |id| {
        let op = Op::Transfer { to: "phone".into(), listen_handoff: false, sources: Vec::new(), takes_jam: false };
        phone.say(Some(&host), GroupSaid::Event { from: "phone".into(), to: host.remote.id(), body: Body::Command { id, jam: None, op: Box::new(op) }, at: None });
    };
    ask(7);
    eventually(&relay, "refused", || phone.answers().contains(&(7, Some(Refusal::NotAllowed))));
    host.remote.clone().jam_close();
    host.until("the jam ended", |r| r.jam_view().is_none().then_some(()));
    ask(7);
    eventually(&relay, "the second answer", || phone.answers().iter().filter(|(id, _)| *id == 7).count() == 2);
    assert!(phone.answers().iter().filter(|(id, _)| *id == 7).all(|(_, why)| *why == Some(Refusal::NotAllowed)));
    assert!(host.ops.try_recv().is_err(), "the retry left the player alone");
    ask(8);
    assert_eq!(host.told(), Op::Pause, "a fresh press can take it now");
    relay.close();
}

/// A device that does not take the jam leaves it, and the queue, where they were: one that never answers,
/// one that refuses, and one with an older nori, which is not even asked and says why.
#[test]
fn a_jam_no_other_device_takes_stays() {
    use nori_core::scrobble::TrackChange;

    for (case, speaker) in [
        ("silent", false), ("refuses", false), ("fast refusal", false), ("paused", false), ("old", false),
        ("old", true), ("refuses", true),
    ] {
        let relay = Relay::new();
        let host = mine(&relay, DeviceKind::Phone, "Phone");
        let tab = Puppet::new(&relay, "tab");
        host.playing(&["s1", "s2"], 0);
        let link = opened(&host);
        let guest = Device::guest(&relay, link.clone(), "Bo");
        hosted_by(&guest, "Phone");
        host.until("the tab there", |r| {
            tab.here(DeviceState { seq: 1, takes_jam: case != "old", listen_handoff: true, ..Default::default() });
            r.devices().into_iter().find(|d| d.id == "tab" && d.state.is_some())
        });
        let started = nori_core::db::now_ms() - 120_000;
        host.core.session.scrobble_track(Some(ItemKey::own("s1")), TrackChange::Moved, true, relay.sim.now_us() / 1_000 - 120_000, started, 0);
        if speaker {
            host.remote.clone().cast_on(speaker_via("tab".into()));
        } else {
            host.remote.clone().pick(Some("tab".into()));
        }
        if case == "old" {
            assert!(host.ops.try_recv().is_err(), "it plays on");
            assert_eq!(host.remote.devices().into_iter().find(|d| d.id == "tab").unwrap().refused, Some(Refusal::JamNeedsUpdate));
        } else {
            assert_eq!(host.told(), Op::Pause);
            if case != "fast refusal" {
                host.remote.clone().played(Playing { playing: false, index: Some(0), ..Default::default() });
            }
            let (from, id, op) = relay.sim.until("the jam offered", || tab.commands().into_iter().find(|(_, _, op)| matches!(op, Op::Replace { .. })));
            let Op::Replace { jam: Some(sealed), .. } = op else { panic!("no jam in it") };
            assert!(!sealed.contains("nori") && host.remote.jam_view().is_some_and(|v| v.device.is_none()), "sealed, and hosted here meanwhile");
            assert!(tab.commands().iter().filter(|(_, i, _)| *i == id).count() == 1);
            host.remote.clone().jam_auto_accept(true);
            if case == "paused" {
                host.remote.clone().send("tab".into(), Op::Pause);
            }
            if matches!(case, "refuses" | "fast refusal") {
                tab.say(Some(&host), GroupSaid::Event { from: "tab".into(), to: from, body: Body::Ack { id, refusal: Some(Refusal::HostsAJam) }, at: None });
            }
            host.until("the controls back here", |r| r.active().is_none().then_some(()));
        }
        relay.sim.pass(Duration::from_secs(20));
        assert!(!tab.commands().iter().any(|(_, _, op)| matches!(op, Op::CastTo { .. })), "{case}: never cast the other device's previous queue");
        assert_eq!(host.shown.casts_stopped.load(Ordering::Relaxed), 0, "{case}: keep the current cast");
        if matches!(case, "silent" | "refuses" | "fast refusal") {
            assert_eq!(host.told(), Op::Play, "the failed transfer paused our music");
        }
        assert!(host.ops.try_recv().is_err(), "{case}: respect a later pause");
        if matches!(case, "refuses" | "fast refusal") {
            let left = host.core.session.scrobble_track(None, TrackChange::Ended, false, relay.sim.now_us() / 1_000, nori_core::db::now_ms(), 0);
            assert_eq!(left.counted_at, started, "{case}: keep the listen with the jam");
        }
        let v = host.remote.jam_view().expect("its jam");
        assert!(v.hosting && v.device.is_none() && v.link.as_deref() == Some(link.as_str()), "{case}");
        assert_eq!(v.auto_accept, case != "old", "{case}: keep the setting chosen while waiting");
        assert_eq!(host.core.session.playlist(|p| p.len()), 2, "{case}: its queue");
        host.playing(&["s3"], 0);
        guest.until("the next song", |r| r.jam_view().filter(|v| !v.host_gone && v.host() == "Phone" && v.queue.as_ref().is_some_and(|q| q.entries.iter().any(|e| e.id == "s3"))));
        assert!(guest.shown.ended.lock().is_empty(), "{case}");
        relay.close();
    }
}

/// The app of a host dies as its jam goes to another device: started again, it does not host the jam too.
#[test]
fn a_host_that_died_handing_its_jam_over_does_not_host_it_again() {
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-jam-moved");
    let start = || Device::kept(&relay, &dir, DeviceKind::Phone, "Phone");
    let phone = start();
    let desk = mine(&relay, DeviceKind::Desktop, "Desk");
    phone.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    listed(&[&phone, &desk]);
    phone.playing(&["s1"], 0);
    let link = opened(&phone);
    let guest = Device::guest(&relay, link.clone(), "Bo");
    hosted_by(&guest, "Phone");
    phone.remote.clone().pick(Some(desk.remote.id()));
    let offered = phone.core.session.settings.app_blob(HOSTED).expect("kept until the desk has it");
    plays_on(&desk);
    hosted_by(&guest, "Desk");
    phone.until("the jam gone", |r| r.jam_view().filter(|v| v.device.is_some()));
    phone.core.session.settings.keep_app_blob(HOSTED, offered);
    phone.died();

    let phone = start();
    eventually(&relay, "the phone lets go", || !phone.core.session.settings.has_app_value(HOSTED));
    assert!(phone.remote.jam_view().is_none_or(|v| v.device.is_some()));
    relay.sim.pass(Duration::from_secs(5));
    assert!(desk.remote.jam_view().is_some_and(|v| v.hosting && v.device.is_none()));
    let v = guest.remote.jam_view().unwrap();
    assert_eq!((v.host(), v.host_gone), ("Desk", false));
    assert_eq!(relay.sync.members(&room_of(&link)), 2);
    relay.close();
}

/// A device with a door, found by `others`, and the door's port; in `dir` if it is to start again.
fn with_door(relay: &Arc<Relay>, dir: Option<&nori_testdir::TempDir>, kind: DeviceKind, name: &str, others: &[&Device]) -> (Device, u16) {
    let announced = Arc::new(Announced::default());
    let settings = nori_core::settings_store::Settings::new();
    if let Some(dir) = dir {
        let mut prefs = settings.open(&dir.path().join("app.db").to_string_lossy()).unwrap();
        prefs.remote_control = true;
        settings.put(prefs);
    }
    let d = Device::with(relay, ann(), kind, name, Some(announced.clone()), queue(settings));
    d.remote.clone().serve(true);
    d.remote.clone().watch(true);
    let door = d.sim.until("its door", || announced.0.lock().clone());
    for other in others {
        other.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, door.txt.clone());
        let id = d.remote.id();
        other.until("the door", |r| r.devices().into_iter().find(|d| d.id == id && d.nearby && d.state.is_some()));
    }
    (d, door.port)
}

/// A door signs no answer: a command someone on the network writes into one does nothing to the jam. The same
/// from my device, signed to this one's door, is done.
#[test]
fn an_altered_answer_of_a_door_does_not_touch_the_jam() {
    let relay = Relay::new();
    let phone = mine(&relay, DeviceKind::Phone, "Phone");
    let (desk, _) = with_door(&relay, None, DeviceKind::Desktop, "Desk", &[&phone]);
    phone.playing(&["s1"], 0);
    let guest = Device::guest(&relay, opened(&phone), "Bo");
    let bo = hosted_by(&guest, "Phone").you;
    let asks_first = Op::JamSet { change: nori_remote::wire::JamChange::AskFirst { on: true } };
    let transfer = Op::Transfer { to: desk.remote.id(), listen_handoff: false, sources: vec![], takes_jam: true };
    for (n, op) in [asks_first, Op::Promote { member: bo, admin: true }, transfer, Op::JamEnd].into_iter().enumerate() {
        *relay.forged.lock() = Some(op.clone());
        desk.remote.clone().played(Playing { position_ms: n as i64 * 20_000, ..Default::default() });
        eventually(&relay, "the altered answer", || relay.forged.lock().is_none());
        relay.sim.settle();
        let v = phone.remote.jam_view().expect("the jam");
        assert!(v.hosting && v.device.is_none() && !v.ask_first && v.members.iter().all(|m| m.role != Role::Admin), "{op:?}");
        assert!(phone.ops.try_recv().is_err(), "{op:?}");
    }
    relay.close();
}

/// The request that handed a jam to this device's door, sent again once the jam ended and the app started
/// again: neither the jam nor the queue comes back.
#[test]
fn a_recorded_handoff_brings_no_jam_back() {
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-jam-again");
    let phone = mine(&relay, DeviceKind::Phone, "Phone");
    let (desk, _) = with_door(&relay, Some(&dir), DeviceKind::Desktop, "Desk", &[&phone]);
    phone.playing(&["s1"], 0);
    opened(&phone);
    phone.remote.clone().pick(Some(desk.remote.id()));
    plays_on(&desk);
    phone.until("the jam gone", |r| r.jam_view().filter(|v| v.device.is_some()));
    let hands_jam = |body: &Vec<u8>| matches!(nori_pack::from_slice(body), Ok(Outgoing { body: Some(Body::Command { op, .. }), .. }) if matches!(*op, Op::Replace { jam: Some(_), .. }));
    let mut recorded = relay.posts.lock().iter().find(|p| p.body.as_ref().is_some_and(hands_jam)).cloned().expect("handed over at the door");
    desk.remote.clone().jam_close();
    desk.died();

    let (desk, port) = with_door(&relay, Some(&dir), DeviceKind::Desktop, "Desk", &[]);
    recorded.url = format!("http://127.0.0.1:{port}{}", door_port(&recorded.url).unwrap().1);
    assert_eq!(relay.lan_exchange(&recorded).unwrap().status, 200, "the door takes the request");
    relay.sim.settle();
    assert!(desk.ops.try_recv().is_err(), "what plays there is left alone");
    assert!(desk.remote.jam_view().is_none() && !desk.core.session.settings.has_app_value(HOSTED));
    relay.close();
}

/// What a puppet hears in a jam's room.
#[derive(Default)]
struct Ears(Mutex<Vec<nori_sync::JamHeard>>);

impl nori_sync::JamRoom for Ears {
    fn heard(&self, heard: nori_sync::JamHeard) {
        self.0.lock().push(heard);
    }
}

/// Offered to a device that starts a jam of its own, the jam stays: that one's state is no answer.
/// A guest that missed the greeting of the device that did take it says who it is at that host's next word.
#[test]
fn a_new_host_is_known_by_its_word_in_the_jams_room() {
    let relay = Relay::new();
    let phone = mine(&relay, DeviceKind::Phone, "Phone");
    let tab = Puppet::new(&relay, "tab");
    phone.playing(&["s1"], 0);
    let link = opened(&phone);
    let guest = Device::guest(&relay, link.clone(), "Bo");
    hosted_by(&guest, "Phone");
    let shows = |seq, jam| tab.here(DeviceState { seq, takes_jam: true, jam, ..Default::default() });
    let offer = |n: usize| {
        phone.until("the tab there", |r| {
            shows(n as u64 * 10 + 1, None);
            r.devices().into_iter().find(|d| d.id == "tab" && d.state.as_ref().is_some_and(|s| s.jam.is_none()))
        });
        phone.remote.clone().pick(Some("tab".into()));
        pauses(&phone);
        relay.sim.until("the jam offered", || tab.commands().into_iter().filter_map(|(_, id, op)| match op {
            Op::Replace { jam: Some(sealed), .. } => Some((id, sealed)),
            _ => None,
        }).nth(n))
    };

    offer(0);
    shows(2, Some(nori_remote::wire::JamState { desk: Some(Default::default()), ..Default::default() }));
    phone.until("the controls back here", |r| r.active().is_none().then_some(()));
    assert!(phone.remote.jam_view().is_some_and(|v| v.hosting && v.device.is_none()));
    assert_eq!(phone.told(), Op::Play, "the failed offer returns playback");
    phone.playing(&["s1"], 0);

    let (id, sealed) = offer(1);
    #[derive(serde::Deserialize)]
    struct Offer { jam: Jam }
    #[derive(serde::Deserialize)]
    struct Jam { seal: String, generation: u64 }
    let bytes = tab.syncing.handoff_key(&tab.profile).unwrap().open("tab", id, &sealed).unwrap();
    let Offer { jam } = nori_pack::from_slice(&bytes).unwrap();
    let seal = nori_sync::JamSeal::resuming(&jam.seal, jam.generation << 48).unwrap();
    let ears = Arc::new(Ears::default());
    let Some(nori_core::remote::Invite::Sync { server, .. }) = nori_core::remote::parse_invite(&link) else { panic!("{link}") };
    tab.syncing.jam_open(server, seal.room(), true, ears.clone());
    let me = relay.sim.until("in the room", || ears.0.lock().iter().find_map(|h| match h { nori_sync::JamHeard::Entered { me, .. } => Some(*me), _ => None }));
    let mut word = nori_pack::to_vec_named(&JamSaid::Members { epoch: 1 }).unwrap();
    // Sealed with a key the guest does not know, so it says who it is.
    serde::Serializer::serialize_bytes(&mut nori_pack::Serializer::new(&mut word), b"state").unwrap();
    assert!(tab.syncing.jam_say(None, seal.seal(&word, me, None).unwrap()));
    relay.sim.until("the guest says who it is", || ears.0.lock().iter().find_map(|h| match h {
        nori_sync::JamHeard::Said { payload, .. } => seal.open(payload).filter(|(said, by)| matches!(by, nori_sync::Signed::Guest { signed, .. } if signed.session == seal.session()) && matches!(nori_pack::from_slice(said), Ok(JamSaid::Hello { .. }))),
        _ => None,
    }));
    eventually(&relay, "the phone lets go", || !phone.core.session.settings.has_app_value(HOSTED));
    assert!(guest.shown.ended.lock().is_empty());
    relay.close();
}

/// The greetings said in the jam `link` invites to from now on, by their host's turn at hosting; the sync
/// server loses those at `lost`.
fn greetings(relay: &Relay, link: &str, lost: &'static [usize]) -> Arc<Mutex<Vec<u64>>> {
    let Some(nori_core::remote::Invite::Sync { key, host, .. }) = nori_core::remote::parse_invite(link) else { panic!("{link}") };
    let seal = nori_sync::JamSeal::joining(&key, &host).unwrap();
    let said = Arc::new(Mutex::new(Vec::new()));
    let heard = said.clone();
    relay.sync.lose(move |p| {
        let Some((plain, nori_sync::Signed::Host(by))) = seal.open(p) else { return false };
        if !matches!(nori_pack::from_slice(&plain), Ok(JamSaid::Here)) { return false }
        let mut heard = heard.lock();
        heard.push(by.seq >> 48);
        lost.contains(&(heard.len() - 1))
    });
    said
}

/// The sync server loses the new host's greeting: to everyone, and then again to one of two guests, so the
/// host already tells the other what plays. Each hears a later one, and the host asks no one for ever.
#[test]
fn a_new_host_greets_again_who_did_not_answer() {
    for (guests, lost) in [(&["Bo"][..], &[0][..]), (&["Bo", "Cy"], &[0, 3])] {
        let relay = Relay::new();
        let (phone, desk) = (mine(&relay, DeviceKind::Phone, "Phone"), mine(&relay, DeviceKind::Desktop, "Desk"));
        listed(&[&phone, &desk]);
        phone.playing(&["s1"], 0);
        let link = opened(&phone);
        let guests: Vec<Device> = guests.iter().map(|name| Device::guest(&relay, link.clone(), name)).collect();
        guests.iter().for_each(|g| drop(hosted_by(g, "Phone")));
        let said = greetings(&relay, &link, lost);
        phone.remote.clone().pick(Some(desk.remote.id()));
        pauses(&phone);
        plays_on(&desk);
        for guest in &guests {
            hosted_by(guest, "Desk");
            assert!(guest.shown.ended.lock().is_empty());
        }
        eventually(&relay, "the phone out of the room", || relay.sync.members(&room_of(&link)) == 1 + guests.len());
        assert!(said.lock().len() > lost.len(), "lost: {:?}", said.lock());

        // One that never says who it is.
        said.lock().clear();
        let stranger = Intruder::new(&relay, &link);
        relay.sim.pass(Duration::from_secs(120));
        let asked = said.lock().len();
        assert!((2..=5).contains(&asked), "greeted {asked} times");
        relay.sim.pass(Duration::from_secs(600));
        assert_eq!(said.lock().len(), asked);
        drop(stranger);
        relay.close();
    }
}

/// A device whose database is written only where something waits for it.
fn unwritten(relay: &Arc<Relay>, dir: &nori_testdir::TempDir, kind: DeviceKind, name: &str) -> Device {
    let mut settings = nori_core::settings_store::Settings::new();
    Arc::get_mut(&mut settings).unwrap().writer = nori_core::background::Writer::held();
    let mut prefs = settings.open(&dir.path().join("app.db").to_string_lossy()).unwrap();
    prefs.remote_control = true;
    settings.put(prefs);
    let d = Device::with(relay, ann(), kind, name, None, queue(settings));
    d.remote.clone().serve(true);
    d.remote.clone().watch(true);
    d
}

/// The turn at hosting an app that ended now would find its jam kept with.
fn written(d: &Device) -> Option<u64> {
    #[derive(serde::Deserialize)]
    struct Saved {
        kept: Kept,
    }
    #[derive(serde::Deserialize)]
    struct Kept {
        generation: u64,
    }
    let db = d.core.session.settings.app_db().unwrap();
    let kept: Vec<u8> = db.lock().query_row("SELECT value FROM app_kv WHERE key='hostedJam'", [], |r| r.get(0)).ok()?;
    nori_pack::from_slice::<Saved>(&kept).ok().map(|s| s.kept.generation)
}

/// A device that takes a jam writes so before it enters the jam's room.
#[test]
fn a_jam_taken_is_written_before_its_room_is_entered() {
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-jam-taken");
    let (phone, desk) = (mine(&relay, DeviceKind::Phone, "Phone"), unwritten(&relay, &dir, DeviceKind::Desktop, "Desk"));
    listed(&[&phone, &desk]);
    phone.playing(&["s1"], 0);
    let link = opened(&phone);
    let guest = Device::guest(&relay, link.clone(), "Bo");
    hosted_by(&guest, "Phone");
    let there = Arc::new(Mutex::new(None));
    let (at, hub, room) = (there.clone(), relay.sync.clone(), room_of(&link));
    desk.core.session.settings.writer.run(move || *at.lock() = Some(hub.members(&room)));
    phone.remote.clone().pick(Some(desk.remote.id()));
    pauses(&phone);
    plays_on(&desk);
    hosted_by(&guest, "Desk");
    assert_eq!(*there.lock(), Some(2), "the phone and Bo in the room as it was written");
    assert_eq!(written(&desk), Some(2));
    let db = desk.core.session.settings.app_db().unwrap();
    let taken: Vec<u8> = db.lock().query_row("SELECT value FROM app_kv WHERE key='takenJams'", [], |r| r.get(0)).unwrap();
    let room = room_of(&link);
    assert!(taken.windows(room.as_str().len()).any(|w| w == room.as_str().as_bytes()));
    relay.close();
}

/// A host that takes its offer back writes its new turn at hosting before it says it.
#[test]
fn an_offer_taken_back_is_written_before_it_is_said() {
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-jam-kept");
    let phone = unwritten(&relay, &dir, DeviceKind::Phone, "Phone");
    let tab = Puppet::new(&relay, "tab");
    phone.playing(&["s1"], 0);
    let link = opened(&phone);
    let guest = Device::guest(&relay, link.clone(), "Bo");
    hosted_by(&guest, "Phone");
    phone.until("the tab there", |r| {
        tab.here(DeviceState { seq: 1, takes_jam: true, ..Default::default() });
        r.devices().into_iter().find(|d| d.id == "tab" && d.state.is_some())
    });
    phone.remote.clone().pick(Some("tab".into()));
    pauses(&phone);
    let (from, id, _) = relay.sim.until("the jam offered", || tab.commands().into_iter().find(|(_, _, op)| matches!(op, Op::Replace { .. })));
    let said = greetings(&relay, &link, &[]);
    let before = Arc::new(Mutex::new(None));
    let (at, heard) = (before.clone(), said.clone());
    phone.core.session.settings.writer.run(move || *at.lock() = Some(heard.lock().len()));
    tab.say(Some(&phone), GroupSaid::Event { from: "tab".into(), to: from, body: Body::Ack { id, refusal: Some(Refusal::HostsAJam) }, at: None });
    eventually(&relay, "the phone's word that it hosts on", || !said.lock().is_empty());
    assert_eq!((*before.lock(), &said.lock()[..]), (Some(0), &[3][..]));
    assert_eq!(written(&phone), Some(3));
    relay.close();
}

/// My other device showing the host's playback acts as the jam's host: it sees who waits and what was asked
/// for, with the invite and the settings, lets guests in, changes the settings and ends the jam.
#[test]
fn my_other_device_acts_as_the_jams_host() {
    let relay = Relay::new();
    let (phone, desk) = (mine(&relay, DeviceKind::Phone, "Phone"), mine(&relay, DeviceKind::Desktop, "Desk"));
    listed(&[&phone, &desk]);
    phone.playing(&["s1", "s2"], 0);
    let link = opened(&phone);
    phone.remote.clone().jam_ask_first(true);
    assert!(desk.remote.jam_view().is_none(), "not shown there");
    desk.remote.clone().pick(Some(phone.remote.id()));
    let v = desk.until("the phone's jam", |r| r.jam_view().filter(|v| v.ask_first && v.link.is_some()));
    assert!(v.hosting && v.along && !v.nearby && v.link.as_deref() == Some(link.as_str()));
    assert_eq!(desk.remote.jam_start(), JamStart::Hosting);
    assert!(relay.sim.run("no second jam", desk.remote.clone().jam_open()).unwrap().is_none());

    let guest = Device::guest(&relay, link, "Bo");
    let id = desk.until("Bo knocks", |r| r.jam_view().filter(|v| !v.knocking.is_empty())).knocking[0].id.clone();
    desk.remote.clone().jam_act(Op::Admit { member: id.clone(), accept: true });
    guest.until("Bo in", |r| r.jam_view().filter(|v| !v.waiting && v.queue.is_some()));
    guest.remote.clone().jam_act(Op::Request { song: Song { id: "wish".into(), title: "Wish".into(), ..Default::default() } });
    let request = desk.until("the wish", |r| r.jam_view().filter(|v| !v.pending.is_empty())).pending[0].request;
    desk.remote.clone().jam_act(Op::Decide { request, accept: true });
    assert!(matches!(phone.told(), Op::Add { songs, .. } if songs[0].id == "wish"));
    desk.remote.clone().jam_act(Op::Promote { member: id.clone(), admin: true });
    guest.until("an admin", |r| r.jam_view().filter(|v| v.members.iter().any(|m| m.id == id && m.role == Role::Admin)));

    desk.remote.clone().jam_ask_first(false);
    desk.remote.clone().jam_nearby(true);
    desk.remote.clone().jam_auto_accept(true);
    desk.remote.clone().jam_along(false);
    let set = |v: &JamView| !v.ask_first && v.nearby && v.auto_accept && !v.along;
    desk.until("the settings", |r| r.jam_view().filter(|v| set(v)));
    assert!(set(&phone.remote.jam_view().unwrap()));

    desk.remote.clone().jam_close();
    guest.until("the end", |_| (!guest.shown.ended.lock().is_empty()).then_some(()));
    assert!(phone.remote.jam_view().is_none());
    desk.until("no jam", |r| r.jam_view().is_none().then_some(()));
    relay.close();
}

/// Stops `d`'s remote, which must not wait for time.
fn stop(d: &Device) {
    let at = d.sim.now_us();
    d.remote.clone().stop();
    d.remote.sent();
    assert_eq!(d.sim.now_us(), at, "stopping waited, timers {:?}", d.sim.waits());
}

#[test]
fn leaving_a_jam_leaves_nothing_waiting() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    let link = opened(&host);
    let room = room_of(&link);
    let guest = Device::guest(&relay, link, "Bo");
    guest.remote.clone().watch(true);
    guest.until("the jam", |r| r.jam_view().filter(|v| v.members.len() == 2));
    guest.remote.clone().jam_leave();
    guest.remote.clone().jam_leave();
    stop(&guest);
    host.until("the guest gone", |r| r.jam_view().filter(|v| v.members.len() == 1));
    assert_eq!(relay.sync.members(&room), 1);
    assert_eq!(Arc::strong_count(&guest.remote), 1, "no task of the remote runs");
    host.remote.clone().stop();
    host.remote.sent();
    eventually(&relay, "the host left the room", || relay.sync.members(&room) == 0);
    assert_eq!(Arc::strong_count(&host.remote), 1, "no task of the remote runs");
    relay.close();
}

#[test]
fn sends_reach_the_device_in_the_order_made() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    desk.remote.clone().watch(true);
    let phone_id = phone.remote.id();
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    for ms in 1..=12 {
        desk.remote.clone().send(phone_id.clone(), Op::Seek { ms: ms * 1_000 });
    }
    let told: Vec<Op> = (0..12).map(|_| phone.told()).collect();
    assert_eq!(told, (1..=12).map(|ms| Op::Seek { ms: ms * 1_000 }).collect::<Vec<_>>());
    relay.close();
}

/// Playback moved from the phone to the desk, and pulled from the phone by the desk, through the group's
/// room and through the doors: the desk is told the queue with no timer run out (the clock never moves).
#[test]
fn a_hand_over_reaches_the_device_without_waiting() {
    for (case, nearby, pull) in [("handed, group", false, false), ("pulled, group", false, true), ("handed, door", true, false), ("pulled, door", true, true)] {
        let relay = Relay::new();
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
    assert!(desk.remote.output_elsewhere());
    phone.until("the phone sees the desk", |r| r.devices().into_iter().find(|d| d.id == desk_id && d.state.is_some()));
    phone.remote.clone().pick(Some(desk_id.clone()));
    let queue = desk.told();
    assert!(matches!(queue, Op::Replace { play: true, .. }));
    // A mirror update may arrive before the player reports taking the queue. The phone still
    // supplies the screen, but releasing the output now would cancel the incoming stream.
    assert!(desk.remote.active().is_some());
    assert!(!desk.remote.output_elsewhere(), "a late update must not release the new player");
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

#[test]
fn the_first_greeting_picks_up_changes_since_introduction() {
    for changed in [false, true] {
        let relay = Relay::new();
        let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
        desk.playing(&["one"], 0);
        desk.remote.clone().serve(true);
        let phone = Puppet::new(&relay, "phone");
        relay.sim.settle();
        phone.heard.lock().clear();
        // This time the phone takes its time introducing its remote.
        phone.net.drop_all();
        relay.sim.pass(Duration::from_secs(8));
        let volumes = || phone.heard.lock().iter().filter_map(|said| match said {
            GroupSaid::Here { member, .. } => member.state.as_ref()?.volume,
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(volumes(), [40]);
        if changed {
            desk.remote.clone().volume_changed(Some(42));
        }
        relay.sim.settle();
        assert_eq!(volumes(), [40], "no route for the new state yet");
        phone.here(DeviceState::default());
        relay.sim.settle();
        assert_eq!(volumes(), if changed { vec![40, 42] } else { vec![40] });
        relay.close();
    }
}

/// Count the real group connection with the remote active, including time requests and
/// presence. A reconnect should not turn into a periodic exchange while both devices sit idle.
#[test]
fn reconnecting_a_controller_does_not_start_a_timer_on_the_relay() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.queued(&["one", "two"]);
    desk.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    phone.until("desk", |r| r.devices().into_iter().find(|d| d.id == desk.remote.id()).and_then(|d| d.state));
    phone.remote.clone().pick(Some(desk.remote.id()));
    phone.until("the paused queue", |r| r.active());
    relay.sim.pass(Duration::from_secs(30));
    let (sync, net) = phone.group.as_ref().unwrap();
    let billed = || phone.billed() + desk.billed();
    let initial = billed();
    let opened = net.opened.load(Ordering::Relaxed);
    net.drop_all();
    relay.sim.settle();
    phone.until("reconnected", |r| r.active().filter(|_| sync.state() == SyncState::Connected));
    relay.sim.pass(Duration::from_secs(30));
    let reconnect = billed() - initial;
    assert_eq!(net.opened.load(Ordering::Relaxed) - opened, 1);
    let start = billed();
    relay.sim.pass(Duration::from_secs(3600));
    let idle = billed() - start;
    println!("group with remote, binary frames both ways: pair and open {initial}, reconnect {reconnect}, idle hour {idle}");
    assert_eq!(idle, 0);

    // When both devices serve, each needs to see the other again after reconnect.
    // Wait beyond the grace period so a remembered device cannot satisfy the check.
    phone.remote.clone().serve(true);
    desk.remote.clone().watch(true);
    let listed = |viewer: &Device, other: &Device| viewer.remote.devices().into_iter().any(|d| d.id == other.remote.id() && d.state.is_some());
    desk.until("the phone serves too", |_| listed(&desk, &phone).then_some(()));
    relay.sim.pass(Duration::from_secs(30));
    let before = billed();
    net.drop_all();
    relay.sim.pass(Duration::from_secs(60));
    assert_eq!(net.opened.load(Ordering::Relaxed) - opened, 2);
    assert!(listed(&phone, &desk) && listed(&desk, &phone));
    let both = billed() - before;
    println!("reconnect with both devices serving: {both}");
    assert!(reconnect <= 9 && both <= 9, "each device should introduce itself just once");
    relay.close();
}

/// A better clock estimate matters when a controller projects a moving playhead.
/// A pause or an empty buffer holds the position fixed until the next state.
#[test]
fn only_a_moving_playhead_needs_the_sync_clock() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.queued(&["one", "two"]);
    desk.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    let desk_sync = &desk.group.as_ref().unwrap().0;
    desk.until("the clock", |_| desk_sync.server_clock());
    let state = |r: &Remote| r.devices().into_iter().find(|d| d.id == desk.remote.id()).and_then(|d| d.state);
    relay.sim.pass(Duration::from_secs(2));
    let paused = phone.until("paused", state);
    assert!(!paused.playing);
    assert_eq!(paused.sync_us, None);
    for buffering in [true, false] {
        desk.remote.clone().played(Playing { playing: true, buffering, position_ms: 5000, ..Default::default() });
        let shown = phone.until("player state", |r| state(r).filter(|s| s.playing && s.buffering == buffering));
        assert_eq!(shown.sync_us, if buffering { None } else { desk_sync.server_clock() });
    }
    relay.close();
}

#[test]
fn the_controller_checks_a_slow_clock_reply_but_accepts_a_fast_one() {
    use std::sync::atomic::AtomicUsize;

    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    let (sync, net) = phone.group.as_ref().unwrap();
    phone.until("desk", |r| r.devices().into_iter().find(|d| d.id == desk.remote.id()).and_then(|d| d.state));
    for (first_ms, later_ms, expected) in [(100, 0, 3), (0, 100, 1), (100, 100, 3)] {
        let times = Arc::new(AtomicUsize::new(0));
        let sent = times.clone();
        net.lag(move |_, time| {
            if !time { return Duration::ZERO }
            Duration::from_millis(if sent.fetch_add(1, Ordering::Relaxed) == 0 { first_ms } else { later_ms })
        });
        let opened = net.opened.load(Ordering::Relaxed);
        net.drop_all();
        relay.sim.pass(Duration::from_secs(30));
        assert_eq!(net.opened.load(Ordering::Relaxed), opened + 1);
        assert_eq!(times.load(Ordering::Relaxed), expected, "first trip {first_ms} ms");
        let offset = sync.server_clock().unwrap();
        if first_ms == 0 || later_ms == 0 {
            let exact = relay.sim.unix_ms() * 1000 - relay.sim.now_us();
            assert!(offset.abs_diff(exact) <= 1_000, "a fast reply corrects a delayed first request: {offset} vs {exact}");
        }
    }
    relay.close();
}

/// The sync server bills each message it is sent, so nothing goes on a timer: an hour of listening, with
/// another device showing the music on screen, costs one message a song. Each device also asks the server's
/// time again beside one of those every ten minutes or more, as its own clock drifts.
#[test]
fn an_hour_of_listening_watched_costs_a_message_a_song() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let ids: Vec<String> = (0..20).map(|n| format!("s{n}")).collect();
    let songs: Vec<Song> = ids.iter().map(|id| Song { id: id.clone(), title: id.to_uppercase(), duration: 180, ..Default::default() }).collect();
    phone.core.session.register(songs);
    phone.core.session.set(ids.iter().map(ItemKey::own).collect(), Some(0), false, None);
    phone.remote.clone().played(Playing { playing: true, position_ms: 0, index: Some(0), volume: Some(40), ..Default::default() });
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().watch(false);
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored whole", |r| r.active().filter(|m| m.rows.len() == 20));
    let said = phone.billed() + desk.billed();
    for song in 1..20u32 {
        relay.sim.pass(Duration::from_secs(180));
        phone.remote.clone().played(Playing { playing: true, position_ms: 0, index: Some(song), volume: Some(40), ..Default::default() });
        desk.until("the next song shown", |r| r.active().filter(|m| m.at.is_some_and(|at| m.rows[at as usize].song.id == format!("s{song}"))));
    }
    relay.sim.pass(Duration::from_secs(180));
    assert_eq!(phone.billed() + desk.billed() - said, 19 + 2 * 4, "an hour, 19 songs after the first, and four looks at the server's clock by each");
    relay.close();
}

/// 200 of a server's songs as they come: random ids as Navidrome gives them, names that seldom repeat,
/// in albums of ten by artists of two albums each. They compress as real ones do.
fn a_servers_queue() -> Vec<Song> {
    let seed = std::cell::Cell::new(0x2545_f491_4f6c_dd1du64);
    let next = || {
        let mut x = seed.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        seed.set(x);
        x
    };
    const WORDS: [&str; 24] = ["night", "river", "golden", "echo", "summer", "blue", "heart", "city", "fire", "dream", "wild", "ocean", "light", "ghost", "silver", "rain", "home", "storm", "velvet", "moon", "road", "glass", "shadow", "electric"];
    let name = |words: u64| (0..words).map(|_| WORDS[next() as usize % WORDS.len()]).collect::<Vec<_>>().join(" ");
    let hex = || format!("{:016x}{:016x}", next(), next());
    let albums: Vec<(String, String, String)> = (0..20).map(|_| (name(2), hex(), format!("al-{}_{:08x}", hex(), next() as u32))).collect();
    let artists: Vec<(String, String)> = (0..10).map(|_| (name(2), hex())).collect();
    (0..200).map(|n| {
        let (album, album_id, cover) = &albums[n / 10];
        let (artist, artist_id) = &artists[n / 20];
        Song {
            id: hex(),
            title: name(2 + next() % 3),
            album: album.clone(),
            artist: artist.clone(),
            album_id: Some(album_id.clone()),
            artist_id: Some(artist_id.clone()),
            cover_art: Some(cover.clone()),
            duration: 120 + (next() % 300) as u32,
            ..Default::default()
        }
    }).collect()
}

/// What that hour weighs on the sync server: each song's state carries the songs around it, as a
/// realistic queue of 200 songs has them, and a pause and a play in between carry them again.
#[test]
fn an_hour_of_listening_watched_stays_small() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let songs = a_servers_queue();
    let ids: Vec<String> = songs.iter().map(|s| s.id.clone()).collect();
    phone.core.session.register(songs);
    phone.core.session.set(ids.iter().map(ItemKey::own).collect(), Some(0), false, None);
    phone.remote.clone().played(Playing { playing: true, position_ms: 0, index: Some(0), volume: Some(40), ..Default::default() });
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state));
    desk.remote.clone().watch(false);
    desk.remote.clone().pick(Some(phone_id.clone()));
    desk.until("the phone mirrored", |r| r.active().filter(|m| m.at.is_some()));
    let sent = Arc::new(Mutex::new(Vec::new()));
    let seen = sent.clone();
    relay.sync.lose(move |payload| {
        seen.lock().push(payload.len());
        false
    });
    for song in 1..20u32 {
        relay.sim.pass(Duration::from_secs(180));
        if song == 10 {
            phone.remote.clone().played(Playing { playing: false, position_ms: 90_000, index: Some(song - 1), volume: Some(40), ..Default::default() });
            relay.sim.pass(Duration::from_secs(30));
            phone.remote.clone().played(Playing { playing: true, position_ms: 90_000, index: Some(song - 1), volume: Some(40), ..Default::default() });
            relay.sim.pass(Duration::from_secs(1));
        }
        phone.remote.clone().played(Playing { playing: true, position_ms: 0, index: Some(song), volume: Some(40), ..Default::default() });
        desk.until("the next song shown", |r| r.active().filter(|m| m.at.is_some_and(|at| m.rows[at as usize].song.id == ids[song as usize])));
    }
    relay.sim.pass(Duration::from_secs(180));
    relay.sync.lose(|_| false);
    let sent = std::mem::take(&mut *sent.lock());
    let total: usize = sent.iter().sum();
    println!("an hour watched: {} messages, {total} bytes sealed, the largest {}", sent.len(), sent.iter().max().unwrap_or(&0));
    // A pause and a play carry the playback flag with their state.
    assert_eq!(sent.len(), 21, "19 songs, a pause and a play: {sent:?}");
    // 303,459 bytes, a state of 51 songs up to 15,079, before states left out their unset fields
    // (278,023) and were compressed (62,490).
    assert!(total <= 70_000 && sent.iter().all(|&n| n <= 3_500), "{total} bytes: {sent:?}");
    relay.close();
}

/// What a jam's hour weighs on the sync server: each song's state goes to the guest, sealed for the
/// members let in.
#[test]
fn a_jams_hour_stays_small() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    let songs = a_servers_queue();
    let ids: Vec<String> = songs.iter().map(|s| s.id.clone()).collect();
    host.core.session.register(songs);
    host.core.session.set(ids.iter().map(ItemKey::own).collect(), Some(0), false, None);
    host.remote.clone().played(Playing { playing: true, position_ms: 0, index: Some(0), volume: Some(40), ..Default::default() });
    let link = opened(&host);
    let gus = Device::guest(&relay, link, "Gus");
    gus.until("the host's queue", |r| r.jam_view().and_then(|v| v.queue).filter(|q| !q.entries.is_empty()));
    relay.sim.pass(Duration::from_secs(5));
    let sent = Arc::new(Mutex::new(Vec::new()));
    let seen = sent.clone();
    relay.sync.lose(move |payload| {
        seen.lock().push(payload.len());
        false
    });
    for song in 1..20u32 {
        relay.sim.pass(Duration::from_secs(180));
        host.remote.clone().played(Playing { playing: true, position_ms: 0, index: Some(song), volume: Some(40), ..Default::default() });
        gus.until("the next song", |r| r.jam_view().and_then(|v| v.queue).filter(|q| q.index == Some(song)));
    }
    relay.sim.pass(Duration::from_secs(180));
    relay.sync.lose(|_| false);
    let sent = std::mem::take(&mut *sent.lock());
    let total: usize = sent.iter().sum();
    println!("a jam's hour: {} messages, {total} bytes sealed, the largest {}", sent.len(), sent.iter().max().unwrap_or(&0));
    assert_eq!(sent.len(), 19, "a state a song: {sent:?}");
    // 291,359 bytes as JSON, a state up to 16,051.
    assert!(total <= 70_000 && sent.iter().all(|&n| n <= 4_000), "{total} bytes: {sent:?}");
    relay.close();
}

#[test]
fn a_jam_samples_the_clock_only_while_someone_can_listen() {
    use std::sync::atomic::AtomicUsize;
    use nori_remote::clock::BURST;

    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let times = Arc::new(AtomicUsize::new(0));
    let sent = times.clone();
    let (_, net) = host.group.as_ref().unwrap();
    net.lag(move |_, time| {
        if time { sent.fetch_add(1, Ordering::Relaxed); }
        Duration::ZERO
    });
    let count = || times.load(Ordering::Relaxed);
    let invite = host.sim.run("a jam opened", host.remote.clone().jam_open()).unwrap().expect("a jam opened");
    host.remote.clone().jam_ask_first(true);
    relay.sim.pass(Duration::from_secs(3600));
    let alone = count();
    let guest = Device::guest(&relay, invite.clone(), "Guest");
    guest.until("waiting", |r| r.jam_view().filter(|v| v.waiting));
    relay.sim.pass(Duration::from_secs(185));
    assert_eq!((alone, count()), (0, 0), "alone and then with a guest still waiting");
    host.remote.clone().jam_ask_first(false);
    guest.until("admitted", |r| r.jam_view()?.queue);
    relay.sim.pass(Duration::from_secs(3));
    assert_eq!(count(), BURST, "the first guest starts the clock");
    guest.remote.clone().jam_leave();
    relay.sim.pass(Duration::from_secs(20));
    let next = Device::guest(&relay, invite.clone(), "Next");
    next.until("back soon", |r| r.jam_view()?.queue);
    relay.sim.pass(Duration::from_secs(3));
    assert_eq!(count(), BURST, "a short gap does not repeat the burst");
    relay.sim.pass(Duration::from_secs(160));
    assert_eq!(count(), BURST + 1, "still tracking drift");
    next.remote.clone().jam_leave();
    relay.sim.pass(Duration::from_secs(3600));
    assert_eq!(count(), BURST + 1, "nobody left to hear the clock");
    let late = Device::guest(&relay, invite, "Late");
    late.until("joining later", |r| r.jam_view()?.queue);
    relay.sim.pass(Duration::from_secs(3));
    assert_eq!(count(), BURST * 2 + 1, "measure afresh after a long gap");
    relay.close();
}

#[test]
fn a_jam_with_nobody_listening_keeps_playback_off_the_relay() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let invite = opened(&host);
    host.remote.clone().jam_ask_first(true);
    relay.sim.pass(Duration::from_secs(5));
    let before = host.billed();
    host.playing(&["s2"], 0);
    relay.sim.pass(Duration::from_secs(1));
    let alone = host.billed() - before;
    let guest = Device::guest(&relay, invite.clone(), "Guest");
    guest.until("waiting", |r| r.jam_view().filter(|v| v.waiting));
    relay.sim.pass(Duration::from_secs(1));
    let before = host.billed();
    host.playing(&["s3"], 0);
    relay.sim.pass(Duration::from_secs(1));
    let waiting = host.billed() - before;
    host.remote.clone().jam_ask_first(false);
    guest.until("the current song on admission", |r| r.jam_view()?.queue.filter(|q| q.entries.iter().any(|e| e.id == "s3")));
    assert_eq!((alone, waiting), (0, 0), "playback when alone, then with only a waiting guest");

    host.remote.clone().jam_ask_first(true);
    let next = Device::guest(&relay, invite, "Next");
    next.until("waiting with a listener in the room", |r| r.jam_view().filter(|v| v.waiting));
    relay.sim.pass(Duration::from_secs(31));
    let before = (host.billed(), next.billed());
    host.playing(&["s4"], 0);
    guest.until("the listener hears the next song", |r| r.jam_view()?.queue.filter(|q| q.entries.iter().any(|e| e.id == "s4")));
    relay.sim.pass(Duration::from_secs(1));
    assert_eq!((host.billed() - before.0, next.billed() - before.1), (1, 0), "the waiting guest needs no playback or key request");

    host.remote.clone().jam_ask_first(false);
    next.until("the second listener joins", |r| r.jam_view()?.queue);
    relay.sim.pass(Duration::from_secs(1));
    let before = host.billed();
    host.playing(&["s5"], 0);
    for listener in [&guest, &next] {
        listener.until("both hear the next song", |r| r.jam_view()?.queue.filter(|q| q.entries.iter().any(|e| e.id == "s5")));
    }
    assert_eq!(host.billed() - before, 1, "one broadcast once everyone can listen");
    relay.close();
}

/// The host's app crashes, or its browser tab is loaded again: its jam goes on, with who is in it, their roles
/// and its settings. One it ended is over, and so is one nobody is in any more that it left long ago.
#[test]
fn a_host_whose_app_died_comes_back_to_its_jam() {
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-jam-return");
    let start = || Device::kept(&relay, &dir, DeviceKind::Desktop, "Host");
    let host = start();
    // Paired, so that starting again it is in its group without pairing.
    let _phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    host.playing(&["s1", "s2"], 0);
    let invite = opened(&host);
    let guest = Device::guest(&relay, invite.clone(), "Guest");
    let you = guest.until("the guest in", |r| r.jam_view().filter(|v| v.queue.is_some())).you;
    host.until("its guest", |r| r.jam_view().filter(|v| v.members.iter().any(|m| m.id == you)));
    host.remote.clone().jam_act(Op::Promote { member: you.clone(), admin: true });
    host.remote.clone().jam_ask_first(true);
    let admin = |v: &JamView| v.members.iter().any(|m| m.id == you && m.role == Role::Admin);
    guest.until("an admin", |r| r.jam_view().filter(|v| admin(v) && v.ask_first));
    host.died();
    guest.until("the host gone", |r| r.jam_view().filter(|v| v.host_gone));

    let host = start();
    let v = host.until("its jam again", |r| r.jam_view().filter(|v| v.hosting && v.members.len() == 2));
    assert_eq!(v.link.as_deref(), Some(invite.as_str()), "the same invite");
    assert!(v.ask_first && admin(&v), "as it was: {:?}", v.members);
    host.playing(&["s3"], 0);
    let v = guest.until("the host's next song", |r| r.jam_view().filter(|v| v.queue.as_ref().is_some_and(|q| q.entries.iter().any(|e| e.id == "s3"))));
    assert!(!v.host_gone && !v.waiting && admin(&v));

    host.remote.clone().jam_close();
    guest.until("the end", |_| (!guest.shown.ended.lock().is_empty()).then_some(()));
    host.died();
    let host = start();
    relay.sim.pass(Duration::from_secs(10));
    assert!(host.remote.jam_view().is_none(), "a jam that ended stays over");

    // Alone in it: back within minutes, over after an hour.
    let invite = opened(&host);
    host.died();
    relay.start_asleep.store(true, Ordering::Relaxed);
    let host = start();
    relay.sim.settle();
    assert!(host.remote.jam_view().is_none(), "no guest controls while the host reconnects");
    host.group.as_ref().unwrap().1.sleep(false);
    assert_eq!(host.until("its empty jam", |r| r.jam_view()).link, Some(invite));
    host.died();
    relay.sim.pass(Duration::from_secs(3600));
    let host = start();
    relay.sim.pass(Duration::from_secs(10));
    assert!(host.remote.jam_view().is_none(), "nobody waits for it");
    assert!(!host.core.session.settings.has_app_value(HOSTED));
    relay.close();
}

/// A guest's first pages open before its host is heard, and later ones while the host reconnects: they wait.
/// Outside under Ask me first the library says so, and opens once the guest is let in.
#[test]
fn a_guests_pages_wait_for_its_host() {
    use nori_core::cache_policy::{Page, Read as PageRead};
    use nori_core::settings::ServerKind;
    let relay = Relay::new();
    let dir = nori_testdir::TempDir::new("remote-guest-pages");
    std::fs::write(dir.join("one.flac"), nori_local::testing::flac(440., &["TITLE=One", "ALBUM=Home", "ARTIST=Test"], None)).unwrap();
    let mut desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    desk.core.session.settings.change(|p| {
        let local = SavedServer { id: "local".into(), name: "Files".into(), kind: ServerKind::Local, folders: vec![dir.display().to_string()], ..Default::default() };
        StoredPrefs { servers: p.servers.iter().cloned().chain([local]).collect(), ..p.clone() }
    });
    desk.reopen(&relay, DeviceKind::Desktop, "Desk", ServerKind::Local);
    assert_eq!(desk.sim.run("scan", desk.client.sync_library()).unwrap().songs, 1);
    let invite = opened(&desk);
    let read = || PageRead::Search { query: "One".into(), songs: 5, artists: 0, albums: 0 };
    let found = |page: Result<Page, nori_core::transport::NetError>| {
        let Ok(Page::Found { v }) = page else { panic!("no page: {:?}", page.err()) };
        v.songs.iter().map(|s| s.title.clone()).collect::<Vec<_>>()
    };

    let guest = Device::guest(&relay, invite.clone(), "Guest");
    assert!(guest.remote.jam_view().is_none_or(|v| !v.lists_people()), "nobody is known before the host is heard");
    assert_eq!(guest.core.library_waits(), None);
    assert_eq!(found(guest.sim.run("a page read at joining", guest.client.read_now(read()))), ["One"]);
    assert!(guest.remote.jam_view().is_some_and(|v| v.lists_people()));

    // The host's connection drops for 2 seconds: no word of it, and a page asked for then still comes.
    let (_, net) = desk.group.as_ref().unwrap();
    net.blackhole(true);
    net.drop_all();
    relay.sim.pass(Duration::from_secs(1));
    let back = async {
        relay.sim.sleep(Duration::from_secs(1)).await;
        assert!(guest.remote.jam_view().is_some_and(|v| !v.host_gone), "a short drop is not told");
        // A connection opened meanwhile goes with the network it was opened on.
        net.drop_all();
        net.blackhole(false);
    };
    let (page, _) = guest.sim.run("a page across the host's reconnect", futures_util::future::join(guest.client.read_now(read()), back));
    assert_eq!(found(page), ["One"]);

    desk.remote.clone().jam_ask_first(true);
    let late = Device::guest(&relay, invite, "Late");
    let v = late.until("waiting", |r| r.jam_view().filter(|v| v.waiting));
    assert!(!v.lists_people());
    assert_eq!(late.core.library_waits(), Some(LibraryWait::Host));
    let let_in = async {
        relay.sim.sleep(Duration::from_secs(5)).await;
        desk.remote.clone().jam_act(Op::Admit { member: v.you.clone(), accept: true });
    };
    let (page, _) = late.sim.run("a page asked for outside", futures_util::future::join(late.client.read_now(read()), let_in));
    assert_eq!(found(page), ["One"]);
    assert_eq!(late.core.library_waits(), None);
    assert!(late.remote.jam_view().is_some_and(|v| v.lists_people()));
    relay.close();
}

/// A command the nearby door does not take reaches the device through the group's room.
#[test]
fn a_command_the_door_does_not_take_goes_through_the_group() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let door = announced.0.lock().clone().expect("the door announced");
    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    let phone_id = phone.remote.id();
    desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.id == phone_id && d.nearby && d.state.is_some()));
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let said = desk.billed();
    desk.remote.clone().send(phone_id, Op::Pause);
    assert_eq!(phone.told(), Op::Pause);
    assert_eq!(desk.billed(), said + 1, "once, through the sync server");
    relay.close();
}

/// The phone leaves Wi-Fi with its last poll still open. The group connection still works.
#[test]
fn a_stalled_local_connection_does_not_hold_up_a_transfer_or_expire_a_jam() {
    for jam in [false, true] {
        let relay = Relay::new();
        let announced = Arc::new(Announced::default());
        let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
        phone.remote.clone().serve(true);
        let desk = mine(&relay, DeviceKind::Desktop, "Desk");
        desk.playing(&["s1"], 0);
        listed(&[&desk, &phone]);
        if jam { opened(&desk); }
        let door = announced.0.lock().clone().unwrap();
        desk.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
        desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.nearby));
        *relay.door_backlog.lock() = Some(Vec::new());
        let start = relay.sim.now_us();
        desk.remote.clone().pick(Some(phone.remote.id()));
        relay.sim.pass(Duration::from_millis(500));
        assert!(matches!(phone.ops.try_recv(), Ok(Op::Replace { play: true, .. })), "still waiting after {} ms, jam={jam}", (relay.sim.now_us() - start) / 1000);
        assert_eq!(phone.remote.jam_view().is_some_and(|v| v.hosting), jam);
        let waited = relay.door_backlog.lock().take().unwrap();
        assert!(waited.iter().any(|r| r.url.contains("noriRemote.send")), "the handoff stalled at the door, jam={jam}");
        for request in waited.iter().filter(|r| r.url.contains("noriRemote.send")) {
            assert_eq!(relay.lan_exchange(request).unwrap().status, 200);
        }
        relay.sim.settle();
        assert!(phone.ops.try_recv().is_err(), "a late LAN copy never restarts the song");
        relay.close();
    }
}

/// An app that is frozen answers neither at its door nor in the group's room: after a press its device
/// leaves the list like one farther away, though the poll its door holds is still open. Awake, it is back,
/// and does not carry out what waited at its door.
#[test]
fn a_device_nearby_that_sleeps_leaves_the_list() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let door = announced.0.lock().clone().expect("the door announced");
    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    let id = phone.remote.id();
    desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.id == id && d.nearby && d.state.is_some()));
    desk.remote.clone().pick(Some(id.clone()));
    desk.until("the phone's controls", |r| r.active());

    let net = &phone.group.as_ref().unwrap().1;
    net.sleep(true);
    *relay.door_backlog.lock() = Some(Vec::new());
    let start = relay.sim.now_us();
    let star = Op::Star { id: "s1".into(), on: true, source: None };
    desk.remote.clone().send(id.clone(), Op::Pause);
    desk.remote.clone().send(id.clone(), star.clone());
    desk.until("the controls back here", |r| (r.active().is_none() && r.devices().is_empty()).then_some(()));
    let after = (relay.sim.now_us() - start) / 1_000_000;
    // The short LAN deadline leaves the group's full retry window.
    assert!((13..16).contains(&after), "gone {after} s after the press");

    relay.sim.pass(Duration::from_secs(25));
    net.sleep(false);
    let waited = relay.door_backlog.lock().take().unwrap();
    assert!(waited.iter().any(|r| r.url.contains("noriRemote.send")), "the press waits at the door");
    for request in waited.iter().filter(|r| r.url.contains("noriRemote.send")) {
        assert_eq!(relay.lan_exchange(request).unwrap().status, 200, "not too old for the door itself");
    }
    desk.until("the phone listed again", |r| r.devices().into_iter().find(|d| d.id == id && d.state.is_some()));
    relay.sim.pass(Duration::from_secs(5));
    assert_eq!(phone.told(), star, "a favourite counts late");
    assert!(phone.ops.try_recv().is_err(), "once, and the old press is not carried out");
    desk.remote.clone().send(id, Op::Pause);
    assert_eq!(phone.told(), Op::Pause, "a new press arrives");
    relay.close();
}

/// A profile that does not sync is no profile of my devices: neither of them is offered the other.
#[test]
fn a_profile_that_does_not_sync_offers_no_device() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1"], 0);
    phone.remote.clone().serve(true);
    desk.remote.clone().serve(true);
    desk.remote.clone().watch(true);
    desk.until("the phone", |r| r.devices().into_iter().find(|d| d.name == "Phone"));
    phone.until("the desk", |r| r.devices().into_iter().find(|d| d.name == "Desk"));
    let (syncing, _) = desk.group.as_ref().unwrap();
    let local = desk.core.session.settings.with_prefs(|p| p.active_server_id.clone()).unwrap();
    syncing.sync_off(local.clone(), false);
    desk.core.session.settings.change(|p| StoredPrefs { servers: p.servers.iter().map(|s| SavedServer { sync_off: s.id == local, ..s.clone() }).collect(), ..p.clone() });
    desk.until("the phone no longer offered", |r| r.devices().is_empty().then_some(()));
    phone.remote.clone().played(Playing { playing: false, position_ms: 9_000, ..Default::default() });
    relay.sim.pass(Duration::from_secs(5));
    assert!(desk.remote.devices().is_empty(), "nor heard again");
    phone.remote.clone().watch(true);
    phone.until("the desk gone from the phone", |r| r.devices().is_empty().then_some(()));
    relay.close();
}

/// A state goes through the sync server only to my devices with the profile open that this one does
/// not reach on the network: with none open, or the one watching reading it at the door, it costs nothing.
#[test]
fn a_state_costs_nothing_when_no_device_needs_the_server_for_it() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let phone_id = phone.remote.id();
    let at = |ms: i64| Playing { playing: true, position_ms: ms, volume: Some(40), ..Default::default() };

    // The desk reads the phone's state at its door.
    let door = announced.0.lock().clone().expect("the door announced");
    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.id == phone_id && d.nearby && d.state.is_some()));
    let said = phone.billed();
    phone.remote.clone().played(at(60_000));
    desk.until("the phone's new place", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state).filter(|s| s.position_ms == 60_000));
    assert_eq!(phone.billed(), said, "heard at the door");

    // No other device has the profile open.
    stop(&desk);
    relay.sim.pass(Duration::from_secs(1));
    let said = phone.billed();
    phone.remote.clone().played(at(90_000));
    relay.sim.pass(Duration::from_secs(1));
    assert_eq!(phone.billed(), said, "said to nobody");
    relay.close();
}

/// A live profile edit already reaches the entire group. Don't set off another exchange
/// between every pair of players that have also discovered one another on Wi-Fi.
#[test]
fn receiving_a_profile_broadcast_does_not_repeat_it_to_the_room() {
    let relay = Relay::new();
    let first = Arc::new(Announced::default());
    let second = Arc::new(Announced::default());
    let third = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(first.clone()));
    let desk = Device::found(&relay, ann(), DeviceKind::Desktop, "Desk", Some(second.clone()));
    let tablet = Device::found(&relay, ann(), DeviceKind::Desktop, "Tablet", Some(third.clone()));
    let players = [&phone, &desk, &tablet];
    for d in players {
        d.remote.clone().serve(true);
        d.remote.clone().watch(true);
    }
    for (n, d) in players.iter().enumerate() {
        d.until("both over the relay", |r| (r.devices().iter().filter(|p| p.state.is_some()).count() == 2).then_some(()));
        for (m, announced) in [&first, &second, &third].iter().enumerate() {
            if n == m { continue; }
            let a = announced.0.lock().clone().expect("the player's door");
            d.remote.clone().lan_found(a.name, vec!["127.0.0.1".into()], a.port, a.txt);
        }
        d.until("both nearby", |r| (r.devices().iter().filter(|p| p.nearby && p.state.is_some()).count() == 2).then_some(()));
    }
    relay.sim.pass(Duration::from_secs(2));
    let posts = || relay.asked.lock().iter().filter(|r| r.contains("noriRemote.sync?")).count();
    let change = |name: &str| {
        desk.core.session.settings.change(|p| {
            let mut after = p.clone();
            after.servers[0].name = name.into();
            after
        });
    };
    let received = |name: &str| {
        for d in players {
            d.until("same profile on every player", |_| d.core.session.settings.with_prefs(|p| p.servers[0].name == name).filter(|same| *same));
        }
        relay.sim.pass(Duration::from_millis(500));
    };
    let before = posts();
    change("Music");
    received("Music");
    let online = posts() - before;
    let author = format!("dev={}", desk.remote.id());
    let only_editor = relay.asked().iter().filter(|r| r.contains("noriRemote.sync?")).skip(before).all(|r| r.contains(&author));
    // A receiver can look connected while the relay has silently stopped reaching it.
    // The editor still reaches that device's door, without waiting for a timeout.
    let socket = &tablet.group.as_ref().unwrap().1;
    socket.blackhole(true);
    change("Home");
    received("Home");
    socket.blackhole(false);
    // The tablet loses its group connection. Now only the phone sees the tablet's
    // door. The phone must still forward the change it received from the relay.
    desk.remote.clone().watch(false);
    desk.remote.clone().lan_lost(third.0.lock().as_ref().unwrap().name.clone());
    assert!(!desk.remote.devices().iter().any(|d| d.nearby && d.id == tablet.remote.id()));
    relay.offline(&[&tablet]);
    let before = posts();
    change("Records");
    received("Records");
    let disconnected = posts() - before;
    let forwarder = format!("dev={}", phone.remote.id());
    let forwarded = relay.asked().iter().filter(|r| r.contains("noriRemote.sync?")).skip(before).any(|r| r.contains(&forwarder));
    relay.close();
    println!("profile edit, LAN requests with three players online: {online}, with one offline: {disconnected}");
    assert!(forwarded, "the only device that can reach the tablet forwarded the edit");
    assert!(only_editor && (2..=4).contains(&online), "only the editor asks both doors, with at most one answer each");
}

/// A device alone in its group opens no door, announces nothing and looks for nobody, whatever it plays;
/// the moment another pairs, it does all three. What it played meanwhile is what the other hears.
#[test]
fn a_door_opens_and_is_looked_for_only_once_another_device_paired() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.remote.clone().serve(true);
    phone.remote.clone().watch(true);
    phone.playing(&["s1", "s2"], 0);
    relay.sim.settle();
    assert!(announced.0.lock().is_none(), "no door");
    assert!(!announced.1.load(Ordering::Relaxed), "nobody looked for");
    let at = |volume: u8| Playing { playing: true, volume: Some(volume), ..Default::default() };
    phone.remote.clone().played(at(41));

    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let door = announced.0.lock().clone().expect("the door announced");
    assert!(announced.1.load(Ordering::Relaxed), "others looked for");
    relay.offline(&[&phone, &desk]);
    let heard = |volume: u8| {
        desk.remote.clone().watch(true);
        desk.remote.clone().lan_found(door.name.clone(), vec!["127.0.0.1".into()], door.port, door.txt.clone());
        desk.until("the phone's volume at its door", |r| r.devices().into_iter().find(|d| d.nearby && d.state.as_ref().is_some_and(|s| s.volume == Some(volume))));
        desk.remote.clone().watch(false);
        relay.sim.pass(Duration::from_secs(60));
    };
    heard(41);
    // Changed again with the desk's picker closed.
    phone.remote.clone().played(at(42));
    phone.remote.clone().played(at(43));
    heard(43);
    relay.close();
}

/// Two of my devices on one network sync their profiles through the door while the sync server
/// refuses them.
#[test]
fn profiles_sync_through_the_door_when_the_server_refuses() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    phone.remote.clone().serve(true);
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    let door = announced.0.lock().clone().expect("the door announced");
    relay.offline(&[&phone, &desk]);
    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.nearby));
    let names = |d: &Device| d.core.session.settings.with_prefs(|p| p.servers.iter().map(|s| s.name.clone()).collect::<Vec<_>>()).unwrap();
    desk.core.session.settings.change(|p| StoredPrefs { servers: p.servers.iter().map(|s| SavedServer { name: "Music".into(), ..s.clone() }).collect(), ..p.clone() });
    phone.until("the rename through the door", |_| (names(&phone) == ["Music"]).then_some(()));
    relay.close();
}

/// A device whose door this one reaches may not reach this one's (a phone on an emulator's network): its
/// state still goes to it through the sync server.
#[test]
fn a_state_reaches_a_device_that_cannot_reach_this_ones_door() {
    let relay = Relay::new();
    let phone = Device::account(&relay, DeviceKind::Phone, "Phone");
    let announced = Arc::new(Announced::default());
    let desk = Device::found(&relay, ann(), DeviceKind::Desktop, "Desk", Some(announced.clone()));
    desk.remote.clone().serve(true);
    let door = announced.0.lock().clone().expect("the desk's door announced");
    phone.remote.clone().watch(true);
    phone.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    phone.until("the desk nearby", |r| r.devices().into_iter().find(|d| d.nearby));
    phone.remote.clone().watch(false);
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    desk.remote.clone().watch(true);
    let phone_id = phone.remote.id();
    desk.until("the phone playing, through the server", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state).filter(|s| s.playing));
    relay.close();
}

/// A device that stopped reading another's door hears that device through the group's room again: what
/// changes there after it let go of the door reaches it, and is shown over what the door last said.
#[test]
fn a_device_that_lets_go_of_a_door_hears_through_the_group() {
    let relay = Relay::new();
    let announced = Arc::new(Announced::default());
    let phone = Device::found(&relay, ann(), DeviceKind::Phone, "Phone", Some(announced.clone()));
    let desk = Device::account(&relay, DeviceKind::Desktop, "Desk");
    phone.playing(&["s1", "s2"], 0);
    phone.remote.clone().serve(true);
    let door = announced.0.lock().clone().expect("the door announced");
    let phone_id = phone.remote.id();
    desk.remote.clone().watch(true);
    desk.remote.clone().lan_found(door.name, vec!["127.0.0.1".into()], door.port, door.txt);
    desk.until("the phone nearby", |r| r.devices().into_iter().find(|d| d.id == phone_id && d.nearby && d.state.is_some()));
    desk.remote.clone().watch(false);
    let at = |ms: i64, playing: bool| Playing { playing, position_ms: ms, volume: Some(40), ..Default::default() };
    phone.remote.clone().played(at(9_000, false));
    relay.sim.pass(Duration::from_secs(1));
    phone.remote.clone().played(at(20_000, true));
    desk.until("the phone's latest word", |r| r.devices().into_iter().find(|d| d.id == phone_id).and_then(|d| d.state).filter(|s| s.position_ms == 20_000));
    relay.close();
}

/// Under "Ask me first" a guest waits, unheard, until the host or an admin lets it in; turned off,
/// everyone waiting is in.
#[test]
fn asked_first_a_guest_waits_until_the_host_or_an_admin_lets_it_in() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    let dee = Device::guest(&relay, link.clone(), "Dee");
    let dee_id = host.until("Dee in", |r| r.jam_view().filter(|v| v.members.len() == 2)).members[1].id.clone();
    dee.until("the jam", |r| r.jam_view().filter(|v| v.members.len() == 2));
    dee.remote.clone().jam_act(Op::Request { song: Song { id: "s2".into(), ..Default::default() } });
    host.until("Dee's request", |r| r.jam_view().filter(|v| v.pending.len() == 1));
    host.remote.clone().jam_act(Op::Promote { member: dee_id, admin: true });
    host.remote.clone().jam_ask_first(true);

    // Waiting, Gus sees the host and who waits, and nothing of the jam: no members, requests, queue or
    // playback.
    let gus = Device::guest(&relay, link.clone(), "Gus");
    let view = gus.until("Gus waiting", |r| r.jam_view().filter(|v| v.waiting));
    let queue = view.queue.as_ref().map(|q| (q.len, q.entries.len(), q.index, q.playing));
    assert_eq!((view.members.len(), view.pending.len(), queue, view.along), (1, 0, Some((0, 0, None, false)), false), "not in");
    relay.sim.pass(Duration::from_secs(1));
    host.remote.clone().played(Playing { playing: true, position_ms: 1_000, rate: 1.0, index: Some(0), ..Default::default() });
    relay.sim.pass(Duration::from_secs(1));
    assert_eq!(gus.remote.jam_view().and_then(|v| v.queue).map(|q| (q.entries.len(), q.playing)), Some((0, false)), "the host's playing unheard");
    gus.remote.clone().jam_act(Op::Request { song: Song { id: "s2".into(), ..Default::default() } });
    assert_eq!(gus.until("the refusal", |r| r.jam_view().and_then(|v| v.refused)), Refusal::NotAllowed, "a guest waiting asks for nothing");
    let knocking = dee.until("Gus at the door", |r| r.jam_view().and_then(|v| v.knocking.first().cloned()));
    let knock = JamCall::Knock { member: knocking.id.clone(), name: "Gus".into() };
    assert_eq!(*dee.shown.called.lock(), std::slice::from_ref(&knock), "an admin hears of the knock once, and of no request");
    let song = |request| JamCall::Song { request, name: "Dee".into(), title: String::new(), cover: None, provider: false };
    assert_eq!(*host.shown.called.lock(), [song(1), knock.clone()], "the host hears of each once");
    assert!(gus.shown.called.lock().is_empty(), "nobody waits for Gus to decide");

    // Asked over the host's screen, the song keeps its place as Gus knocks: nobody comes under the finger
    // that accepts it. Once its page listed them, only about what comes after.
    let asked = |d: &Device| d.remote.jam_view().unwrap().asked;
    assert_eq!(asked(&host), [song(1), knock.clone()]);
    host.remote.jam_seen();
    assert!(asked(&host).is_empty());
    assert_eq!(asked(&dee), [knock], "an admin's own screen has not listed them");
    dee.remote.clone().jam_act(Op::Admit { member: knocking.id, accept: true });
    let view = gus.until("Gus in", |r| r.jam_view().filter(|v| !v.waiting && v.members.len() == 3));
    assert_eq!((view.pending.len(), view.queue.map(|q| (q.entries.len(), q.playing))), (1, Some((1, true))), "let in, it sees the jam");
    dee.until("nobody at the door", |r| r.jam_view().filter(|v| v.asked.is_empty()));
    gus.remote.clone().jam_act(Op::Request { song: Song { id: "s3".into(), ..Default::default() } });
    host.until("Gus's request", |r| r.jam_view().filter(|v| v.pending.len() == 2));
    assert_eq!(asked(&host), [JamCall::Song { request: 2, name: "Gus".into(), title: String::new(), cover: None, provider: false }]);

    // A second tap on the button of the one just answered is no answer to the one that took its place.
    let answer = |request| host.remote.clone().jam_answer(Op::Decide { request, accept: true });
    let waiting = |d: &Device| d.remote.jam_view().unwrap().pending.iter().map(|p| p.request).collect::<Vec<_>>();
    gus.remote.clone().jam_act(Op::Request { song: Song { id: "s4".into(), ..Default::default() } });
    host.until("another request", |r| r.jam_view().filter(|v| v.asked.len() == 2));
    relay.sim.pass(Duration::from_secs(1));
    answer(2);
    assert_eq!((waiting(&host), asked(&host).len()), (vec![1, 3], 1));
    answer(3);
    assert_eq!(waiting(&host), [1, 3], "asked about a moment ago");
    relay.sim.pass(Duration::from_secs(1));
    answer(3);
    assert_eq!(waiting(&host), [1]);

    let bo = Device::guest(&relay, link, "Bo");
    bo.until("Bo waiting", |r| r.jam_view().filter(|v| v.waiting));
    host.remote.clone().jam_ask_first(false);
    bo.until("Bo in", |r| r.jam_view().filter(|v| !v.waiting && v.members.len() == 4));
    relay.close();
}

#[test]
fn a_guest_stream_stops_before_an_unverified_continuation() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let guest = Device::guest(&relay, opened(&host), "Gus");
    guest.until("the host's queue", |r| r.jam_view()?.queue);
    let resolver = guest.client.stream_resolver().unwrap();
    let song = song_file("s1");
    for range in [None, Some("bytes bad-2999/3000"), Some("bytes 0-1499/3000"), Some("bytes 1500-2998/3000"), Some("bytes 1500-2999/*")] {
        let url = guest.until("the door's key", |_| resolver.resolve("jam-song:160/s1").expect("resolved").ok().filter(|u| u.contains("/rest/noriRemote.")));
        let first = song_bytes("s1", Some(&"bytes=0-1499".into()));
        let mut next = first.clone();
        next.headers.retain(|h| h.name != "content-range");
        if let Some(value) = range {
            next.headers.push(nori_core::transport::HttpHeader { name: "content-range".into(), value: value.into() });
        }
        let valid = range == Some("bytes 1500-2999/*");
        if valid {
            next.body = song[1500..].to_vec();
        }
        relay.stream_parts.lock().extend([first, next]);

        // Read even a short body so we can tell whether any repeated bytes escaped.
        let (port, target) = door_port(&url).unwrap();
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        write!(socket, "GET {target} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut response = BufReader::new(socket);
        let headers: Vec<_> = response.by_ref().lines().map(Result::unwrap).take_while(|line| !line.is_empty()).collect();
        assert!(headers.iter().any(|line| line == "Content-Length: 3000"), "{headers:?}");
        let mut body = Vec::new();
        response.take(3000).read_to_end(&mut body).unwrap();
        assert!(relay.stream_parts.lock().is_empty());
        assert_eq!(body.len(), if valid { 3000 } else { 1500 }, "{range:?}");
        assert_eq!(body, song[..body.len()]);
    }
    relay.close();
}

/// A guest on the host's network streams the host's songs through the host's device first, whatever
/// the host plays from (here a server whose address carries the host's account): the host's device
/// fetches each part with its own account and serves it; a song the jam doesn't play it refuses. The
/// host's server, home only, keeps no guest from listening while every guest is at its door; one sent
/// out is shut out of the door, under its own id or another guest's.
#[test]
fn a_guest_on_the_hosts_network_streams_through_the_hosts_device() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2"], 0);
    let link = opened(&host);
    let gus = Device::guest(&relay, link.clone(), "Gus");
    let own = profile_of(&ServerConfig { user: "gus".into(), password: "pw".into(), ..ann() });
    gus.core.session.settings.change(|p| StoredPrefs { servers: vec![own.clone()], ..p.clone() });
    gus.until("the host's queue", |r| r.jam_view()?.queue);
    let resolver = gus.client.stream_resolver().expect("a guest resolves its streams");
    let song = "jam-song:160/s1";
    assert!(resolver.resolve(song).unwrap().unwrap().contains("u=gus"));
    assert!(resolver.refused(song));
    let url = gus.until("the door's key", |_| resolver.resolve(song).expect("resolved").ok().filter(|u| u.contains("/rest/noriRemote.")));
    assert!(url.contains("/rest/noriRemote.audio?id=s1") && !url.contains("u=gus") && !url.contains("ann"), "through the host's door after the saved account failed: {url}");
    assert!(!gus.remote.jam_view().unwrap().peer_prompt);
    let ask = |url: String, range: &str| {
        let headers = HashMap::from([("Range".to_string(), format!("bytes={range}"))]);
        nori_tasks::block_on(relay.send(Exchange { url, headers, ..Default::default() })).unwrap()
    };
    let part = ask(url, "100-1099");
    assert_eq!((part.status, part.body.as_slice()), (206, &song_file("s1")[100..1100]), "the host's song, the part asked for");
    assert!(relay.asked().iter().any(|a| a.starts_with("stream s1")), "fetched by the host's device");
    let other = gus.client.stream_resolver().unwrap().resolve("jam-song:0/s1").unwrap().unwrap().replace("id=s1", "id=elsewhere");
    assert_ne!(ask(other, "0-9").status, 206, "a song the jam doesn't play is refused");
    assert!(gus.remote.jam_view().is_some_and(|v| v.unplayable.is_empty()));
    host.until("every guest listens at the door", |r| r.jam_view().filter(|v| v.guests == JamGuests::Listen));
    let gus_id = gus.remote.jam_view().unwrap().you;
    let at_door = gus.client.stream_resolver().unwrap().resolve("jam-song:0/s1").unwrap().unwrap();
    host.remote.clone().jam_act(Op::Kick { member: gus_id });
    host.until("Gus out", |r| r.jam_view().filter(|v| v.members.len() == 1));
    assert_eq!(ask(at_door.clone(), "0-9").status, 401, "sent out, Gus is shut out of the host's door");

    // Bo, still in, streams through the door; Gus, knowing Bo's id and every secret the jam's members
    // share, cannot join it as Bo.
    let bo = Device::guest(&relay, link.clone(), "Bo");
    bo.until("the host's queue", |r| r.jam_view()?.queue);
    let bo_resolver = bo.client.stream_resolver().unwrap();
    let bo_url = bo.until("the door's key", |_| bo_resolver.resolve("jam-song:0/s1").unwrap().ok().filter(|u| u.contains("/rest/noriRemote.")));
    assert_eq!(ask(bo_url, "0-9").status, 206, "Bo streams through the door");
    let bo_id = bo.remote.jam_view().unwrap().you;
    let base = &at_door[..at_door.find("/rest/").unwrap()];
    let param = |name: &str| decode(link.split(['#', '&']).find_map(|p| p.strip_prefix(&format!("{name}="))).unwrap());
    let join = nori_remote::lan::target("noriRemote.join", &[("name".into(), "Bo".into()), ("member".into(), bo_id), ("nonce".into(), "f".repeat(64))]);
    for shared in [param("k"), param("h")] {
        let url = format!("{base}{}", nori_remote::lan::signed(&shared, "GET", &join, b"", relay.sim.unix_ms()));
        assert_eq!(ask(url, "0-9").status, 401, "Gus cannot join the door as Bo");
    }
    relay.close();
}

/// A host whose Navidrome shares the jam's songs ends its jam: the share ends with it.
#[test]
fn a_host_with_a_share_ends_its_jam() {
    let relay = Relay::new();
    relay.navidrome.store(true, Ordering::Relaxed);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    opened(&host);
    eventually(&relay, "the share holds the song", || relay.asked_for("updatePlaylist") > 0);
    let (ended, closed) = channel();
    let remote = host.remote.clone();
    std::thread::spawn(move || {
        remote.jam_close();
        let _ = ended.send(());
    });
    closed.recv_timeout(Duration::from_secs(10)).expect("the jam ends");
    eventually(&relay, "the share ended", || relay.asked_for("deleteShare") > 0);
    relay.close();
}

#[test]
fn a_share_that_arrives_after_the_next_jam_starts_is_removed() {
    let relay = Relay::new();
    relay.navidrome.store(true, Ordering::Relaxed);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    *relay.create_delay.lock() = Duration::from_secs(8);
    opened(&host);
    eventually(&relay, "the first share requested", || relay.asked_for("createShare") == 1);
    host.remote.clone().jam_close();
    *relay.create_delay.lock() = Duration::ZERO;
    opened(&host);
    eventually(&relay, "the next jam shared", || relay.asked_for("updatePlaylist") == 1);
    relay.sim.pass(Duration::from_secs(10));
    let deleted = || relay.asked().into_iter().filter(|a| a.starts_with("delete")).map(|a| a.trim_end().to_string()).collect::<Vec<_>>();
    assert_eq!(deleted(), ["deleteShare sh1", "deletePlaylist pl1"]);
    host.remote.clone().jam_close();
    eventually(&relay, "both playlists deleted", || relay.asked_for("deletePlaylist") == 2);
    assert_eq!(deleted(), ["deleteShare sh1", "deletePlaylist pl1", "deleteShare sh2", "deletePlaylist pl2"]);
    relay.close();
}

#[test]
fn private_relay_follows_the_invite_and_uploads_a_range_once() {
    private_relay(None, false);
}

#[test]
fn private_relay_fetches_from_music_server_without_host_audio() {
    private_relay(Some(true), false);
}

#[test]
fn private_relay_uploads_when_the_server_cannot_fetch() {
    private_relay(Some(false), false);
}

#[test]
fn private_relay_uploads_the_original_if_direct_fetch_fails_mid_song() {
    private_relay(Some(true), true);
}

fn private_relay(direct: Option<bool>, interrupt: bool) {
    let relay = Relay::new();
    *relay.direct_fetch.lock() = direct;
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    let server = "https://sync.example/private";
    let key = "34567-89ABC-DEFGH-JKMNP-QRSTH";
    relay.sync.private(key);
    host.client.set_profile(NetProfile { url: SERVER.into(), alt_url: "https://guest.example".into(), ..Default::default() });
    host.core.session.settings.change(|p| {
        let mut prefs = p.clone();
        prefs.sync_server = Some(server.into());
        prefs.servers[0].alt_url = "https://guest.example".into();
        prefs.servers[0].jam_user = "visitors".into();
        prefs.servers[0].jam_password = "test-dedicated-secret".into();
        prefs
    });
    let syncing = &host.group.as_ref().unwrap().0;
    syncing.settings_changed();
    assert!(syncing.set_auth_key(key.into(), "Host".into()));
    host.playing(&["s1"], 0);
    let link = host.sim.run("private Jam", host.remote.clone().jam_open_with(true, false)).unwrap().unwrap();
    let room = room_of(&link);
    let other = Some("https://elsewhere.example".to_string());
    let gus = Device::guest(&relay, &link, "Gus");
    let dee = Device::guest_on(&relay, link, "Dee", other.clone());
    for (guest, own) in [(&gus, None), (&dee, other)] {
        guest.until("host queue", |r| r.jam_view()?.queue);
        guest.remote.clone().listen(true);
        let resolver = guest.client.stream_resolver().unwrap();
        let url = guest.until("private stream", |_| resolver.resolve("jam-song:0/s1")?.ok());
        assert!(url.starts_with("nori-peer:relay/"));
        let song = guest.client.peer_song(&url).unwrap();
        for start in [0, 1300] {
            if interrupt && start == 1300 { *relay.direct_fetch.lock() = Some(false); }
            let (bytes, total) = guest.sim.run("audio", song.read(start)).unwrap();
            assert_eq!(total, Some(3000));
            assert_eq!(bytes, &song_file("s1")[start as usize..]);
        }
        if own.is_some() {
            assert_eq!(relay.posts.lock().len(), 2, "one upload per range for both guests");
            relay.posts.lock()[0].body = None;
            let (bytes, _) = guest.sim.run("evicted range", song.read(0)).unwrap();
            assert_eq!(bytes, song_file("s1"));
            assert!(resolver.refused("jam-song:0/s1"));
            let url = guest.until("guest account after relay", |_| resolver.resolve("jam-song:0/s1")?.ok());
            assert!(url.starts_with("https://guest.example/rest/stream?u=visitors&t="));
        }
        assert!(!guest.remote.jam_view().unwrap().peer_prompt);
        guest.remote.clone().listen(false);
        assert!(guest.sim.run("stopped", song.read(0)).is_err());
        assert_eq!(guest.core.session.settings.with_prefs(|p| (p.sync, p.sync_server.clone())), Some((own.is_some(), own)));
    }
    assert_eq!(relay.posts.lock().len(), 3, "one replacement range after eviction");
    let counts = match direct { None => (0, 3), Some(false) => (1, 3), Some(true) if interrupt => (2, 2), Some(true) => (3, 0) };
    assert_eq!((relay.asked_for("fetch"), relay.asked_for("stream")), counts);
    if direct.is_none() {
        gus.remote.clone().listen(true);
        let resolver = gus.client.stream_resolver().unwrap();
        let name = "jam-song:0/s1";
        let stream = gus.until("using the relay", |_| resolver.resolve(name)?.ok());
        assert!(stream.starts_with("nori-peer:relay/"));
        let song = gus.client.peer_song(&stream).unwrap();
        relay.sync.wall(true);
        host.group.as_ref().unwrap().1.drop_all();
        eventually(&relay, "the host away", || relay.sync.members(&room) == 2);
        relay.sim.settle();
        assert!(gus.sim.run("host disconnected", song.read(10)).is_err());
        assert!(!resolver.unavailable(name));
        relay.sync.wall(false);
        eventually(&relay, "the host back", || relay.sync.members(&room) == 3);
        host.until("guests back", |r| r.jam_view().filter(|v| v.members.len() == 3));
        assert_eq!(gus.until("using relay again", |_| resolver.resolve(name)?.ok()), stream);
        assert_eq!(gus.sim.run("after reconnect", song.read(10)).unwrap().0, &song_file("s1")[10..]);
    }
    relay.close();
}

fn automatic(host: &Device) -> String {
    host.sim.run("automatic Jam", host.remote.clone().jam_open_with(true, false)).unwrap().unwrap()
}

#[test]
fn automatic_retries_a_failed_probe_without_creating_two_shares() {
    let relay = Relay::new();
    relay.navidrome.store(true, Ordering::Relaxed);
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let guest = Device::guest(&relay, automatic(&host), "Gus");
    guest.until("host queue", |r| r.jam_view()?.queue);
    relay.failed_pings.store(1, Ordering::Relaxed);
    guest.remote.clone().listen(true);
    let resolver = guest.client.stream_resolver().unwrap();
    guest.until("share after a failed ping", |_| resolver.resolve("jam-song:0/s1")?.ok().filter(|url| url.contains("/share/")));
    assert!(!guest.remote.jam_view().unwrap().peer_prompt);
    assert_eq!(relay.asked_for("createShare"), 1);
    relay.close();
}

#[test]
fn automatic_allows_a_new_listener_to_retry_an_exhausted_probe() {
    let relay = Relay::new();
    relay.navidrome.store(true, Ordering::Relaxed);
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = automatic(&host);
    let first = Device::guest(&relay, &link, "Gus");
    first.until("host queue", |r| r.jam_view()?.queue);
    relay.failed_pings.store(4, Ordering::Relaxed);
    first.remote.clone().listen(true);
    let resolver = first.client.stream_resolver().unwrap();
    let song = "jam-song:0/s1";
    assert!(resolver.resolve(song).unwrap().is_err());
    relay.sim.pass(Duration::from_secs(45));
    assert_eq!(relay.failed_pings.load(Ordering::Relaxed), 0);
    assert_eq!(relay.asked_for("createShare"), 0);
    let next = Device::guest(&relay, link, "Dee");
    next.until("host queue", |r| r.jam_view()?.queue);
    next.remote.clone().listen(true);
    let second = next.client.stream_resolver().unwrap();
    next.until("a new listener can retry", |_| second.resolve(song)?.ok().filter(|url| url.contains("/share/")));
    first.until("both recover", |_| resolver.resolve(song)?.ok().filter(|url| url.contains("/share/")));
    assert_eq!(relay.asked_for("createShare"), 1);
    relay.close();
}

#[test]
fn automatic_withdraws_a_peer_request_when_the_host_skips_the_song() {
    let relay = Relay::new();
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2", "s3"], 0);
    let guest = Device::guest(&relay, automatic(&host), "Gus");
    guest.until("host queue", |r| r.jam_view()?.queue);
    guest.remote.clone().listen(true);
    let resolver = guest.client.stream_resolver().unwrap();
    guest.until("listener prompt", |r| {
        assert!(resolver.resolve("jam-song:0/s1")?.is_err());
        r.jam_view().filter(|v| v.peer_prompt)
    });
    guest.remote.clone().jam_peer_answer(true);
    host.until("host asked", |r| r.jam_view().filter(|v| v.peer_prompt));
    host.playing(&["s2"], 0);
    host.until("old question withdrawn", |r| r.jam_view().filter(|v| !v.peer_prompt));
    relay.close();
}

#[test]
fn automatic_uses_saved_access_before_creating_a_share() {
    let relay = Relay::new();
    relay.navidrome.store(true, Ordering::Relaxed);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let gus = Device::guest(&relay, automatic(&host), "Gus");
    let own = profile_of(&ServerConfig { user: "gus".into(), password: "pw".into(), ..ann() });
    gus.core.session.settings.change(|p| StoredPrefs { servers: vec![own.clone()], ..p.clone() });
    gus.until("host queue", |r| r.jam_view()?.queue);
    assert!(!gus.remote.jam_view().unwrap().peer_prompt);
    gus.remote.clone().listen(true);
    let resolver = gus.client.stream_resolver().unwrap();
    let song = "jam-song:160/s1";
    let url = resolver.resolve(song).unwrap().unwrap();
    assert!(url.contains("u=gus"), "{url}");
    assert_eq!(relay.asked_for("createShare"), 0);
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    assert!(resolver.refused(song));
    gus.until("a playlist after access failed", |_| resolver.resolve(song)?.ok().filter(|url| url.contains("/share/")));
    assert_eq!(relay.asked_for("createShare"), 1);
    relay.close();
}

#[test]
fn a_requests_only_jam_creates_no_links_and_turning_listening_off_revokes_them() {
    let relay = Relay::new();
    relay.navidrome.store(true, Ordering::Relaxed);
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = host.sim.run("requests only", host.remote.clone().jam_open_with(false, false)).unwrap().unwrap();
    let gus = Device::guest(&relay, link, "Gus");
    gus.until("host queue", |r| r.jam_view()?.queue);
    assert!(!gus.remote.jam_view().unwrap().peer_prompt);
    assert_eq!(relay.asked_for("createShare"), 0);
    let resolver = gus.client.stream_resolver().unwrap();
    for count in 1..=2 {
        host.remote.clone().jam_along(true);
        gus.until("listening available", |r| r.jam_view().filter(|v| v.along));
        gus.remote.clone().listen(true);
        gus.until("published", |_| resolver.resolve("jam-song:0/s1")?.ok().filter(|url| url.contains("/share/")));
        host.remote.clone().jam_along(false);
        gus.until("listening off", |r| r.jam_view().filter(|v| !v.along));
        eventually(&relay, "public links revoked", || relay.asked_for("deleteShare") == count);
    }
    relay.close();
}

#[test]
fn automatic_uses_only_the_opted_in_guest_login_before_peer_audio() {
    let relay = Relay::new();
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    let base = "https://guest.example";
    host.client.set_profile(NetProfile { url: SERVER.into(), alt_url: base.into(), ..Default::default() });
    host.core.session.settings.change(|p| {
        let mut p = p.clone();
        let server = &mut p.servers[0];
        server.alt_url = base.into();
        server.jam_user = "visitors".into();
        server.jam_password = "test-dedicated-secret".into();
        p
    });
    host.playing(&["s1"], 0);
    let gus = Device::guest(&relay, automatic(&host), "Gus");
    gus.until("host queue", |r| r.jam_view()?.queue);
    gus.remote.clone().listen(true);
    let resolver = gus.client.stream_resolver().unwrap();
    let url = gus.until("dedicated guest access", |_| resolver.resolve("jam-song:160/s1")?.ok());
    assert!(url.starts_with("https://guest.example/rest/stream?u=visitors&t=") && url.contains("id=s1") && !url.contains("test-dedicated-secret"), "{url}");
    assert!(!resolver.unavailable("jam-song:160/s1"), "retry the last route before asking about P2P");
    assert_eq!(resolver.resolve("jam-song:160/s1").unwrap().unwrap(), url);
    assert!(resolver.refused("jam-song:160/s1"));
    assert!(resolver.resolve("jam-song:160/s1").unwrap().is_err());
    assert!(gus.remote.jam_view().unwrap().peer_prompt);
    assert!(!host.remote.jam_view().unwrap().peer_prompt);
    gus.remote.clone().jam_peer_answer(false);
    assert!(resolver.resolve("jam-song:160/s1").unwrap().is_err());
    assert!(!gus.remote.jam_view().unwrap().peer_prompt);
    assert!(!host.remote.jam_view().unwrap().peer_prompt);
    assert_eq!(host.remote.jam_view().unwrap().guests, JamGuests::Listen);
    host.core.session.settings.change(|p| {
        let mut p = p.clone();
        p.servers[0].jam_user = "fixed".into();
        p
    });
    gus.remote.clone().listen(false);
    gus.remote.clone().listen(true);
    let fixed = gus.until("corrected login", |_| resolver.resolve("jam-song:160/s1")?.ok());
    assert!(fixed.contains("u=fixed"), "{fixed}");
    relay.close();
}

#[test]
fn peer_fallback_is_withdrawn_when_listening_stops_and_a_host_can_decline() {
    let relay = Relay::new();
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let gus = Device::guest(&relay, automatic(&host), "Gus");
    gus.until("host queue", |r| r.jam_view()?.queue);
    let resolver = gus.client.stream_resolver().unwrap();
    let song = "jam-song:0/s1";
    assert!(!gus.remote.jam_view().unwrap().peer_prompt);
    gus.remote.clone().listen(true);
    gus.until("listener decides first", |r| {
        assert!(resolver.resolve(song)?.is_err());
        r.jam_view().filter(|v| v.peer_prompt && v.unplayable.is_empty())
    });
    gus.remote.clone().jam_peer_answer(true);
    host.until("host asked", |r| r.jam_view().filter(|v| v.peer_prompt));
    gus.remote.clone().listen(false);
    host.until("question withdrawn", |r| r.jam_view().filter(|v| !v.peer_prompt));
    host.remote.clone().jam_peer_answer(true); // A stale dialog cannot grant access.
    gus.remote.clone().listen(true);
    assert!(resolver.resolve(song).unwrap().is_err());
    host.until("host asked again", |r| r.jam_view().filter(|v| v.peer_prompt));
    host.remote.clone().jam_peer_answer(false);
    gus.until("no connection after decline", |r| {
        assert!(resolver.resolve(song)?.is_err());
        r.jam_view().filter(|v| !v.peer_prompt && v.unplayable == ["s1"])
    });
    assert!(!host.remote.jam_view().unwrap().peer_prompt);
    relay.close();
}

#[test]
#[ignore = "real ICE sockets, run with NORI_JAM_STUN='' for a local-only connection"]
fn automatic_peer_uses_the_room_for_signaling_and_seeks_over_the_data_channel() {
    assert_eq!(option_env!("NORI_JAM_STUN"), Some(""));
    let relay = Relay::new();
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2", "s3"], 0);
    let gus = Device::guest(&relay, automatic(&host), "Gus");
    gus.until("host queue", |r| r.jam_view()?.queue);
    gus.remote.clone().listen(true);
    let resolver = gus.client.stream_resolver().unwrap();
    gus.until("fallback prompt", |r| {
        assert!(resolver.resolve("jam-song:0/s1")?.is_err());
        r.jam_view().filter(|v| v.peer_prompt)
    });
    assert!(!host.remote.jam_view().unwrap().peer_prompt);
    gus.remote.clone().jam_peer_answer(true);
    host.until("listener needs a peer", |r| r.jam_view().filter(|v| v.peer_prompt));
    assert!(resolver.resolve("jam-song:0/s1").unwrap().is_err());
    host.remote.clone().jam_peer_answer(true);
    let url = gus.until("a peer stream", |_| resolver.resolve("jam-song:0/s1")?.ok());
    let peer = gus.client.peer_song(&url).expect("peer loader");
    let ahead = "jam-song:0/s3";
    let early = gus.client.peer_song(&resolver.resolve(ahead).unwrap().unwrap()).unwrap();
    assert_eq!(nori_tasks::block_on(early.read(0)), Err(nori_core::remote::PeerFailure::Unavailable));
    assert!(!resolver.unavailable(ahead));
    assert!(gus.remote.jam_view().unwrap().unplayable.is_empty());
    for start in [0, 1700, 293] {
        let (bytes, len) = nori_tasks::block_on(peer.read(start)).unwrap();
        assert_eq!(len, Some(3000));
        assert_eq!(bytes, &song_file("s1")[start as usize..]);
    }
    gus.remote.clone().listen(false);
    assert!(nori_tasks::block_on(peer.read(0)).is_err());
    relay.close();
}

/// A guest with an account of its own on the host's server streams the host's songs with it.
#[test]
fn a_guest_with_its_own_account_on_the_hosts_server_streams_with_it() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    let gus = Device::guest(&relay, link, "Gus");
    // Away from the host's network: its door does not answer.
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let own = profile_of(&ServerConfig { user: "gus".into(), password: "pw".into(), ..ann() });
    let second = profile_of(&ServerConfig { user: "second".into(), password: "pw".into(), ..ann() });
    let unrelated = profile_of(&ServerConfig { url: "https://other.invalid".into(), ..ann() });
    gus.core.session.settings.change(|p| StoredPrefs { servers: vec![own.clone(), unrelated.clone(), second.clone()], ..p.clone() });
    gus.until("the host's queue", |r| r.jam_view()?.queue);
    let url = gus.client.stream_resolver().expect("a guest resolves its streams").resolve("jam-song:160/s1").expect("resolved").expect("a way");
    assert!(url.starts_with(&format!("{SERVER}/rest/stream")) && url.contains("u=gus") && url.contains("id=s1") && url.contains("maxBitRate=160"), "{url}");
    assert!(gus.remote.jam_view().is_some_and(|v| v.unplayable.is_empty()));
    let resolver = gus.client.stream_resolver().unwrap();
    assert!(resolver.refused("jam-song:160/s1"));
    let url = resolver.resolve("jam-song:160/s1").unwrap().unwrap();
    assert!(url.starts_with(&format!("{SERVER}/rest/stream")) && url.contains("u=second"), "{url}");
    relay.close();
}

/// One in a jam's room by its invite alone, speaking there by hand with a guest key of its own.
struct Intruder {
    syncing: Arc<Syncing>,
    seal: nori_sync::JamSeal,
    key: nori_sync::JamGuest,
    told: Arc<Ears>,
    sim: Arc<Native>,
}

impl Intruder {
    fn new(relay: &Arc<Relay>, link: &str) -> Intruder {
        let Some(nori_core::remote::Invite::Sync { server, key, host }) = nori_core::remote::parse_invite(link) else { panic!("not a sync jam") };
        let net = HubSockets::new(&relay.sync, Some(relay.sim.clone()));
        let sim = relay.sim.clone();
        let settings = nori_core::settings_store::Settings::new();
        let syncing = Syncing::new(settings, net.clone(), Arc::new(Synced), SyncReach::Computer, Box::new(move || sim.clone() as Arc<dyn Tasks>));
        net.tell(&syncing);
        let seal = nori_sync::JamSeal::joining(&key, &host).unwrap();
        let told = Arc::new(Ears::default());
        syncing.jam_open(server, seal.room(), false, told.clone());
        let intruder = Intruder { syncing, seal, key: nori_sync::JamGuest::default(), told, sim: relay.sim.clone() };
        intruder.me();
        intruder
    }

    /// Its number in the room.
    fn me(&self) -> u32 {
        self.sim.until("in the room", || self.told.0.lock().iter().find_map(|h| if let nori_sync::JamHeard::Entered { me, .. } = h { Some(*me) } else { None }))
    }

    /// What it heard said, still sealed, by whom.
    fn heard(&self) -> Vec<(u32, Vec<u8>)> {
        self.told.0.lock().iter().filter_map(|h| if let nori_sync::JamHeard::Said { from, payload } = h { Some((*from, payload.clone())) } else { None }).collect()
    }

    /// Everything it can read of what it heard: what opens with the invite and its lock, and the states
    /// that open with the keys it was told among it.
    fn read(&self) -> Vec<JamSaid> {
        let words: Vec<_> = self.heard().iter().filter_map(|(_, p)| self.seal.open(p)).map(|(plain, _)| {
            let mut reader = nori_pack::Deserializer::new(&plain);
            let said: JamSaid = serde::Deserialize::deserialize(&mut reader).unwrap();
            let tail: &[u8] = if matches!(said, JamSaid::Members { .. }) { serde::Deserialize::deserialize(&mut reader).unwrap() } else { &[] };
            (said, tail.to_vec())
        }).collect();
        let keys: Vec<_> = words.iter().filter_map(|(said, _)| match said {
            JamSaid::Key { key, .. } => nori_sync::JamEpoch::from_text(key),
            _ => None,
        }).collect();
        let mut read = Vec::new();
        for (said, tail) in words {
            if matches!(said, JamSaid::Members { .. }) {
                if let Some(plain) = keys.iter().find_map(|k| k.open(&tail)) {
                    read.push(JamSaid::State { state: nori_sync::unpack_state(&plain).unwrap() });
                }
            }
            read.push(said);
        }
        read
    }

    fn reads_title(&self, title: &str) -> bool {
        self.read().iter().any(|said| matches!(said, JamSaid::State { state } if state.entries.iter().any(|e| e.title == title)))
    }

    fn say(&self, to: Option<u32>, payload: Vec<u8>) {
        assert!(self.syncing.jam_say(to, payload), "said");
    }

    /// Says `said` signed with its own key.
    fn tell(&self, said: JamSaid) {
        self.tell_as(&self.key, self.me(), said);
    }

    /// Says `said` signed with `guest`'s key, as member `me`, in the host's session now.
    fn tell_as(&self, guest: &nori_sync::JamGuest, me: u32, said: JamSaid) {
        self.say(None, self.seal.seal_guest(&nori_pack::to_vec_named(&said).unwrap(), me, guest, self.session()));
    }

    /// The host's session, from the newest of its words heard.
    fn session(&self) -> nori_sync::JamSession {
        self.sim.until("the host's word", || self.heard().iter().rev().find_map(|(_, p)| match self.seal.open(p)?.1 {
            nori_sync::Signed::Host(s) => Some(s.session),
            nori_sync::Signed::Guest { .. } => None,
        }))
    }

    /// Says it is guest `guest`, named `name`.
    fn hello(&self, guest: &nori_sync::JamGuest, name: &str) {
        let member = Member { id: guest.id(), name: name.into(), kind: DeviceKind::Guest, state: None };
        self.tell_as(guest, self.me(), JamSaid::Hello { member: Box::new(member), lock: self.seal.lock_text(), requests_share: false });
    }
}

/// Every message the sync server passes from now on, as the server sees it.
fn tapped(relay: &Relay) -> Arc<Mutex<Vec<Vec<u8>>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let tap = seen.clone();
    relay.sync.lose(move |p| {
        tap.lock().push(p.to_vec());
        false
    });
    seen
}

/// The guests' hellos among `payloads`, opened with the invite `link`.
fn hellos(link: &str, payloads: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let Some(nori_core::remote::Invite::Sync { key, host, .. }) = nori_core::remote::parse_invite(link) else { panic!("not a sync jam") };
    let seal = nori_sync::JamSeal::joining(&key, &host).unwrap();
    payloads.iter().filter(|p| seal.open(p).is_some_and(|(plain, signed)| matches!(signed, nori_sync::Signed::Guest { .. }) && matches!(nori_pack::from_slice(&plain), Ok(JamSaid::Hello { .. })))).cloned().collect()
}

/// The songs the device's player was told to add, since last asked.
fn added(d: &Device) -> Vec<String> {
    d.ops.try_iter().filter_map(|op| if let Op::Add { songs, .. } = op { Some(songs) } else { None }).flatten().map(|s| s.id).collect()
}

/// A guest's id is its key: one in the room claiming an admin's id, or replaying the admin's word that
/// it is here, takes nothing of the admin's.
#[test]
fn no_one_in_a_jams_room_takes_another_guests_place() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    let mallory = Intruder::new(&relay, &link);
    let seen = tapped(&relay);
    let dee = Device::guest(&relay, link.clone(), "Dee");
    let dee_id = host.until("Dee in", |r| r.jam_view().filter(|v| v.members.len() == 2)).members[1].id.clone();
    host.remote.clone().jam_act(Op::Promote { member: dee_id.clone(), admin: true });
    dee.until("Dee an admin", |r| r.jam_view().filter(|v| v.members.iter().any(|m| m.role == Role::Admin)));
    let request = |id: &str| JamSaid::Command { id: 7, op: Box::new(Op::Request { song: Song { id: id.into(), ..Default::default() } }), at: None };

    let dee_hello = hellos(&link, &seen.lock()).pop().expect("Dee's hello");
    mallory.say(None, dee_hello);
    mallory.tell(request("s8"));
    let member = Member { id: dee_id, name: "Dee".into(), kind: DeviceKind::Guest, state: None };
    mallory.tell(JamSaid::Hello { member: Box::new(member), lock: mallory.seal.lock_text(), requests_share: false });
    mallory.tell(request("s9"));
    relay.sim.pass(Duration::from_secs(2));
    assert_eq!(added(&host), Vec::<String>::new(), "nothing asked as Dee goes in");
    assert_eq!(host.remote.jam_view().unwrap().members.len(), 2, "Mallory is no member");
    dee.remote.clone().jam_act(Op::Request { song: Song { id: "s7".into(), ..Default::default() } });
    assert_eq!(host.until("Dee's song", |_| Some(added(&host)).filter(|a| !a.is_empty())), ["s7"], "Dee still asks as an admin");
    relay.close();
}

/// The server numbers a room anew once it empties: a guest's hello it saw before, said again by one
/// that got the guest's number, takes nothing of the guest's.
#[test]
fn a_guests_hello_said_again_on_its_number_reused_is_no_one() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    let room = room_of(&link);
    let seen = tapped(&relay);
    let dee = Device::guest(&relay, link.clone(), "Dee");
    host.until("Dee in", |r| r.jam_view().filter(|v| v.members.len() == 2));
    let dee_hello = hellos(&link, &seen.lock()).pop().expect("Dee's hello");

    dee.remote.clone().jam_leave();
    eventually(&relay, "Dee gone", || relay.sync.members(&room) == 1);
    relay.sync.wall(true);
    host.group.as_ref().unwrap().1.drop_all();
    eventually(&relay, "the room empty", || relay.sync.members(&room) == 0);
    relay.sync.wall(false);
    eventually(&relay, "the host back", || relay.sync.members(&room) == 1);
    let mallory = Intruder::new(&relay, &link);
    assert_eq!(mallory.me(), 1, "Dee's number, as the host's is 0 again");
    mallory.session();
    mallory.say(None, dee_hello);
    relay.sim.pass(Duration::from_secs(2));
    assert_eq!(host.remote.jam_view().unwrap().members.len(), 1, "Mallory is not Dee");
    assert!(!mallory.reads_title("S1"), "and reads nothing");
    relay.close();
}

/// A guest let in whose key the server lost asks the host for it again, and reads the jam's state.
#[test]
fn a_guest_whose_key_was_lost_asks_for_it_again() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    let Some(nori_core::remote::Invite::Sync { key, host: signer, .. }) = nori_core::remote::parse_invite(&link) else { panic!("not a sync jam") };
    let seal = nori_sync::JamSeal::joining(&key, &signer).unwrap();
    // What the host tells Gus alone (its key) opens only with Gus's lock: each is lost until Gus asks.
    let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let heard = asked.clone();
    relay.sync.lose(move |p| match seal.open(p) {
        Some((plain, _)) => {
            if matches!(nori_pack::from_slice(&plain), Ok(JamSaid::NoKey)) {
                heard.store(true, Ordering::Relaxed);
            }
            false
        }
        None => !heard.load(Ordering::Relaxed),
    });
    let gus = Device::guest(&relay, link, "Gus");
    gus.until("the host's queue", |r| r.jam_view()?.queue.filter(|q| q.index == Some(0)));
    assert!(asked.load(Ordering::Relaxed), "the key, lost, then asked for");
    relay.close();
}

/// Only the guests let in read the jam's state: not one in the room that never said who it is, not one
/// waiting, and not one sent out, from then on.
#[test]
fn only_guests_let_in_read_the_jams_state() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    let silent = Intruder::new(&relay, &link);
    let mallory = Intruder::new(&relay, &link);
    let key = nori_sync::JamGuest::default();
    mallory.hello(&key, "Mallory");
    host.until("Mallory in", |r| r.jam_view().filter(|v| v.members.len() == 2));
    let _gus = Device::guest(&relay, link.clone(), "Gus");
    host.until("Gus in", |r| r.jam_view().filter(|v| v.members.len() == 3));
    eventually(&relay, "Mallory, let in, reads the queue", || mallory.reads_title("S1"));

    // The relay starts broadcasting to each arrival before its Hello reaches the host.
    let before = silent.heard().len();
    host.playing(&["s2"], 0);
    eventually(&relay, "the admitted guest hears the next song", || mallory.reads_title("S2"));
    assert_eq!(silent.heard().len(), before, "no playback while the host is waiting for Hello");

    host.remote.clone().jam_act(Op::Kick { member: key.id() });
    host.until("Mallory out", |r| r.jam_view().filter(|v| v.members.len() == 2));
    host.playing(&["s3"], 0);
    relay.sim.pass(Duration::from_secs(2));
    host.remote.clone().jam_ask_first(true);
    let _bo = Device::guest(&relay, link, "Bo");
    host.until("Bo waits", |r| r.jam_view().filter(|v| !v.knocking.is_empty()));
    relay.sim.pass(Duration::from_secs(2));
    assert!(!silent.reads_title("S1") && !silent.reads_title("S3"), "one that never said who it is reads nothing");
    assert!(!mallory.reads_title("S3"), "sent out, Mallory reads nothing new");
    mallory.hello(&key, "Mallory");
    let before = host.remote.jam_view().unwrap().guests;
    mallory.tell_as(&key, mallory.me(), JamSaid::Unreachable { why: Unreachable::NoPlugin });
    host.playing(&["s4"], 0);
    relay.sim.pass(Duration::from_secs(2));
    assert_eq!(host.remote.jam_view().unwrap().guests, before);
    assert!(!mallory.reads_title("S4"), "sent out, it stays out");
    relay.close();
}

/// A guest sent out while the host is away from the room reads nothing the host says once back.
#[test]
fn a_guest_sent_out_while_the_host_was_away_reads_nothing_after() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    let room = room_of(&link);
    let mallory = Intruder::new(&relay, &link);
    let key = nori_sync::JamGuest::default();
    mallory.hello(&key, "Mallory");
    host.until("Mallory in", |r| r.jam_view().filter(|v| v.members.len() == 2));
    eventually(&relay, "Mallory, let in, reads the queue", || mallory.reads_title("S1"));

    relay.sync.wall(true);
    host.group.as_ref().unwrap().1.drop_all();
    eventually(&relay, "the host away", || relay.sync.members(&room) == 1);
    host.remote.clone().jam_act(Op::Kick { member: key.id() });
    relay.sync.wall(false);
    eventually(&relay, "the host back", || relay.sync.members(&room) == 2);
    host.playing(&["s4"], 0);
    relay.sim.pass(Duration::from_secs(2));
    assert!(!mallory.reads_title("S4"), "sent out, Mallory reads nothing new");
    relay.close();
}

/// The host's earlier word said again by another in the room rolls nothing back, and moves no guest's
/// way to the host.
#[test]
fn a_hosts_word_said_again_by_another_is_dropped() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2"], 0);
    let link = opened(&host);
    let mallory = Intruder::new(&relay, &link);
    let gus = Device::guest(&relay, link, "Gus");
    gus.until("the host's queue", |r| r.jam_view()?.queue.filter(|q| q.index == Some(0)));
    let earlier: Vec<Vec<u8>> = mallory.heard().into_iter().filter(|(_, p)| mallory.seal.open(p).is_some_and(|(_, s)| matches!(s, nori_sync::Signed::Host(_)))).map(|(_, p)| p).collect();
    assert!(!earlier.is_empty(), "the host spoke");
    host.core.session.set(vec![ItemKey::own("s1".to_string()), ItemKey::own("s2".to_string())], Some(1), false, None);
    host.remote.clone().played(Playing { playing: true, position_ms: 0, index: Some(1), ..Default::default() });
    gus.until("the next song", |r| r.jam_view()?.queue.filter(|q| q.index == Some(1)));
    earlier.into_iter().for_each(|p| mallory.say(None, p));
    relay.sim.pass(Duration::from_millis(300));
    assert_eq!(gus.remote.jam_view().and_then(|v| v.queue?.index), Some(1), "not rolled back");
    gus.remote.clone().jam_act(Op::Request { song: Song { id: "s5".into(), ..Default::default() } });
    host.until("Gus's request reaches the host", |r| r.jam_view().filter(|v| v.pending.len() == 1));
    let commands = mallory.heard().iter().filter(|(_, p)| mallory.seal.open(p).is_some_and(|(plain, _)| matches!(nori_pack::from_slice(&plain), Ok(JamSaid::Command { .. })))).count();
    assert_eq!(commands, 0, "Gus's way to the host stays the host's");
    relay.close();
}

/// The guest number a word in a jam's room was signed as, by guest key `id`, opened with the invite `link`.
fn signed_by(link: &str, payload: &[u8]) -> Option<(String, u32)> {
    let Some(nori_core::remote::Invite::Sync { key, host, .. }) = nori_core::remote::parse_invite(link) else { panic!("not a sync jam") };
    match nori_sync::JamSeal::joining(&key, &host).unwrap().open(payload)?.1 {
        nori_sync::Signed::Guest { id, signed } => Some((id, signed.by)),
        nori_sync::Signed::Host(_) => None,
    }
}

/// The server can make no word an admin's: not one another signed, said as the admin's number, nor the
/// admin's own said again.
#[test]
fn a_word_the_server_makes_an_admins_is_dropped() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    let mallory = Intruder::new(&relay, &link);
    let seen = tapped(&relay);
    let dee = Device::guest(&relay, link.clone(), "Dee");
    let dee_id = host.until("Dee in", |r| r.jam_view().filter(|v| v.members.len() == 2)).members[1].id.clone();
    host.remote.clone().jam_act(Op::Promote { member: dee_id.clone(), admin: true });
    dee.until("Dee an admin", |r| r.jam_view().filter(|v| v.members.iter().any(|m| m.role == Role::Admin)));
    dee.remote.clone().jam_act(Op::Request { song: Song { id: "s7".into(), ..Default::default() } });
    assert_eq!(host.until("Dee's song", |_| Some(added(&host)).filter(|a| !a.is_empty())), ["s7"]);
    let dee_n = seen.lock().iter().find_map(|p| signed_by(&link, p).filter(|(id, _)| *id == dee_id)).expect("Dee spoke").1;
    let dee_words: Vec<Vec<u8>> = seen.lock().iter().filter(|p| signed_by(&link, p).is_some_and(|(id, _)| id == dee_id)).cloned().collect();

    let mallory_n = mallory.me();
    relay.sync.misroute(move |from, _| nori_sync::hub::Misrouted { from: if from == mallory_n { dee_n } else { from }, to_everyone: false });
    let request = |id: &str| JamSaid::Command { id: 9, op: Box::new(Op::Request { song: Song { id: id.into(), ..Default::default() } }), at: None };
    mallory.tell_as(&mallory.key, dee_n, request("s8"));
    mallory.tell(request("s9"));
    dee_words.into_iter().for_each(|p| mallory.say(None, p));
    relay.sim.pass(Duration::from_secs(2));
    assert_eq!(added(&host), Vec::<String>::new(), "nothing asked as Dee");
    relay.close();
}

/// What the host tells one guest alone (the jam's key, its door) reads nowhere else, wherever the
/// server passes it.
#[test]
fn what_the_host_tells_one_guest_reads_nowhere_else() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    let mallory = Intruder::new(&relay, &link);
    relay.sync.misroute(|from, _| nori_sync::hub::Misrouted { from, to_everyone: true });
    let gus = Device::guest(&relay, link, "Gus");
    gus.until("the host's queue", |r| r.jam_view()?.queue.filter(|q| q.index == Some(0)));
    relay.sim.pass(Duration::from_secs(2));
    assert!(!mallory.reads_title("S1"));
    assert!(!mallory.read().iter().any(|said| matches!(said, JamSaid::Key { .. } | JamSaid::Door { .. })));
    relay.close();
}

/// A queue whose songs take nearly a whole message reaches the guests; one larger leaves out the songs
/// farthest from the one playing.
#[test]
fn a_large_jam_state_reaches_the_guests_its_far_songs_left_out_past_a_message() {
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    // Ids that do not compress, as a long queue's songs don't: the state goes compressed.
    let seed = std::cell::Cell::new(0x9e37_79b9_7f4a_7c15u64);
    let noise = |len: usize| {
        (0..len).map(|_| {
            let mut x = seed.get();
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            seed.set(x);
            char::from(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"[(x % 64) as usize])
        }).collect::<String>()
    };
    let long = |n: usize, len: usize| (0..60).map(|i| format!("s{i}-{}", noise(len))).take(n).collect::<Vec<_>>();
    let ids = long(60, 600);
    host.playing(&ids.iter().map(String::as_str).collect::<Vec<_>>(), 0);
    let link = opened(&host);
    let gus = Device::guest(&relay, link, "Gus");
    let queue = gus.until("the host's queue", |r| r.jam_view()?.queue.filter(|q| q.index == Some(0)));
    assert_eq!(queue.entries.len(), 41, "every song sent");

    let ids = long(60, 2_500);
    host.playing(&ids.iter().map(String::as_str).collect::<Vec<_>>(), 5);
    let queue = gus.until("the larger queue", |r| r.jam_view()?.queue.filter(|q| q.index == Some(5)));
    assert!(queue.entries.len() < 46 && queue.entries.iter().any(|e| e.index == 5), "{} songs", queue.entries.len());
    relay.close();
}

#[test]
fn a_guest_uses_a_share_that_arrives_while_the_door_times_out() {
    let relay = Relay::new();
    relay.navidrome.store(true, Ordering::Relaxed);
    *relay.share_delay.lock() = Duration::from_secs(4);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    *relay.doors_refuse.lock() = Some(Duration::from_secs(3));
    let guest = Device::guest(&relay, link, "Gus");
    let leads = Arc::new(Leads::default());
    guest.remote.follow_with(Some(leads.clone()));
    guest.remote.clone().listen(true);
    guest.until("the song", |_| leads.last().flatten());
    let resolver = guest.client.stream_resolver().unwrap();
    let result = resolver.resolve("jam-song:0/s1").unwrap();
    assert!(relay.asked().iter().any(|a| a.contains("noriRemote.join")));
    assert!(result.is_ok_and(|url| url.contains("/share/")), "the share became ready during the LAN request");
    assert!(guest.remote.jam_view().unwrap().unplayable.is_empty());
    relay.close();
}

#[test]
fn a_guest_can_listen_when_the_share_arrives_mid_song() {
    let relay = Relay::new();
    relay.navidrome.store(true, Ordering::Relaxed);
    relay.parts_as_whole.store(true, Ordering::Relaxed);
    *relay.share_delay.lock() = Duration::from_secs(8);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1", "s2", "s1"], 2);
    let link = opened(&host);
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let guest = Device::guest(&relay, link, "Gus");
    let leads = Arc::new(Leads::default());
    guest.remote.follow_with(Some(leads.clone()));
    guest.remote.clone().listen(true);
    guest.until("the repeated song", |_| leads.last().flatten().filter(|l| l.index == 2));
    let resolver = guest.client.stream_resolver().unwrap();
    let song = "jam-song:0/s1";
    let waits = || leads.last().flatten().is_some_and(|l| !l.playing && l.index == 2);
    assert!(matches!(resolver.resolve(song), Some(Err(nori_core::transport::NetError::Transport { .. }))), "nothing to stream yet: asked for again");
    assert!(!resolver.refused(song));
    assert!(waits() && guest.remote.jam_view().unwrap().unplayable.is_empty(), "nothing is opened again until it has an address, and nothing skipped");
    relay.sim.pass(Duration::from_secs(10));
    assert!(leads.last().flatten().is_some_and(|l| l.playing && l.index == 2), "the guest can play the current entry now");
    assert!(resolver.whole(song), "the guest learned how to fetch the share before resolving it");
    assert!(!resolver.whole("https://music.example/other"));
    let url = resolver.resolve(song).unwrap().unwrap();
    assert!(url.contains("/share/"), "the share of the current entry");
    assert!(guest.remote.jam_view().unwrap().unplayable.is_empty());
    assert_eq!(host.remote.jam_view().unwrap().guests, JamGuests::Listen, "no guest had trouble");
    assert!(!guest.remote.jam_view().unwrap().peer_prompt);
    assert!(resolver.refused(song), "P2P is available after a real refusal");
    assert!(resolver.resolve(song).unwrap().is_err());
    assert!(guest.remote.jam_view().unwrap().peer_prompt);
    assert!(!host.remote.jam_view().unwrap().peer_prompt);
    guest.remote.clone().jam_peer_answer(false);
    assert!(resolver.resolve(song).unwrap().is_err());
    host.remote.clone().volume_changed(Some(60));
    relay.sim.pass(Duration::from_secs(1));
    assert_eq!(leads.last(), Some(None), "a volume change cannot revive a refused address");
    relay.close();
}

#[test]
fn an_accountless_guest_tries_the_public_share_then_the_original_address() {
    let relay = Relay::new();
    relay.navidrome.store(true, Ordering::Relaxed);
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.client.set_profile(NetProfile { url: SERVER.into(), alt_url: "https://music.example/navi/rest/".into(), ..Default::default() });
    host.playing(&["s1"], 0);
    let guest = Device::guest(&relay, opened(&host), "Gus");
    guest.until("the host's queue", |r| r.jam_view()?.queue);
    let resolver = guest.client.stream_resolver().unwrap();
    let song = "jam-song:0/s1";
    let public = guest.until("the public address", |_| resolver.resolve(song)?.ok());
    assert!(public.starts_with("https://music.example/navi/share/"), "{public}");
    assert!(!resolver.whole(song), "the share answers ranges");
    assert!(resolver.unavailable(song), "the LAN route is still available");
    let direct = resolver.resolve(song).unwrap().unwrap();
    assert_eq!(direct, public.replace("https://music.example/navi", SERVER));
    assert!(resolver.unavailable(song), "the host's local connection is still untried");
    assert!(resolver.resolve(song).unwrap().is_err());
    assert!(!guest.remote.jam_view().unwrap().peer_prompt, "watching without listening never prompts");
    assert_eq!(guest.remote.jam_view().unwrap().unplayable, ["s1"]);
    guest.remote.clone().network_back();
    assert!(guest.remote.jam_view().unwrap().unplayable.is_empty());
    assert_eq!(resolver.resolve(song).unwrap().unwrap(), public);
    relay.close();
}

/// A guest whose own account on the host's server is refused streams from the jam's share next.
#[test]
fn a_guest_whose_own_account_is_refused_streams_from_the_share() {
    let relay = Relay::new();
    relay.navidrome.store(true, Ordering::Relaxed);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let link = opened(&host);
    let gus = Device::guest(&relay, link, "Gus");
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let own = profile_of(&ServerConfig { user: "gus".into(), password: "old".into(), ..ann() });
    gus.core.session.settings.change(|p| StoredPrefs { servers: vec![own.clone()], ..p.clone() });
    let resolver = gus.client.stream_resolver().unwrap();
    eventually(&relay, "the share holds the song", || relay.asked_for("updatePlaylist") > 0);
    host.group.as_ref().unwrap().0.woke();
    eventually(&relay, "the share read", || relay.asked().iter().any(|a| a.starts_with("share ")));
    relay.sim.pass(Duration::from_secs(2));
    let url = resolver.resolve("jam-song:160/s1").unwrap().unwrap();
    assert!(url.contains("u=gus"), "its own account first: {url}");
    assert!(resolver.refused("jam-song:160/s1"), "another way left");
    let url = resolver.resolve("jam-song:160/s1").unwrap().unwrap();
    assert!(!url.contains("u=gus") && url.contains("/share/"), "refused, the share's: {url}");
    relay.close();
}

/// A guest reads covers from the host's server where it can: with its own account there, or a queued song's
/// from the share. The host's device sends, through the jam's room, only those it can get neither way.
#[test]
fn a_guest_reads_covers_from_the_server_before_it_asks_the_host() {
    let relay = Relay::new();
    relay.navidrome.store(true, Ordering::Relaxed);
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    // Guests are told the address outside first, which this one can't reach.
    host.client.set_profile(NetProfile { url: SERVER.into(), alt_url: "https://music.example/navi/rest/".into(), ..Default::default() });
    host.playing(&["s1"], 0);
    host.core.session.register(vec![Song { id: "s1".into(), title: "S1".into(), duration: 200, album_id: Some("1".into()), cover_art: Some("al-1".into()), ..Default::default() }]);
    let guest = Device::guest(&relay, opened(&host), "Gus");
    guest.until("the share's cover", |r| r.jam_view()?.queue.filter(|_| relay.asked_for("getAlbumInfo2") > 0));
    relay.sim.pass(Duration::from_secs(2));
    let cover = |id: &str| guest.sim.run("a cover", guest.client.jam_cover(&guest.core.cover_address(id.into(), 300).unwrap()));

    assert_eq!(cover("al-1").unwrap(), b"\xff\xd8\xffpublic", "no account: the share's");
    assert_eq!(relay.asked_for("getCoverArt"), 0, "the host was not asked");
    assert_eq!(cover("al-2").unwrap(), b"\xff\xd8\xffhost", "the share has only the queue's: the host's");

    let own = profile_of(&ServerConfig { user: "gus".into(), password: "own".into(), ..ann() });
    guest.core.session.settings.change(|p| StoredPrefs { servers: vec![own.clone()], ..p.clone() });
    assert_eq!(cover("al-1").unwrap(), b"\xff\xd8\xffown", "its own account's first");
    assert_eq!(cover("al-2").unwrap(), b"\xff\xd8\xffhost", "not for its account: the host's");
    relay.close();
}

#[test]
fn an_accountless_guest_browses_a_stock_server_through_the_host() {
    use nori_core::cache_policy::{Page, Read};
    let relay = Relay::new();
    let host = Device::account(&relay, DeviceKind::Phone, "Host");
    host.playing(&["s1"], 0);
    let guest = Device::guest(&relay, opened(&host), "Gus");
    guest.until("admission", |r| r.jam_view()?.queue);
    *relay.doors_refuse.lock() = Some(Duration::ZERO);
    let read = |r| guest.sim.run("guest page", guest.client.read_now(r)).unwrap();
    let Page::Found { v } = read(Read::Search { query: "large".into(), songs: 100, albums: 0, artists: 0 }) else { panic!("no results") };
    assert_eq!(v.songs.len(), 100);
    assert_eq!(guest.core.rules().sections, nori_core::browse::profile_rules(true).sections);
    let art = guest.core.cover_address("art & 1".into(), 300).unwrap();
    assert!(art.starts_with("nori-jam://") && !art.contains(SERVER));
    assert_eq!(guest.sim.run("thumbnail", guest.client.jam_cover(&art)).unwrap(), b"\xff\xd8\xfftest");
    assert!(guest.sim.run("foreign cover", guest.client.jam_cover("nori-jam://other/YXJ0")).is_none());
    assert_eq!(relay.asked_for("getCoverArt"), 1);
    assert_eq!(v.songs[99].title, "音".repeat(300));
    assert!(v.songs.iter().all(|s| !s.starred && s.play_count == 0 && s.user_rating == 0 && s.path.is_none() && s.cover_art.is_none()));
    let Page::Genres { v } = read(Read::GenreList) else { panic!("no genres") };
    assert_eq!(v[0].name, "Ambient");
    let Page::LyricsPage { v } = read(Read::LyricsBySong { song_id: "guest-lyrics".into() }) else { panic!("no lyrics") };
    assert_eq!(v.lines[0].start_ms, 1500);
    assert_eq!(relay.asked_for("stream"), 0);
    relay.close();
}
