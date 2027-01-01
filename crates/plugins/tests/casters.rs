//! nori's own casters against devices of the tests' own: a DLNA renderer (SSDP and SOAP over HTTP on
//! loopback) and a Chromecast (CASTV2 over TLS, its messages written here apart from the host's code).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use nori_model::{ItemKey, Song};
use nori_net::transport::{Exchange, FailureKind, HttpHeader, HttpMethod, Network, Transport, TransportError, TransportResponse};
use nori_plugins::wit::types as t;
use nori_plugins::{Card, Cast, CastButton, CastKind, CastLook, Control, Found, Hook, ItemKind, Library, Media, Moment, Plugins, Profile, Repeat, ResolvedStream, Service, Side, TxtEntry, Value};
use nori_testdir::STUCK;
use serde_json::{json, Value as Json};

/// Waits until `done`, which a thread of the host's makes true.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + STUCK;
    while !done() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// What the host asked of the client.
#[derive(Default)]
struct Session {
    stored: Mutex<HashMap<String, Value>>,
    notices: Mutex<Vec<(String, String, Vec<String>)>>,
    casts: Mutex<Vec<Option<Cast>>>,
    controls: Mutex<Vec<Control>>,
    browsed: Mutex<Vec<(String, bool)>>,
}

impl Session {
    fn cast(&self) -> Option<Cast> {
        self.casts.lock().unwrap().last().cloned().flatten()
    }
}

impl Side for Session {
    fn stored(&self, key: &str) -> Option<Value> {
        self.stored.lock().unwrap().get(key).cloned()
    }
    fn effective(&self, _: &str) -> Option<Value> {
        None
    }
    fn laid(&self, _: &str) {}
    fn status(&self, _: &str, _: &str, _: &str, _: &[String]) {}
    fn shown(&self, _: &str, _: &str, _: bool, _: bool) {}
    fn notice(&self, id: &str, _: bool, words: &str, args: &[String]) {
        self.notices.lock().unwrap().push((id.into(), words.into(), args.to_vec()));
    }
    fn browse(&self, kind: &str, on: bool) {
        self.browsed.lock().unwrap().push((kind.into(), on));
    }
    fn cast(&self, cast: Option<&Cast>) {
        self.casts.lock().unwrap().push(cast.cloned());
    }
    fn control(&self, c: Control) {
        self.controls.lock().unwrap().push(c);
    }
}

/// HTTP/1.1 over a socket of its own, as a platform's client sends it: what the casters' requests to
/// a device go through.
struct Http;

#[async_trait::async_trait]
impl Transport for Http {
    async fn get(&self, url: String, timeout_ms: u32) -> Result<TransportResponse, TransportError> {
        self.send(Exchange { url, timeout_ms, ..Default::default() }).await
    }
    async fn send(&self, e: Exchange) -> Result<TransportResponse, TransportError> {
        let rest = e.url.strip_prefix("http://").unwrap();
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let mut c = TcpStream::connect(authority).map_err(|e| TransportError::Failed { kind: FailureKind::Connect, detail: Some(e.to_string()) })?;
        let body = e.body.unwrap_or_default();
        let method = match e.method {
            Some(HttpMethod::Post) => "POST",
            _ => "GET",
        };
        let headers: String = e.headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
        // In one piece, as an HTTP client sends it: some renderers' servers stall on a head in fragments.
        let head = format!("{method} {} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n", if path.is_empty() { "/" } else { path }, body.len());
        c.write_all(&[head.as_bytes(), &body].concat()).unwrap();
        let mut answer = Vec::new();
        c.read_to_end(&mut answer).map_err(|e| TransportError::Failed { kind: FailureKind::Connect, detail: Some(e.to_string()) })?;
        let split = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&answer[..split]).into_owned();
        let status = head[9..12].parse().unwrap();
        let headers = head.lines().skip(1).filter_map(|l| l.split_once(':')).map(|(k, v)| HttpHeader { name: k.trim().to_ascii_lowercase(), value: v.trim().into() }).collect();
        Ok(TransportResponse { status, headers, body: answer[split + 4..].to_vec() })
    }
    fn address_changed(&self) {}
    fn network(&self) -> Network {
        Network::Unmetered
    }
}

fn song(id: &str) -> Song {
    Song { id: id.into(), cover_art: Some(format!("art-{id}")), title: id.to_uppercase(), artist: "Ada".into(), album: "Blue".into(), duration: 180, content_type: "audio/flac".into(), ..Default::default() }
}

/// A profile whose queue is songs a and b, with URLs another device on the LAN fetches.
struct Shelf;

impl Library for Shelf {
    fn profile(&self) -> Option<Profile> {
        None
    }
    fn server_urls(&self) -> Vec<String> {
        Vec::new()
    }
    fn queue(&self, start: u32, count: u32) -> Vec<Song> {
        ["a", "b"].iter().skip(start as usize).take(count as usize).map(|i| song(i)).collect()
    }
    fn queue_length(&self) -> u32 {
        2
    }
    fn queue_rev(&self) -> u64 {
        1
    }
    fn shuffle(&self) -> bool {
        false
    }
    fn repeat(&self) -> Repeat {
        Repeat::Off
    }
    fn songs(&self, ids: &[String]) -> Result<Vec<Song>, t::Error> {
        Ok(ids.iter().map(|i| song(i)).collect())
    }
    fn queued(&self, key: &ItemKey) -> Option<Song> {
        Some(song(&key.id))
    }
    fn search(&self, _: &str, _: u32) -> Result<Vec<Found>, t::Error> {
        Ok(Vec::new())
    }
    fn lookup(&self, _: ItemKind, id: &str) -> Result<Found, t::Error> {
        Ok(Found::Song(Box::new(song(id))))
    }
    fn songs_of(&self, _: ItemKind, _: &str) -> Result<Vec<Song>, t::Error> {
        Ok(Vec::new())
    }
    fn star(&self, _: ItemKind, _: &str, _: bool) -> Result<(), t::Error> {
        Ok(())
    }
    fn add_to_playlist(&self, _: &str, _: &[String]) -> Result<(), t::Error> {
        Ok(())
    }
    fn subsonic(&self, _: &str, _: &[(String, String)], _: Option<&str>) -> Result<Vec<u8>, t::Error> {
        Ok(Vec::new())
    }
    fn synced_lyrics(&self, _: &Song) -> Option<Vec<(u32, String)>> {
        None
    }
}

/// The profile's server: one on the LAN no test reaches, unless a test's own server is set. A song
/// with a file on this device (`files`) or a resolved stream (`resolved`) has no fixed stream URL,
/// matching a local profile or a provider plugin (such as YouTube Music).
struct Urls {
    base: Mutex<String>,
    files: Mutex<HashMap<String, Vec<u8>>>,
    resolved: Mutex<HashMap<String, ResolvedStream>>,
    refreshed: Mutex<HashMap<String, ResolvedStream>>,
    refusals: Mutex<Vec<String>>,
    covers: Mutex<HashMap<String, String>>,
}

impl Urls {
    fn new(base: &str) -> Self {
        Self { base: Mutex::new(base.into()), files: Mutex::default(), resolved: Mutex::default(), refreshed: Mutex::default(), refusals: Mutex::default(), covers: Mutex::default() }
    }
}

impl Media for Urls {
    fn stream_url(&self, id: &str) -> Option<String> {
        if self.files.lock().unwrap().contains_key(id) || self.resolved.lock().unwrap().contains_key(id) {
            return None;
        }
        Some(format!("{}/rest/stream?id={id}", self.base.lock().unwrap()))
    }
    fn file(&self, id: &str) -> Option<Box<dyn nori_plugins::SongBytes>> {
        let bytes = self.files.lock().unwrap().get(id)?.clone();
        Some(Box::new(std::io::Cursor::new(bytes)))
    }
    fn has_resolved_stream(&self, id: &str) -> bool {
        self.resolved.lock().unwrap().contains_key(id)
    }
    fn resolve_stream(&self, id: &str) -> Option<ResolvedStream> {
        self.resolved.lock().unwrap().get(id).cloned()
    }
    fn stream_refused(&self, id: &str) {
        self.refusals.lock().unwrap().push(id.to_string());
        if let Some(next) = self.refreshed.lock().unwrap().remove(id) {
            self.resolved.lock().unwrap().insert(id.to_string(), next);
        }
    }
    fn cover_url(&self, id: &str, _: u32) -> Option<String> {
        if let Some(url) = self.covers.lock().unwrap().get(id) {
            return Some(url.clone());
        }
        Some(format!("http://192.168.77.1:4533/rest/getCoverArt?id={id}"))
    }
}

/// Where the music played, each time it moved: "sink", "here", "elsewhere" or "back".
type Played = Arc<Mutex<Vec<String>>>;

struct Rig {
    _dir: nori_testdir::TempDir,
    plugins: Arc<Plugins>,
    session: Arc<Session>,
    played: Played,
    media: Arc<Urls>,
    /// The sink nori's sound plays into while it casts it, as the engine would.
    sink: Arc<Mutex<Option<Arc<nori_plugins::Sink>>>>,
    /// Where DLNA searches go unless a test's renderer listens: nowhere on the real network.
    _no_renderer: UdpSocket,
}

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = nori_testdir::TempDir::new(name);
        let session = Arc::new(Session::default());
        let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
        plugins.set_transport(Some(Arc::new(Http)));
        plugins.set_library(Some(Arc::new(Shelf)));
        let media = Arc::new(Urls::new("http://192.168.77.1:4533"));
        plugins.set_media(Arc::downgrade(&media) as std::sync::Weak<dyn Media>);
        plugins.use_tasks(Arc::new(nori_tasks::Native::simulated("casters-clock", 0).unwrap()));
        let played: Played = Arc::default();
        let to = played.clone();
        let sink: Arc<Mutex<Option<Arc<nori_plugins::Sink>>>> = Arc::default();
        let into = sink.clone();
        plugins.set_cards(Box::new(move |c| {
            if let Card::Sink(s) = &c {
                *into.lock().unwrap() = Some(s.clone());
            }
            to.lock().unwrap().push(
                match c {
                    Card::Sink(_) => "sink",
                    Card::Here => "here",
                    Card::Elsewhere { .. } => "elsewhere",
                    Card::Back => "back",
                }
                .into(),
            )
        }));
        let no_renderer = UdpSocket::bind("127.0.0.1:0").unwrap();
        nori_plugins::testing::dlna_search_at(&plugins, no_renderer.local_addr().unwrap());
        Rig { _dir: dir, plugins, session, played, media, sink, _no_renderer: no_renderer }
    }

    fn set(&self, key: &str, on: bool) {
        self.session.stored.lock().unwrap().insert(key.into(), Value::Switch(on));
    }

    fn played(&self) -> Option<String> {
        self.played.lock().unwrap().last().cloned()
    }

    /// The player now plays (or not) queue song `index`.
    fn moment(&self, index: u32, playing: bool) {
        self.moment_at(index, playing, 0);
    }

    fn moment_at(&self, index: u32, playing: bool, position_ms: u64) {
        let song = ItemKey { source: None, id: ["a", "b"][index as usize].into() };
        self.plugins.played(Moment { playing, index: Some(index), song: Some(song), position_ms, output: "Speaker".into() });
    }
}

/// A song server as Navidrome's API is: GET with ranges, HEAD refused (405). Each song is `SONG` bytes.
const SONG: usize = 700_000;

fn song_bytes() -> Vec<u8> {
    (0..SONG).map(|i| (i % 251) as u8).collect()
}

fn navidrome() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        let song = song_bytes();
        for conn in l.incoming() {
            let Ok(mut c) = conn else { continue };
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let mut range = None;
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                if h.trim().is_empty() {
                    break;
                }
                if let Some(v) = h.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("range")).map(|(_, v)| v.trim().to_string()) {
                    range = Some(v);
                }
            }
            if line.starts_with("HEAD") {
                let _ = write!(c, "HTTP/1.1 405 Method Not Allowed\r\nAllow: GET, POST\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }
            let (from, to) = range
                .and_then(|r| r.strip_prefix("bytes=").map(str::to_string))
                .and_then(|r| r.split_once('-').map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().map_or(SONG - 1, |b| b.min(SONG - 1)))))
                .unwrap_or((0, SONG - 1));
            let _ = write!(c, "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/mpeg\r\nContent-Range: bytes {from}-{to}/{SONG}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", to - from + 1);
            let _ = c.write_all(&song[from..=to]);
        }
    });
    at
}

/// A device asking `method` at `url` with `headers`, its connection open: what nori sends comes on it.
fn open_with(url: &str, method: &str, headers: &[(&str, &str)]) -> std::io::Result<TcpStream> {
    let rest = url.strip_prefix("http://").unwrap();
    let (authority, path) = rest.split_at(rest.find('/').unwrap());
    let mut c = TcpStream::connect(authority)?;
    c.set_read_timeout(Some(STUCK))?;
    let headers: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
    write!(c, "{method} {path} HTTP/1.1\r\nHost: {authority}\r\n{headers}\r\n")?;
    Ok(c)
}

/// [`fetch_with`]; None when nori ends the connection without an answer, as it does to a device still
/// asking for a song it lets go, or takes no connection.
fn try_fetch(url: &str, method: &str, headers: &[(&str, &str)]) -> Option<(String, Vec<u8>)> {
    let mut answer = Vec::new();
    open_with(url, method, headers).ok()?.read_to_end(&mut answer).ok()?;
    let split = answer.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    Some((String::from_utf8_lossy(&answer[..split]).into_owned(), answer[split..].to_vec()))
}

/// What a device gets asking `method` at `url` with `headers`, until nori ends it: the head and body.
fn fetch_with(url: &str, method: &str, headers: &[(&str, &str)]) -> (String, Vec<u8>) {
    try_fetch(url, method, headers).expect("an answer")
}

/// What a device gets asking the door `method` at `url`, with `range`: the head and the body.
fn fetch_at(url: &str, method: &str, range: Option<&str>) -> (String, Vec<u8>) {
    match range {
        Some(r) => fetch_with(url, method, &[("Range", r)]),
        None => fetch_with(url, method, &[]),
    }
}

// A DLNA renderer.

type Resume = Box<dyn FnOnce() -> String + Send>;

/// A renderer that answers searches at a UDP port and SOAP at an HTTP one; what it was asked.
struct Renderer {
    search: std::net::SocketAddr,
    /// What it won't play: nori's endless stream (an Android-based TV), the songs' files, or both.
    refuses: Arc<Mutex<(bool, bool)>>,
    reject: Arc<Mutex<Option<&'static str>>>,
    /// It takes its time as a real TV does ([`SLOW`]).
    slow: Arc<AtomicBool>,
    /// The queued file it advances to on resume, before the next position check.
    next_on_resume: Arc<Mutex<Option<Resume>>>,
    searches: Arc<Mutex<u32>>,
    actions: Arc<Mutex<Vec<(String, String)>>>,
}

/// A slow renderer, as a Sony BRAVIA was recorded: told to play, it says STOPPED for a while yet, then
/// TRANSITIONING as it fetches, then PLAYING. Until it plays it refuses to seek (701), and told of a next
/// song it drops this one. It takes no Play right after a new URI (701).
const SLOW: [Duration; 3] = [Duration::from_millis(200), Duration::from_millis(500), Duration::from_millis(1500)];

const DESCRIPTION: &str = "<?xml version=\"1.0\"?><root xmlns=\"urn:schemas-upnp-org:device-1-0\"><device>\
    <friendlyName>Test renderer</friendlyName><UDN>uuid:test-1</UDN><serviceList>\
    <service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType><controlURL>/avt</controlURL></service>\
    <service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType><controlURL>/rc</controlURL></service>\
    <service><serviceType>urn:schemas-upnp-org:service:ConnectionManager:1</serviceType><controlURL>/cm</controlURL></service>\
    </serviceList></device></root>";

/// What it plays, as a Sony BRAVIA (Android TV) lists it in part: no `audio/wav`, but `audio/x-wav`.
const PLAYS: &str = "http-get:*:audio/mpeg:DLNA.ORG_PN=MP3,http-get:*:audio/x-wav:*,http-get:*:audio/L16;rate=44100;channels=2:DLNA.ORG_PN=LPCM,http-get:*:audio/flac:*";

fn tag<'a>(xml: &'a str, name: &str) -> &'a str {
    let from = xml.find(&format!("<{name}>")).map(|at| at + name.len() + 2).unwrap_or(0);
    xml[from..].split(&format!("</{name}>")).next().unwrap_or_default()
}

impl Renderer {
    fn start() -> Renderer {
        let http = TcpListener::bind("127.0.0.1:0").unwrap();
        let http_port = http.local_addr().unwrap().port();
        let (state, volume) = (Arc::new(Mutex::new("STOPPED".to_string())), Arc::new(Mutex::new(30)));
        let refuses: Arc<Mutex<(bool, bool)>> = Arc::default();
        let reject = Arc::new(Mutex::new(None));
        let rejecting = reject.clone();
        let slow: Arc<AtomicBool> = Arc::default();
        let slowly = slow.clone();
        let next_on_resume = Arc::new(Mutex::new(None::<Resume>));
        let advancing = next_on_resume.clone();
        // When a slow renderer was given its URI, when told to play it, and where in it it plays, ms.
        let (mut given, mut told, mut at) = (Instant::now(), None::<Instant>, 0u64);
        let (refusing, mut uri, mut failed) = (refuses.clone(), String::new(), false);
        let actions: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let heard = actions.clone();
        std::thread::spawn(move || {
            for conn in http.incoming() {
                let Ok(mut c) = conn else { continue };
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut line, mut length, mut action) = (String::new(), 0, String::new());
                r.read_line(&mut line).unwrap();
                let path = line.split(' ').nth(1).unwrap_or_default().to_string();
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    let (k, v) = h.split_once(':').unwrap();
                    match k.to_ascii_lowercase().as_str() {
                        "content-length" => length = v.trim().parse().unwrap(),
                        "soapaction" => action = v.trim().trim_matches('"').rsplit('#').next().unwrap().to_string(),
                        _ => {}
                    }
                }
                let mut body = vec![0; length];
                r.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                let answer = if path == "/desc.xml" {
                    DESCRIPTION.to_string()
                } else {
                    let mut s = state.lock().unwrap();
                    if rejecting.lock().unwrap().take_if(|a| *a == action).is_some() {
                        let fault = "<errorCode>714</errorCode>";
                        let _ = write!(c, "HTTP/1.1 500 Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{fault}", fault.len());
                        continue;
                    }
                    let slowly = slowly.load(Ordering::Relaxed);
                    let since = told.map_or(Duration::ZERO, |t: Instant| t.elapsed());
                    if slowly && *s == "STARTING" && since >= SLOW[2] {
                        *s = "PLAYING".into();
                    }
                    let early = match action.as_str() {
                        "Play" => *s == "STOPPED" && given.elapsed() < SLOW[0],
                        "Seek" => *s != "PLAYING",
                        "SetNextAVTransportURI" if *s == "STARTING" => {
                            (*s, failed) = ("STOPPED".into(), true);
                            false
                        }
                        _ => false,
                    };
                    if slowly && early {
                        let fault = "<errorCode>701</errorCode>";
                        let _ = write!(c, "HTTP/1.1 500 Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{fault}", fault.len());
                        heard.lock().unwrap().push((format!("{action} refused"), body));
                        continue;
                    }
                    let said = match action.as_str() {
                        "SetAVTransportURI" => {
                            uri = tag(&body, "CurrentURI").to_string();
                            (given, at) = (Instant::now(), 0);
                            if slowly {
                                *s = "STOPPED".into();
                            }
                            String::new()
                        }
                        "Play" if slowly && *s == "STOPPED" => {
                            (*s, told, failed) = ("STARTING".into(), Some(Instant::now()), false);
                            String::new()
                        }
                        "Seek" => {
                            let mut t = tag(&body, "Target").split(':').map(|n| n.parse::<u64>().unwrap());
                            at = (t.next().unwrap() * 3600 + t.next().unwrap() * 60 + t.next().unwrap()) * 1000;
                            String::new()
                        }
                        "GetPositionInfo" => format!("<TrackURI>{uri}</TrackURI><RelTime>0:{:02}:{:02}</RelTime>", at / 60_000, at / 1000 % 60),
                        "Play" => {
                            if let Some(next) = advancing.lock().unwrap().take() {
                                (uri, at) = (next(), 0);
                            }
                            let (stream, files) = *refusing.lock().unwrap();
                            // It fetches what it was sent, can't play it and stops, saying it failed.
                            failed = if uri.ends_with("/a/wav") { stream } else { files };
                            *s = if failed { "STOPPED" } else { "PLAYING" }.into();
                            String::new()
                        }
                        "Pause" => {
                            *s = "PAUSED_PLAYBACK".into();
                            String::new()
                        }
                        "Stop" => {
                            *s = "STOPPED".into();
                            String::new()
                        }
                        "GetTransportInfo" => format!("<CurrentTransportState>{}</CurrentTransportState><CurrentTransportStatus>{}</CurrentTransportStatus>", match s.as_str() {
                            "STARTING" if since < SLOW[1] => "STOPPED",
                            "STARTING" => "TRANSITIONING",
                            s => s,
                        }, if failed { "ERROR_OCCURRED" } else { "OK" }),
                        "GetProtocolInfo" => format!("<Source></Source><Sink>{PLAYS}</Sink>"),
                        "GetVolume" => format!("<CurrentVolume>{}</CurrentVolume>", volume.lock().unwrap()),
                        "SetVolume" => {
                            *volume.lock().unwrap() = tag(&body, "DesiredVolume").parse().unwrap();
                            String::new()
                        }
                        _ => String::new(),
                    };
                    heard.lock().unwrap().push((action.clone(), body));
                    format!("<s:Envelope><s:Body><u:{action}Response>{said}</u:{action}Response></s:Body></s:Envelope>")
                };
                let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
            }
        });
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let search = udp.local_addr().unwrap();
        let searches: Arc<Mutex<u32>> = Arc::default();
        let counted = searches.clone();
        std::thread::spawn(move || {
            let mut b = [0; 1024];
            while let Ok((n, from)) = udp.recv_from(&mut b) {
                if String::from_utf8_lossy(&b[..n]).starts_with("M-SEARCH") {
                    *counted.lock().unwrap() += 1;
                    let answer = format!("HTTP/1.1 200 OK\r\nLOCATION: http://127.0.0.1:{http_port}/desc.xml\r\nST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n");
                    let _ = udp.send_to(answer.as_bytes(), from);
                }
            }
        });
        Renderer { search, refuses, reject, slow, next_on_resume, searches, actions }
    }

    /// Whether it was told to play `uri`'s end, as its last SetAVTransportURI.
    fn playing(&self, ends: &str) -> bool {
        self.asked("SetAVTransportURI").is_some_and(|b| tag(&b, "CurrentURI").ends_with(ends))
    }

    /// Whether its last SetAVTransportURI was a song's file, which nori relays.
    fn playing_file(&self) -> bool {
        self.asked("SetAVTransportURI").is_some_and(|b| tag(&b, "CurrentURI").contains("/f/"))
    }

    /// How often it was told `action`.
    fn times(&self, action: &str) -> usize {
        self.actions.lock().unwrap().iter().filter(|(a, _)| a == action).count()
    }

    fn asked(&self, action: &str) -> Option<String> {
        self.actions.lock().unwrap().iter().rev().find(|(a, _)| a == action).map(|(_, b)| b.clone())
    }
}

#[test]
fn a_dlna_renderer_is_found_while_the_list_is_open_and_plays_noris_sound() {
    let rig = Rig::new("casters-dlna");
    rig.set("castOriginal", false);
    let renderer = Renderer::start();
    nori_plugins::testing::dlna_search_at(&rig.plugins, renderer.search);

    // Off, the list neither opens for casting nor looks.
    rig.set("castDevices", false);
    assert!(!rig.plugins.finds_outputs());
    rig.plugins.output_picker(true);
    rig.plugins.output_picker(false);
    rig.set("castDevices", true);
    assert!(rig.plugins.finds_outputs());
    rig.plugins.output_picker(true);
    until("the renderer is offered", || rig.plugins.cast_targets().iter().any(|t| t.plugin == "nori.dlna" && t.name == "Test renderer"));
    assert_eq!(*renderer.searches.lock().unwrap(), 2, "one search, asked twice; none while off");
    assert!(!rig.plugins.hears(Hook::PlaybackStarted), "no cast, so the player isn't followed");

    let target = rig.plugins.cast_targets().into_iter().find(|t| t.plugin == "nori.dlna").unwrap();
    rig.plugins.cast_to(target);
    until("the cast starts", || rig.session.cast().is_some_and(|c| c.volume == Some(30)));
    let cast = rig.session.cast().unwrap();
    assert_eq!((cast.plugin.as_str(), cast.kind, cast.device.as_str()), ("nori.dlna", CastKind::Sink, "Test renderer"));
    assert_eq!(rig.played().as_deref(), Some("sink"));
    let uri = renderer.asked("SetAVTransportURI").unwrap();
    assert!(tag(&uri, "CurrentURI").ends_with("/a/wav"), "{uri}");
    // nori's sound is no one song: the renderer shows nori, with nori's picture as a DLNA thumbnail.
    let item = tag(&uri, "CurrentURIMetaData");
    assert!(item.contains("&lt;dc:title&gt;nori&lt;/dc:title&gt;") && item.contains("dlna:profileID=&quot;JPEG_TN&quot;&gt;http://") && item.contains("/i/nori-160.jpg&lt;"), "{item}");
    // In what the renderer said it plays, by its name, with DLNA's flags (LMS-uPnP's for its stream).
    assert!(renderer.asked("GetProtocolInfo").is_some());
    assert!(item.contains("protocolInfo=&quot;http-get:*:audio/x-wav:DLNA.ORG_OP=00;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=25700000"), "{item}");
    assert!(renderer.asked("Play").is_some());

    // A renderer can fetch the WAV header before the engine has opened its output.
    let stream = tag(&uri, "CurrentURI").to_string();
    let dlna = [("transferMode.dlna.org", "Streaming"), ("getcontentFeatures.dlna.org", "1")];
    let (head, _) = fetch_with(&stream, "HEAD", &dlna);
    assert!(head.contains("Content-Type: audio/x-wav\r\n"), "{head}");
    assert!(head.contains("contentFeatures.dlna.org: DLNA.ORG_OP=00") && head.contains("transferMode.dlna.org: Streaming") && head.contains("Accept-Ranges: bytes"), "{head}");
    let early = open_with(&stream, "GET", &dlna).unwrap();
    let mut reader = BufReader::new(early);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut head).unwrap(), 0);
    }
    assert!(head.contains("Content-Type: audio/x-wav\r\n") && head.contains("Transfer-Encoding: chunked"), "{head}");
    let mut first = [0; 8];
    reader.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"2c\r\nRIFF");
    assert!(rig.plugins.hears(Hook::PlaybackStarted) && rig.plugins.follows(), "casting, the player is followed");

    assert!(rig.plugins.cast_button(CastButton::VolumeUp));
    until("the volume is set", || rig.session.cast().is_some_and(|c| c.volume == Some(35)));
    assert_eq!(tag(&renderer.asked("SetVolume").unwrap(), "DesiredVolume"), "35");
    // By as much as the user set.
    rig.session.stored.lock().unwrap().insert("castVolumeStep".into(), Value::Level(1.0));
    assert!(rig.plugins.cast_button(CastButton::VolumeDown));
    until("the volume moves by the step set", || rig.session.cast().is_some_and(|c| c.volume == Some(34)));

    // nori pauses: the renderer is paused, not left to play out what it holds.
    rig.moment(0, true);
    rig.moment(0, false);
    until("the renderer pauses", || renderer.asked("Pause").is_some());
    *renderer.reject.lock().unwrap() = Some("Play");
    rig.moment(0, true);
    until("the lost stream is opened again", || renderer.actions.lock().unwrap().iter().filter(|(a, _)| a == "SetAVTransportURI").count() == 2);

    assert!(rig.plugins.cast_button(CastButton::Stop));
    until("the cast ends", || rig.session.casts.lock().unwrap().last() == Some(&None));
    assert!(renderer.asked("Stop").is_some());
    assert_eq!(rig.played().as_deref(), Some("here"));
    assert!(!rig.plugins.hears(Hook::PlaybackStarted), "the player isn't followed after");
}

/// Opens the devices list and casts to the test renderer.
fn cast_to_renderer(rig: &Rig, renderer: &Renderer) {
    nori_plugins::testing::dlna_search_at(&rig.plugins, renderer.search);
    rig.plugins.output_picker(true);
    until("the renderer is offered", || rig.plugins.cast_targets().iter().any(|t| t.plugin == "nori.dlna"));
    let target = rig.plugins.cast_targets().into_iter().find(|t| t.plugin == "nori.dlna").unwrap();
    rig.plugins.cast_to(target);
}

/// Files are cast unless the user turned it off: the renderer shows the song, its cover and its length.
/// It fetches the song from nori, which answers what the server's API won't: a Sony BRAVIA asks HEAD
/// before it plays, and Navidrome answers 405.
#[test]
fn a_dlna_renderer_is_sent_the_songs_file_with_its_cover_and_length() {
    let rig = Rig::new("casters-dlna-files");
    *rig.media.base.lock().unwrap() = navidrome();
    rig.moment(0, true);
    let renderer = Renderer::start();
    cast_to_renderer(&rig, &renderer);
    until("the cast starts", || rig.session.cast().is_some_and(|c| c.kind == CastKind::Target));
    let uri = renderer.asked("SetAVTransportURI").unwrap();
    let song = tag(&uri, "CurrentURI").to_string();
    assert!(song.contains("/f/"), "the song comes from nori's door: {song}");
    let (head, body) = fetch_with(&song, "HEAD", &[("transferMode.dlna.org", "Streaming"), ("getcontentFeatures.dlna.org", "1")]);
    assert!(head.contains("transferMode.dlna.org: Streaming") && head.contains("contentFeatures.dlna.org: DLNA.ORG_OP=01;"), "{head}");
    assert!(head.starts_with("HTTP/1.1 200") && head.contains(&format!("Content-Length: {SONG}")) && head.contains("Content-Type: audio/mpeg"), "{head}");
    assert!(body.is_empty());
    let (head, body) = fetch_at(&song, "GET", Some("bytes=0-"));
    assert!(head.starts_with("HTTP/1.1 206") && head.contains(&format!("Content-Range: bytes 0-{}/{SONG}", SONG - 1)), "{head}");
    assert!(body == song_bytes(), "the whole song, as the server has it");
    let (_, tail) = fetch_at(&song, "GET", Some(&format!("bytes={}-", SONG - 128)));
    assert!(tail == song_bytes()[SONG - 128..], "its end, where a renderer reads its tags");
    let item = tag(&uri, "CurrentURIMetaData");
    for said in ["&lt;dc:title&gt;A&lt;/dc:title&gt;", "dlna:profileID=&quot;JPEG_TN&quot;&gt;http://192.168.77.1:4533/rest/getCoverArt?id=art-a&lt;", "duration=&quot;0:03:00.000&quot;"] {
        assert!(item.contains(said), "{said} in {item}");
    }
    assert_eq!(rig.played().as_deref(), Some("elsewhere"));

    // A previous queue entry must no longer be reachable, even while the next file is playing.
    rig.moment(1, true);
    until("the previous file is released", || try_fetch(&song, "HEAD", &[]).is_some_and(|(head, _)| head.starts_with("HTTP/1.1 404")));
    let current = tag(&renderer.asked("SetAVTransportURI").unwrap(), "CurrentURI").to_string();
    assert_ne!(current, song);
    assert!(fetch_at(&current, "HEAD", None).0.starts_with("HTTP/1.1 200"));

    // The cast ends: nori no longer serves its songs.
    assert!(rig.plugins.cast_button(CastButton::Stop));
    until("the cast ends", || rig.session.casts.lock().unwrap().last() == Some(&None));
    assert!(try_fetch(&current, "HEAD", &[]).is_none_or(|(head, _)| head.starts_with("HTTP/1.1 404")), "served after its cast");
}

/// A song in a local profile has no server: nori serves its file from this device, as it would serve a
/// server's song.
#[test]
fn a_dlna_renderer_is_sent_a_local_songs_file_from_this_device() {
    let rig = Rig::new("casters-dlna-local");
    let local: Vec<u8> = (0..300_000).map(|i| (i % 241) as u8).collect();
    rig.media.files.lock().unwrap().insert("a".into(), local.clone());
    rig.moment(0, true);
    let renderer = Renderer::start();
    cast_to_renderer(&rig, &renderer);
    until("the cast starts", || rig.session.cast().is_some_and(|c| c.kind == CastKind::Target));
    let song = tag(&renderer.asked("SetAVTransportURI").unwrap(), "CurrentURI").to_string();
    assert!(song.contains("/f/"), "{song}");
    let (head, body) = fetch_at(&song, "HEAD", None);
    assert!(head.starts_with("HTTP/1.1 200") && head.contains("Content-Length: 300000") && head.contains("Content-Type: audio/flac"), "{head}");
    assert!(body.is_empty());
    let (head, body) = fetch_at(&song, "GET", Some("bytes=0-"));
    assert!(head.starts_with("HTTP/1.1 206"), "{head}");
    assert!(body == local, "the file as it is here");
    let (head, tail) = fetch_at(&song, "GET", Some("bytes=-128"));
    assert!(head.starts_with("HTTP/1.1 206") && tail == local[local.len() - 128..], "suffix range: {head}");
    let (head, _) = fetch_at(&song, "GET", Some("bytes=300000-"));
    assert!(head.starts_with("HTTP/1.1 416") && head.contains("Content-Range: bytes */300000"), "{head}");
}

/// A TV that takes seconds to start is waited for: it is sent the song once, told where to go on from only
/// once it plays, and of the next song after that.
#[test]
fn a_slow_renderer_is_given_time_to_start_the_song() {
    let rig = Rig::new("casters-dlna-slow");
    rig.moment_at(0, true, 60_000);
    let renderer = Renderer::start();
    renderer.slow.store(true, Ordering::Relaxed);
    cast_to_renderer(&rig, &renderer);
    until("the cast starts", || rig.session.cast().is_some());
    // nori's output moves to the cast: it stops for a moment and plays on.
    let looked = renderer.times("GetTransportInfo");
    rig.moment_at(0, false, 60_000);
    until("the caster hears the pause", || renderer.times("GetTransportInfo") > looked);
    rig.moment_at(0, true, 60_000);
    until("the renderer is told of the next song", || renderer.times("SetNextAVTransportURI") > 0);
    assert_eq!(renderer.times("SetAVTransportURI"), 1, "the song it was starting was sent again");
    assert_eq!(renderer.times("Seek refused"), 0, "it was told to seek before it played");
    assert_eq!(tag(&renderer.asked("Seek").unwrap(), "Target"), "0:01:00");
    let cast = rig.session.cast().unwrap();
    assert!(cast.kind == CastKind::Target && cast.playing && cast.position_ms >= 60_000, "{cast:?}");

    // This TV also refuses a seek while paused. It must resume at the new position.
    let pauses = renderer.times("Pause");
    rig.moment_at(0, false, 60_000);
    until("the renderer pauses", || renderer.times("Pause") > pauses);
    rig.moment_at(0, false, 90_000);
    until("the paused seek is reported", || rig.session.cast().is_some_and(|c| !c.playing && c.position_ms == 90_000));
    assert_eq!(renderer.times("Seek refused"), 1);
    rig.moment_at(0, true, 90_000);
    until("the renderer plays again", || rig.session.cast().is_some_and(|c| c.playing));
    assert_eq!(renderer.times("SetAVTransportURI"), 1, "the renderer still had the paused song");
    assert_eq!(tag(&renderer.asked("Seek").unwrap(), "Target"), "0:01:30");
    assert!(rig.session.cast().unwrap().position_ms >= 90_000);
    assert!(rig.session.notices.lock().unwrap().is_empty());
}

#[test]
fn a_paused_seek_reopens_the_song_if_the_renderer_already_advanced() {
    check_gapless_seek(false);
}

#[test]
fn a_new_seek_during_resume_still_checks_the_playing_file() {
    check_gapless_seek(true);
}

fn check_gapless_seek(seek_again: bool) {
    let rig = Arc::new(Rig::new("casters-dlna-gapless-seek"));
    rig.moment_at(0, true, 179_800);
    let renderer = Renderer::start();
    cast_to_renderer(&rig, &renderer);
    until("the renderer has song B queued", || renderer.asked("SetNextAVTransportURI").is_some());
    rig.moment_at(0, false, 179_800);
    until("the renderer pauses", || renderer.asked("Pause").is_some());
    renderer.slow.store(true, Ordering::Relaxed);
    rig.moment_at(0, false, 90_000);
    until("the renderer refuses the paused seek", || renderer.times("Seek refused") == 1);
    renderer.slow.store(false, Ordering::Relaxed);

    // The last fraction of A plays out before nori can retry the seek.
    let next = renderer.asked("SetNextAVTransportURI").unwrap();
    let client = rig.clone();
    *renderer.next_on_resume.lock().unwrap() = Some(Box::new(move || {
        // Queue the newer request before Play replies, while the file is still unconfirmed.
        if seek_again {
            client.moment_at(0, true, 120_000);
        }
        tag(&next, "NextURI").to_string()
    }));
    let before = renderer.actions.lock().unwrap().len();
    rig.moment_at(0, true, 90_000);
    until("the seek is retried", || renderer.actions.lock().unwrap()[before..].iter().any(|(a, _)| a == "Seek"));
    let actions = renderer.actions.lock().unwrap();
    let mut sent = actions[before..].iter().filter(|(a, _)| matches!(a.as_str(), "SetAVTransportURI" | "Seek"));
    let (action, load) = sent.next().unwrap();
    assert_eq!(action, "SetAVTransportURI", "sought in song B");
    assert!(load.contains("&lt;dc:title&gt;A&lt;/dc:title&gt;"));
    assert_eq!(tag(&sent.next().unwrap().1, "Target"), if seek_again { "0:02:00" } else { "0:01:30" });
    assert!(!rig.session.controls.lock().unwrap().contains(&Control::Next));
}

/// nori paused while a TV starts the song: the TV can't pause yet, and is paused once it plays.
#[test]
fn a_slow_renderer_paused_as_it_starts_is_paused_once_it_plays() {
    let rig = Rig::new("casters-dlna-slow-pause");
    rig.moment(0, true);
    let renderer = Renderer::start();
    renderer.slow.store(true, Ordering::Relaxed);
    cast_to_renderer(&rig, &renderer);
    until("the cast starts", || rig.session.cast().is_some());
    rig.moment(0, false);
    until("the renderer is paused", || renderer.asked("Pause").is_some());
}

/// A device that never answers for its description hides no other, and holds nothing up.
#[test]
fn a_dead_device_hides_no_renderer() {
    let rig = Rig::new("casters-dlna-dead");
    let renderer = Renderer::start();
    let dead = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_at = dead.local_addr().unwrap();
    // Asked, the dead device answers first; the renderer's own answer comes after.
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    nori_plugins::testing::dlna_search_at(&rig.plugins, udp.local_addr().unwrap());
    let real = renderer.search;
    let responses = std::thread::spawn(move || {
        let mut b = [0; 1024];
        let (n, from) = udp.recv_from(&mut b).unwrap();
        let answer = format!("HTTP/1.1 200 OK\r\nLOCATION: http://{dead_at}/desc.xml\r\n\r\n");
        udp.send_to(answer.as_bytes(), from).unwrap();
        let relay = UdpSocket::bind("127.0.0.1:0").unwrap();
        relay.send_to(&b[..n], real).unwrap();
        let n = relay.recv(&mut b).unwrap();
        udp.send_to(&b[..n], from).unwrap();
    });
    rig.plugins.output_picker(true);
    until("the renderer is offered", || rig.plugins.cast_targets().iter().any(|t| t.name == "Test renderer"));
    // Keep the first device's port open and unanswered until the other one is offered.
    drop(dead);
    responses.join().unwrap();
}

#[test]
fn a_renderer_that_rejects_the_file_during_setup_gets_sound() {
    let rig = Rig::new("casters-dlna-setup");
    rig.moment(0, true);
    let renderer = Renderer::start();
    *renderer.reject.lock().unwrap() = Some("SetAVTransportURI");
    cast_to_renderer(&rig, &renderer);
    until("setup finished", || rig.session.cast().is_some() || !rig.session.notices.lock().unwrap().is_empty());
    assert_eq!(rig.session.cast().map(|c| c.kind), Some(CastKind::Sink));
    assert!(renderer.playing("/a/wav"));
}

/// A Sony BRAVIA (Android TV) fetches nori's endless stream, drops it and stops with ERROR_OCCURRED,
/// but plays a song's file: the cast sends the file instead, even with nori's sound chosen.
#[test]
fn a_renderer_that_refuses_noris_sound_is_sent_the_file() {
    let rig = Rig::new("casters-dlna-refuses-sound");
    rig.set("castOriginal", false);
    rig.moment(0, true);
    let renderer = Renderer::start();
    renderer.refuses.lock().unwrap().0 = true;
    cast_to_renderer(&rig, &renderer);
    until("the stream is sent", || renderer.playing("/a/wav"));
    until("the file is sent instead", || renderer.playing_file());
    until("the cast plays there", || rig.session.cast().is_some_and(|c| c.kind == CastKind::Target && c.playing));
    assert_eq!(rig.played().as_deref(), Some("elsewhere"));
    assert!(rig.session.notices.lock().unwrap().is_empty(), "it plays: nothing failed");
}

/// A renderer that plays neither: the cast ends, and says so, instead of seeming to play.
#[test]
fn a_renderer_that_plays_nothing_it_is_sent_fails_and_says_so() {
    let rig = Rig::new("casters-dlna-refuses-all");
    rig.moment(0, true);
    let renderer = Renderer::start();
    *renderer.refuses.lock().unwrap() = (true, true);
    cast_to_renderer(&rig, &renderer);
    until("the file is sent", || renderer.playing_file());
    until("nori's sound is tried", || renderer.playing("/a/wav"));
    until("the failure is said", || !rig.session.notices.lock().unwrap().is_empty());
    assert_eq!(rig.session.notices.lock().unwrap()[0], ("nori.dlna".into(), "failed".into(), vec!["Test renderer".into()]));
    until("the cast ends", || rig.session.casts.lock().unwrap().last() == Some(&None));
    assert_eq!(rig.played().as_deref(), Some("here"));
}

#[test]
fn a_cast_that_fails_says_so_in_the_clients_words() {
    let rig = Rig::new("casters-failed");
    assert_eq!(rig.plugins.word("nori.dlna".into(), "failed".into(), "pl".into()).as_deref(), Some("Nie udało się odtworzyć na {0}."));
    assert_eq!(rig.plugins.word("nori.chromecast".into(), "failed".into(), "fr".into()).as_deref(), Some("Couldn't play on {0}."));
    // Reserve the port without listening, so another test can't take it.
    let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
    socket.bind(&std::net::SocketAddr::from(([127, 0, 0, 1], 0)).into()).unwrap();
    let gone = socket.local_addr().unwrap().as_socket().unwrap().port();
    rig.plugins.output_picker(true);
    until("mDNS browses", || !rig.session.browsed.lock().unwrap().is_empty());
    rig.plugins.discovered("_googlecast._tcp".into(), Service { name: "Gone".into(), host: "127.0.0.1".into(), port: gone, txt: Vec::new() });
    until("it is offered", || !rig.plugins.cast_targets().is_empty());
    rig.plugins.cast_to(rig.plugins.cast_targets().remove(0));
    until("the failure is said", || !rig.session.notices.lock().unwrap().is_empty());
    assert_eq!(rig.session.notices.lock().unwrap()[0], ("nori.chromecast".into(), "failed".into(), vec!["Gone".into()]));
    assert_eq!(rig.session.cast(), None);
}

// A Chromecast.

const CERT: &[u8] = include_bytes!("data/tls-cert.der");
const KEY: &[u8] = include_bytes!("data/tls-key.der");

fn varint(out: &mut Vec<u8>, mut v: usize) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// A CastMessage as Google's protobuf writes it, its length first.
fn cast_message(source: &str, destination: &str, namespace: &str, payload: &Json) -> Vec<u8> {
    let mut body = vec![0x08, 0];
    for (field, text) in [(2u8, source.to_string()), (3, destination.to_string()), (4, namespace.to_string())] {
        body.push(field << 3 | 2);
        varint(&mut body, text.len());
        body.extend(text.as_bytes());
    }
    body.extend([0x28, 0, 0x32]);
    let payload = payload.to_string();
    varint(&mut body, payload.len());
    body.extend(payload.as_bytes());
    [(body.len() as u32).to_be_bytes().to_vec(), body].concat()
}

/// A message's destination, namespace and payload.
fn read_message(r: &mut impl Read) -> std::io::Result<(String, String, Json)> {
    let mut len = [0; 4];
    r.read_exact(&mut len)?;
    let mut body = vec![0; u32::from_be_bytes(len) as usize];
    r.read_exact(&mut body)?;
    let (mut at, mut texts) = (0, HashMap::new());
    while at < body.len() {
        let key = body[at];
        at += 1;
        if key & 7 == 0 {
            at += 1;
            continue;
        }
        let (mut n, mut shift) = (0usize, 0);
        loop {
            let b = body[at];
            at += 1;
            n |= ((b & 0x7f) as usize) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                break;
            }
        }
        texts.insert(key >> 3, String::from_utf8(body[at..at + n].to_vec()).unwrap());
        at += n;
    }
    Ok((texts.remove(&3).unwrap(), texts.remove(&4).unwrap(), serde_json::from_str(&texts[&6]).unwrap()))
}

const RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
const MEDIA: &str = "urn:x-cast:com.google.cast.media";
const HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";

/// What a device heard, each namespace and payload, told as it comes.
type Heard = Arc<(Mutex<Vec<(String, Json)>>, Condvar)>;

/// A Chromecast at a port of its own: what it heard (namespace and payload), and what it is told to
/// say next on the connection it holds.
struct Chromecast {
    port: u16,
    heard: Heard,
    /// It let go of what it held while paused: told to play on, it is idle.
    resume_error: Arc<Mutex<Option<Json>>>,
    /// Refuse the next non-WAV LOAD with LOAD_FAILED followed by an unsolicited IDLE/ERROR.
    fail_file_load: Arc<AtomicBool>,
    /// Emit an unsolicited empty MEDIA_STATUS (`status: []`, `requestId: 0`) before that IDLE/ERROR.
    empty_status_before_stale_error: Arc<AtomicBool>,
    /// Refuse the next non-WAV LOAD using only an unsolicited IDLE/ERROR (requestId 0, no LOAD_FAILED).
    fail_file_unsolicited_only: Arc<AtomicBool>,
    /// Refuse the next WAV LOAD using only an unsolicited IDLE/ERROR (requestId 0, no LOAD_FAILED).
    fail_sound_unsolicited_only: Arc<AtomicBool>,
    /// Emit an unsolicited empty MEDIA_STATUS (`status: []`, `requestId: 0`) after that IDLE/ERROR.
    empty_status_after_sound_error: Arc<AtomicBool>,
    /// Delay answering the next WAV LOAD until the sender probes with GET_STATUS.
    slow_sound_load: Arc<AtomicBool>,
    say: std::sync::mpsc::Sender<Option<(String, Json)>>,
}

impl Chromecast {
    fn start() -> Chromecast {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(CERT.to_vec())], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(KEY.to_vec())))
            .unwrap();
        let heard: Heard = Arc::default();
        let (say, said) = std::sync::mpsc::channel::<Option<(String, Json)>>();
        let noted = heard.clone();
        let resume_error: Arc<Mutex<Option<Json>>> = Arc::default();
        let gone_when_paused = resume_error.clone();
        let fail_file_load: Arc<AtomicBool> = Arc::default();
        let failing_file = fail_file_load.clone();
        let empty_status_before_stale_error: Arc<AtomicBool> = Arc::default();
        let empty_before_stale = empty_status_before_stale_error.clone();
        let fail_file_unsolicited_only: Arc<AtomicBool> = Arc::default();
        let failing_unsolicited = fail_file_unsolicited_only.clone();
        let fail_sound_unsolicited_only: Arc<AtomicBool> = Arc::default();
        let failing_sound_unsolicited = fail_sound_unsolicited_only.clone();
        let empty_status_after_sound_error: Arc<AtomicBool> = Arc::default();
        let empty_after_sound = empty_status_after_sound_error.clone();
        let slow_sound_load: Arc<AtomicBool> = Arc::default();
        let slowing_sound = slow_sound_load.clone();
        std::thread::spawn(move || {
            let (sock, _) = l.accept().unwrap();
            sock.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
            let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(Arc::new(config)).unwrap(), sock);
            let app = json!({ "appId": "CC1AD845", "sessionId": "s1", "transportId": "t1" });
            let mut volume = 0.4;
            let mut media_status = json!([]);
            let status = |apps: Json, volume: f64| json!({ "type": "RECEIVER_STATUS", "status": { "applications": apps, "volume": { "level": volume, "muted": false } } });
            loop {
                match said.try_recv() {
                    Ok(Some((namespace, payload))) => {
                        let from = if namespace == MEDIA { "t1" } else { "receiver-0" };
                        tls.write_all(&cast_message(from, "sender-0", &namespace, &payload)).unwrap();
                    }
                    // Turned off: the connection closes.
                    Ok(None) => return,
                    Err(_) => {}
                }
                let (to, namespace, payload) = match read_message(&mut tls) {
                    Ok(m) => m,
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
                    Err(_) => return,
                };
                let mut trailing: Vec<(&str, Json)> = Vec::new();
                let answer = match (namespace.as_str(), payload["type"].as_str().unwrap()) {
                    (RECEIVER, "LAUNCH") => Some((RECEIVER, status(json!([app]), volume))),
                    (RECEIVER, "SET_VOLUME") => {
                        volume = payload["volume"]["level"].as_f64().unwrap();
                        Some((RECEIVER, status(json!([app]), volume)))
                    }
                    (RECEIVER, "STOP") => Some((RECEIVER, status(json!([]), volume))),
                    (MEDIA, "LOAD") => {
                        assert_eq!(to, "t1", "media goes to the app");
                        let is_wav = payload["media"]["contentType"] == "audio/wav";
                        if !is_wav && failing_file.swap(false, Ordering::AcqRel) {
                            // Real Cast receivers often emit an unsolicited IDLE/ERROR (requestId 0)
                            // right after LOAD_FAILED, which can race with the fallback LOAD.
                            if empty_before_stale.swap(false, Ordering::AcqRel) {
                                trailing.push((MEDIA, json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [] })));
                            }
                            trailing.push((MEDIA, json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [{ "mediaSessionId": 7, "playerState": "IDLE", "idleReason": "ERROR" }] })));
                            Some((MEDIA, json!({ "type": "LOAD_FAILED", "itemId": 1 })))
                        } else if !is_wav && failing_unsolicited.swap(false, Ordering::AcqRel) {
                            trailing.push((MEDIA, json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [{ "mediaSessionId": 7, "playerState": "IDLE", "idleReason": "ERROR" }] })));
                            None
                        } else if is_wav && failing_sound_unsolicited.swap(false, Ordering::AcqRel) {
                            media_status = json!([]);
                            trailing.push((MEDIA, json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [{ "mediaSessionId": 7, "playerState": "IDLE", "idleReason": "ERROR" }] })));
                            if empty_after_sound.swap(false, Ordering::AcqRel) {
                                trailing.push((MEDIA, json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [] })));
                            }
                            None
                        } else if is_wav && slowing_sound.swap(false, Ordering::AcqRel) {
                            media_status = json!([{ "mediaSessionId": 7, "playerState": "BUFFERING" }]);
                            None
                        } else {
                            let state = if payload["autoplay"] == true { "PLAYING" } else { "PAUSED" };
                            media_status = json!([{ "mediaSessionId": 7, "playerState": state, "currentTime": payload["currentTime"] }]);
                            Some((MEDIA, json!({ "type": "MEDIA_STATUS", "status": media_status })))
                        }
                    }
                    (MEDIA, "GET_STATUS") => Some((MEDIA, json!({ "type": "MEDIA_STATUS", "status": media_status }))),
                    (MEDIA, "PLAY") if gone_when_paused.lock().unwrap().is_some() => {
                        Some((MEDIA, gone_when_paused.lock().unwrap().take().unwrap()))
                    }
                    (MEDIA, kind @ ("PAUSE" | "PLAY")) => {
                        let state = if kind == "PLAY" { "PLAYING" } else { "PAUSED" };
                        Some((MEDIA, json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 7, "playerState": state }] })))
                    }
                    (HEARTBEAT, "PING") => Some((HEARTBEAT, json!({ "type": "PONG" }))),
                    _ => None,
                };
                if let Some((namespace, mut answer)) = answer {
                    // A status answering a request says which, as a device's does.
                    if namespace == MEDIA {
                        answer["requestId"] = payload["requestId"].clone();
                    }
                    let payload = answer;
                    let from = if namespace == MEDIA { "t1" } else { "receiver-0" };
                    tls.write_all(&cast_message(from, "sender-0", namespace, &payload)).unwrap();
                }
                for (namespace, payload) in trailing {
                    let from = if namespace == MEDIA { "t1" } else { "receiver-0" };
                    tls.write_all(&cast_message(from, "sender-0", namespace, &payload)).unwrap();
                }
                let (h, told) = &*noted;
                h.lock().unwrap().push((namespace, payload));
                told.notify_all();
            }
        });
        Chromecast { port, heard, resume_error, fail_file_load, empty_status_before_stale_error, fail_file_unsolicited_only, fail_sound_unsolicited_only, empty_status_after_sound_error, slow_sound_load, say }
    }

    /// Waits for a message of `kind`, the `n`th (from 1); its payload.
    fn heard(&self, kind: &str, n: usize) -> Json {
        let (h, told) = &*self.heard;
        let of = |h: &Vec<(String, Json)>| h.iter().filter(|(_, p)| p["type"] == kind).nth(n - 1).map(|(_, p)| p.clone());
        let (h, _) = told.wait_timeout_while(h.lock().unwrap(), STUCK, |h| of(h).is_none()).unwrap();
        of(&h).unwrap_or_else(|| panic!("never heard {kind} #{n}, only {:?}", h.iter().map(|(_, p)| p["type"].as_str().unwrap_or_default().to_string()).collect::<Vec<_>>()))
    }

    fn service(&self) -> Service {
        Service { name: "Chromecast-1".into(), host: "127.0.0.1".into(), port: self.port, txt: [("id", "cc1"), ("fn", "Test TV"), ("ca", "5")].map(|(k, v)| TxtEntry { key: k.into(), value: v.into() }).to_vec() }
    }
}

/// The devices list opens, mDNS finds the Chromecast, and it is picked.
fn cast_to(rig: &Rig, device: &Chromecast) {
    rig.plugins.output_picker(true);
    until("mDNS browses", || rig.session.browsed.lock().unwrap().last() == Some(&("_googlecast._tcp".to_string(), true)));
    rig.plugins.discovered("_googlecast._tcp".into(), device.service());
    until("the TV is offered", || rig.plugins.cast_targets().iter().any(|t| t.plugin == "nori.chromecast" && t.name == "Test TV" && t.look == CastLook::Tv));
    let target = rig.plugins.cast_targets().into_iter().find(|t| t.plugin == "nori.chromecast").unwrap();
    rig.plugins.output_picker(false);
    until("mDNS stops", || rig.session.browsed.lock().unwrap().last() == Some(&("_googlecast._tcp".to_string(), false)));
    rig.plugins.cast_to(target);
}

#[test]
fn a_chromecast_plays_noris_sound_in_googles_receiver() {
    let rig = Rig::new("casters-chromecast-sound");
    rig.set("castOriginal", false);
    let device = Chromecast::start();
    cast_to(&rig, &device);
    assert_eq!(device.heard("LAUNCH", 1)["appId"], "CC1AD845");
    let load = device.heard("LOAD", 1);
    assert!(load["media"]["contentId"].as_str().unwrap().ends_with("/a/wav"), "{load}");
    // Buffered, not live: a receiver resumes a live stream at its live edge, loading it anew.
    assert_eq!((load["media"]["streamType"].as_str(), load["media"]["contentType"].as_str()), (Some("BUFFERED"), Some("audio/wav")));
    // nori's sound is no one song: the receiver shows nori, with nori's picture from the door.
    assert_eq!(load["media"]["metadata"]["title"], "nori");
    let picture = load["media"]["metadata"]["images"][0]["url"].as_str().unwrap().to_string();
    let (head, body) = fetch_at(&picture, "GET", None);
    assert!(head.starts_with("HTTP/1.1 200") && head.contains("Content-Type: image/jpeg") && body.starts_with(&[0xFF, 0xD8]), "{picture}: {head}");
    until("the cast starts with the device's volume", || rig.session.cast().is_some_and(|c| c.volume == Some(40)));
    let cast = rig.session.cast().unwrap();
    assert_eq!((cast.plugin.as_str(), cast.kind, cast.device.as_str()), ("nori.chromecast", CastKind::Sink, "Test TV"));
    assert_eq!(rig.played().as_deref(), Some("sink"));

    // The device's own pings are answered.
    device.say.send(Some((HEARTBEAT.into(), json!({ "type": "PING" })))).unwrap();
    device.heard("PONG", 1);

    assert!(rig.plugins.cast_volume(70));
    assert_eq!(device.heard("SET_VOLUME", 1)["volume"]["level"], 0.7);
    until("the volume is shown", || rig.session.cast().is_some_and(|c| c.volume == Some(70)));

    // nori pauses, then plays again: the device plays on from what it holds, at once, not loading the
    // stream anew. The device playing already is left as it is.
    rig.moment(0, true);
    rig.moment(0, false);
    assert_eq!(device.heard("PAUSE", 1)["mediaSessionId"], 7);
    rig.moment(0, true);
    assert_eq!(device.heard("PLAY", 1)["mediaSessionId"], 7);
    let loads = || device.heard.0.lock().unwrap().iter().filter(|(_, p)| p["type"] == "LOAD").count();
    assert_eq!(loads(), 1, "played on, not loaded again");

    // A receiver may report a lost session as idle or reject the Play request outright.
    for (n, reply) in [
        (2, json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 7, "playerState": "IDLE", "idleReason": "ERROR" }] })),
        (3, json!({ "type": "INVALID_REQUEST", "reason": "INVALID_MEDIA_SESSION_ID" })),
    ] {
        *device.resume_error.lock().unwrap() = Some(reply);
        rig.moment(0, false);
        device.heard("PAUSE", n);
        rig.moment(0, true);
        device.heard("PLAY", n);
        assert_eq!(device.heard("LOAD", n)["media"]["contentType"], "audio/wav");
        // Make sure the receiver's status for this LOAD arrived before the next pause.
        device.say.send(Some((HEARTBEAT.into(), json!({ "type": "PING" })))).unwrap();
        device.heard("PONG", n);
    }
    assert!(rig.session.notices.lock().unwrap().is_empty(), "a stream let go is no failure");

    assert!(rig.plugins.cast_button(CastButton::Stop));
    assert_eq!(device.heard("STOP", 1)["sessionId"], "s1");
    until("the cast ends", || rig.session.casts.lock().unwrap().last() == Some(&None));
    assert_eq!(rig.played().as_deref(), Some("here"));
}

#[test]
fn a_chromecast_fetches_the_songs_files_and_noris_queue_follows_it() {
    // Files are cast unless the user turned it off.
    let rig = Rig::new("casters-chromecast-files");
    rig.moment(0, true);
    let device = Chromecast::start();
    cast_to(&rig, &device);
    let load = device.heard("LOAD", 1);
    assert_eq!(load["media"]["contentId"], "http://192.168.77.1:4533/rest/stream?id=a");
    assert_eq!((load["media"]["contentType"].as_str(), load["media"]["streamType"].as_str(), load["media"]["duration"].as_u64()), (Some("audio/flac"), Some("BUFFERED"), Some(180)));
    assert_eq!(load["media"]["metadata"]["title"], "A");
    assert_eq!(load["media"]["metadata"]["images"][0]["url"], "http://192.168.77.1:4533/rest/getCoverArt?id=art-a");
    until("the cast starts", || rig.session.cast().is_some_and(|c| c.kind == CastKind::Target && c.playing));
    assert_eq!(rig.played().as_deref(), Some("elsewhere"));

    // The device finished the song: nori moves on, and the device is sent the next.
    let finished = json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 7, "playerState": "IDLE", "idleReason": "FINISHED" }] });
    device.say.send(Some((MEDIA.into(), finished))).unwrap();
    until("nori is told to move on", || rig.session.controls.lock().unwrap().contains(&Control::Next));
    rig.moment(1, true);
    assert_eq!(device.heard("LOAD", 2)["media"]["contentId"], "http://192.168.77.1:4533/rest/stream?id=b");

    // A seek here is the device's, once it said what it plays.
    let playing = json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 8, "playerState": "PLAYING", "currentTime": 5.0 }] });
    device.say.send(Some((MEDIA.into(), playing))).unwrap();
    until("the device's place is nori's", || rig.session.cast().is_some_and(|c| c.position_ms == 5000));
    rig.plugins.played(Moment { playing: true, index: Some(1), song: Some(ItemKey { source: None, id: "b".into() }), position_ms: 60_000, output: "Speaker".into() });
    let seek = device.heard("SEEK", 1);
    assert_eq!((seek["currentTime"].as_f64(), seek["mediaSessionId"].as_i64()), (Some(60.0), Some(8)));

    // The device goes away: the cast ends without telling it, and the music plays on here.
    device.say.send(None).unwrap();
    until("the cast ends", || rig.session.casts.lock().unwrap().last() == Some(&None));
    assert_eq!(rig.played().as_deref(), Some("back"));
}

#[test]
fn a_chromecast_pause_without_a_time_is_not_a_rewind() {
    let rig = Rig::new("casters-chromecast-position");
    rig.moment(0, true);
    let device = Chromecast::start();
    cast_to(&rig, &device);
    device.heard("LOAD", 1);
    let status = |s: Json| device.say.send(Some((MEDIA.into(), json!({ "type": "MEDIA_STATUS", "status": [s] })))).unwrap();
    status(json!({ "mediaSessionId": 7, "playerState": "PLAYING", "currentTime": 5.0 }));
    until("the player reported five seconds", || rig.session.cast().is_some_and(|c| c.position_ms == 5000));

    let (send, received) = std::sync::mpsc::channel();
    rig.plugins.set_cards(Box::new(move |card| {
        if let Card::Elsewhere { playing: Some(false), position_ms } = card {
            send.send(position_ms).unwrap();
        }
    }));
    status(json!({ "mediaSessionId": 7, "playerState": "PAUSED" }));
    assert_eq!(received.recv_timeout(nori_testdir::STUCK).unwrap(), None);
    until("paused at the last known place", || rig.session.cast().is_some_and(|c| !c.playing && c.position_ms == 5000));
    status(json!({ "mediaSessionId": 7, "playerState": "PAUSED", "currentTime": 0.0 }));
    assert_eq!(received.recv_timeout(nori_testdir::STUCK).unwrap(), Some(0));
    device.say.send(None).unwrap();
    until("the cast ends", || rig.session.cast().is_none());
}

/// A provider plugin's song (such as YouTube Music) resolves its stream on demand and has no fixed
/// HTTP `stream_url`: Chromecast relays it through nori's door with its resolved MIME type, full
/// track metadata and cover art instead of dropping into `Feed::Sound` with no metadata.
#[test]
fn a_chromecast_casts_a_provider_plugins_song_with_cover_and_metadata() {
    let rig = Rig::new("casters-chromecast-provider");
    // Record every upstream Range header so we verify the provider's chunk limit is respected.
    let asked_ranges: Arc<Mutex<Vec<(u64, u64)>>> = Arc::default();
    let recorded = asked_ranges.clone();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        let song = song_bytes();
        for conn in l.incoming() {
            let Ok(mut c) = conn else { continue };
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut line = String::new();
            let _ = r.read_line(&mut line);
            let mut range = None;
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                    break;
                }
                if let Some(v) = h.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("range")).map(|(_, v)| v.trim().to_string()) {
                    range = Some(v);
                }
            }
            let (from, to) = range
                .and_then(|r| r.strip_prefix("bytes=").map(str::to_string))
                .and_then(|r| r.split_once('-').map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().map_or(SONG - 1, |b| b.min(SONG - 1)))))
                .unwrap_or((0, SONG - 1));
            recorded.lock().unwrap().push((from as u64, to as u64));
            let _ = write!(c, "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/webm\r\nContent-Range: bytes {from}-{to}/{SONG}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", to - from + 1);
            let _ = c.write_all(&song[from..=to]);
        }
    });
    let yt_cover = "https://lh3.googleusercontent.com/yt-art=w600-h600-l90-rj";
    let part_limit = 32 * 1024;
    rig.media.covers.lock().unwrap().insert("art-a".into(), yt_cover.into());
    rig.media.resolved.lock().unwrap().insert("a".into(), ResolvedStream {
        url: format!("{upstream}/videoplayback?itag=251&mime=audio%2Fwebm"),
        part: Some(part_limit),
        content_type: Some("audio/webm".into()),
    });
    // A provider plugin's song (e.g. YouTube Music) carries no content_type on the Song record.
    struct NoMimeShelf;
    impl Library for NoMimeShelf {
        fn profile(&self) -> Option<Profile> { Shelf.profile() }
        fn server_urls(&self) -> Vec<String> { Shelf.server_urls() }
        fn queue(&self, start: u32, count: u32) -> Vec<Song> {
            Shelf.queue(start, count).into_iter().map(|mut s| { s.content_type.clear(); s }).collect()
        }
        fn queue_length(&self) -> u32 { Shelf.queue_length() }
        fn queue_rev(&self) -> u64 { Shelf.queue_rev() }
        fn shuffle(&self) -> bool { Shelf.shuffle() }
        fn repeat(&self) -> Repeat { Shelf.repeat() }
        fn songs(&self, ids: &[String]) -> Result<Vec<Song>, t::Error> { Shelf.songs(ids) }
        fn queued(&self, key: &ItemKey) -> Option<Song> {
            Shelf.queued(key).map(|mut s| { s.content_type.clear(); s })
        }
        fn search(&self, q: &str, c: u32) -> Result<Vec<Found>, t::Error> { Shelf.search(q, c) }
        fn lookup(&self, k: ItemKind, id: &str) -> Result<Found, t::Error> { Shelf.lookup(k, id) }
        fn songs_of(&self, k: ItemKind, id: &str) -> Result<Vec<Song>, t::Error> { Shelf.songs_of(k, id) }
        fn star(&self, k: ItemKind, id: &str, on: bool) -> Result<(), t::Error> { Shelf.star(k, id, on) }
        fn add_to_playlist(&self, p: &str, ids: &[String]) -> Result<(), t::Error> { Shelf.add_to_playlist(p, ids) }
        fn subsonic(&self, m: &str, p: &[(String, String)], s: Option<&str>) -> Result<Vec<u8>, t::Error> { Shelf.subsonic(m, p, s) }
        fn synced_lyrics(&self, s: &Song) -> Option<Vec<(u32, String)>> { Shelf.synced_lyrics(s) }
    }
    rig.plugins.set_library(Some(Arc::new(NoMimeShelf)));

    // Start with follows() == false (no playback-hook plugins): opening the devices picker flips
    // follows() to true so the client reports the playing song before the first cast starts.
    assert!(!rig.plugins.follows());
    let device = Chromecast::start();
    rig.plugins.output_picker(true);
    assert!(rig.plugins.follows(), "opening the picker lets the client publish the current moment");
    rig.moment(0, true);
    until("mDNS browses", || rig.session.browsed.lock().unwrap().last() == Some(&("_googlecast._tcp".to_string(), true)));
    rig.plugins.discovered("_googlecast._tcp".into(), device.service());
    until("the TV is offered", || rig.plugins.cast_targets().iter().any(|t| t.plugin == "nori.chromecast"));
    let target = rig.plugins.cast_targets().into_iter().find(|t| t.plugin == "nori.chromecast").unwrap();
    rig.plugins.output_picker(false);
    rig.plugins.cast_to(target);

    let load = device.heard("LOAD", 1);
    let content_url = load["media"]["contentId"].as_str().unwrap().to_string();
    assert!(content_url.contains("/f/"), "resolved plugin stream is relayed through nori's door: {content_url}");
    assert_eq!(load["media"]["contentType"], "audio/webm");
    assert_eq!(load["media"]["metadata"]["metadataType"], 3);
    assert_eq!(load["media"]["metadata"]["title"], "A");
    assert_eq!(load["media"]["metadata"]["artist"], "Ada");
    assert_eq!(load["media"]["metadata"]["albumName"], "Blue");
    assert_eq!(load["media"]["metadata"]["images"][0]["url"], yt_cover);
    until("the cast starts as Target", || rig.session.cast().is_some_and(|c| c.kind == CastKind::Target && c.playing));

    // Request 96 KiB (3x part_limit) and verify every upstream chunk respected part_limit.
    let want = 96 * 1024;
    let (head, body) = fetch_at(&content_url, "GET", Some(&format!("bytes=0-{}", want - 1)));
    assert!(head.starts_with("HTTP/1.1 206"), "{head}");
    assert_eq!(body.len(), want);
    assert_eq!(body, song_bytes()[..want]);
    let chunks = asked_ranges.lock().unwrap().clone();
    assert!(chunks.len() >= 3, "expected multiple bounded upstream chunks, got {chunks:?}");
    assert!(chunks.iter().all(|&(from, to)| to - from < part_limit), "exceeded part_limit {part_limit}: {chunks:?}");
}

/// If an upstream provider stream URL expires with HTTP 403 mid-song (as YouTube URLs do), the
/// relay notifies `Media::stream_refused`, resolves a fresh URL, and continues serving bytes.
#[test]
fn a_relayed_provider_stream_recovers_from_http_403_expiry() {
    let rig = Rig::new("casters-chromecast-provider-403");
    let fresh = navidrome();
    let expired = TcpListener::bind("127.0.0.1:0").unwrap();
    let expired_at = format!("http://{}", expired.local_addr().unwrap());
    std::thread::spawn(move || {
        for conn in expired.incoming() {
            let Ok(mut c) = conn else { continue };
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut line = String::new();
            let _ = r.read_line(&mut line);
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                    break;
                }
            }
            let _ = write!(c, "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    rig.media.resolved.lock().unwrap().insert("a".into(), ResolvedStream {
        url: format!("{expired_at}/expired"),
        part: Some(128 * 1024),
        content_type: Some("audio/webm".into()),
    });
    rig.media.refreshed.lock().unwrap().insert("a".into(), ResolvedStream {
        url: format!("{fresh}/refreshed"),
        part: Some(128 * 1024),
        content_type: Some("audio/webm".into()),
    });
    rig.moment(0, true);
    let device = Chromecast::start();
    cast_to(&rig, &device);
    let content_url = device.heard("LOAD", 1)["media"]["contentId"].as_str().unwrap().to_string();

    let (head, body) = fetch_at(&content_url, "GET", Some("bytes=0-1023"));
    assert!(head.starts_with("HTTP/1.1 206"), "{head}");
    assert_eq!(body, song_bytes()[..1024]);
    assert_eq!(*rig.media.refusals.lock().unwrap(), vec!["a".to_string()]);
}

/// An unsolicited IDLE/ERROR emitted by the receiver right after LOAD_FAILED must not be treated
/// as a refusal of the fallback `Feed::Sound` LOAD.
#[test]
fn a_stale_idle_error_after_load_failed_does_not_abort_sound_fallback() {
    let rig = Rig::new("casters-chromecast-stale-idle-error");
    rig.moment(0, true);
    let device = Chromecast::start();
    device.fail_file_load.store(true, Ordering::Release);
    cast_to(&rig, &device);
    assert_eq!(device.heard("LOAD", 1)["media"]["contentType"], "audio/flac");
    assert_eq!(device.heard("LOAD", 2)["media"]["contentType"], "audio/wav");
    // Ensure the client has processed both the trailing IDLE/ERROR and the fallback's PLAYING status.
    device.say.send(Some((HEARTBEAT.into(), json!({ "type": "PING" })))).unwrap();
    device.heard("PONG", 1);
    assert!(rig.session.cast().is_some_and(|c| c.kind == CastKind::Sink && c.playing));
    assert!(rig.session.notices.lock().unwrap().is_empty(), "stale IDLE/ERROR must not fail the cast");
}

/// A receiver that reports an initial LOAD failure solely via an unsolicited IDLE/ERROR (requestId 0,
/// without LOAD_FAILED) must still trigger fallback to `Feed::Sound` instead of hanging.
#[test]
fn an_unsolicited_idle_error_on_initial_load_still_falls_back_to_sound() {
    let rig = Rig::new("casters-chromecast-unsolicited-error");
    rig.moment(0, true);
    let device = Chromecast::start();
    device.fail_file_unsolicited_only.store(true, Ordering::Release);
    cast_to(&rig, &device);
    assert_eq!(device.heard("LOAD", 1)["media"]["contentType"], "audio/flac");
    assert_eq!(device.heard("LOAD", 2)["media"]["contentType"], "audio/wav");
    // Ensure the client has processed the fallback's PLAYING status.
    device.say.send(Some((HEARTBEAT.into(), json!({ "type": "PING" })))).unwrap();
    device.heard("PONG", 1);
    assert!(rig.session.cast().is_some_and(|c| c.kind == CastKind::Sink && c.playing));
    assert!(rig.session.notices.lock().unwrap().is_empty());
}

/// If the fallback `LOAD` itself fails solely via an unsolicited IDLE/ERROR (requestId 0) while the
/// receiver keeps answering heartbeats, the sender probes via `GET_STATUS` and fails the cast once
/// the receiver reports no active media.
#[test]
fn a_fallback_failing_with_unsolicited_idle_error_fails_the_cast() {
    let rig = Rig::new("casters-chromecast-fallback-unsolicited-error");
    rig.moment(0, true);
    let device = Chromecast::start();
    device.fail_file_load.store(true, Ordering::Release);
    device.fail_sound_unsolicited_only.store(true, Ordering::Release);
    cast_to(&rig, &device);
    assert_eq!(device.heard("LOAD", 1)["media"]["contentType"], "audio/flac");
    assert_eq!(device.heard("LOAD", 2)["media"]["contentType"], "audio/wav");
    // Receiver continues answering heartbeats while never confirming the fallback LOAD.
    device.say.send(Some((HEARTBEAT.into(), json!({ "type": "PING" })))).unwrap();
    device.heard("PONG", 1);
    device.heard("GET_STATUS", 1);
    until("the cast fails after GET_STATUS confirms idle", || rig.session.cast().is_none() && !rig.session.notices.lock().unwrap().is_empty());
}

/// If a rejected file LOAD emits a stale unsolicited IDLE/ERROR and the replacement fallback LOAD
/// takes longer than 2s to send its first status, the `GET_STATUS` probe sees the receiver is
/// buffering and keeps the healthy fallback alive.
#[test]
fn a_slow_fallback_survives_a_stale_idle_error_via_get_status_probe() {
    let rig = Rig::new("casters-chromecast-slow-fallback-probe");
    rig.moment(0, true);
    let device = Chromecast::start();
    device.fail_file_load.store(true, Ordering::Release);
    device.slow_sound_load.store(true, Ordering::Release);
    cast_to(&rig, &device);
    assert_eq!(device.heard("LOAD", 1)["media"]["contentType"], "audio/flac");
    assert_eq!(device.heard("LOAD", 2)["media"]["contentType"], "audio/wav");
    // Wait for the 2s probe, then sync via PING/PONG to confirm the receiver's BUFFERING reply kept
    // the cast alive without error.
    device.heard("GET_STATUS", 1);
    device.say.send(Some((HEARTBEAT.into(), json!({ "type": "PING" })))).unwrap();
    device.heard("PONG", 1);
    assert!(rig.session.cast().is_some_and(|c| c.kind == CastKind::Sink && c.playing));
    assert!(rig.session.notices.lock().unwrap().is_empty(), "healthy slow fallback must survive GET_STATUS probe");
}

/// An unsolicited empty MEDIA_STATUS (`status: []`, `requestId: 0`) arriving before a stale
/// IDLE/ERROR must not clear the fallback guard and let the stale error abort the fallback cast.
#[test]
fn an_unsolicited_empty_status_before_stale_idle_error_preserves_fallback_guard() {
    let rig = Rig::new("casters-chromecast-empty-before-stale");
    rig.moment(0, true);
    let device = Chromecast::start();
    device.fail_file_load.store(true, Ordering::Release);
    device.empty_status_before_stale_error.store(true, Ordering::Release);
    cast_to(&rig, &device);
    assert_eq!(device.heard("LOAD", 1)["media"]["contentType"], "audio/flac");
    assert_eq!(device.heard("LOAD", 2)["media"]["contentType"], "audio/wav");
    device.say.send(Some((HEARTBEAT.into(), json!({ "type": "PING" })))).unwrap();
    device.heard("PONG", 1);
    assert!(rig.session.cast().is_some_and(|c| c.kind == CastKind::Sink && c.playing));
    assert!(rig.session.notices.lock().unwrap().is_empty(), "unsolicited empty status must not drop fallback guard");
}

/// An unsolicited empty MEDIA_STATUS (`status: []`, `requestId: 0`) arriving after a fallback's
/// unsolicited IDLE/ERROR must not drop the held error and leave the failed cast hanging.
#[test]
fn an_unsolicited_empty_status_after_fallback_idle_error_still_fails_the_cast() {
    let rig = Rig::new("casters-chromecast-empty-after-fallback-error");
    rig.moment(0, true);
    let device = Chromecast::start();
    device.fail_file_load.store(true, Ordering::Release);
    device.fail_sound_unsolicited_only.store(true, Ordering::Release);
    device.empty_status_after_sound_error.store(true, Ordering::Release);
    cast_to(&rig, &device);
    assert_eq!(device.heard("LOAD", 1)["media"]["contentType"], "audio/flac");
    assert_eq!(device.heard("LOAD", 2)["media"]["contentType"], "audio/wav");
    device.say.send(Some((HEARTBEAT.into(), json!({ "type": "PING" })))).unwrap();
    device.heard("PONG", 1);
    device.heard("GET_STATUS", 1);
    until("the cast fails after GET_STATUS confirms idle", || rig.session.cast().is_none() && !rig.session.notices.lock().unwrap().is_empty());
}

/// nori's sound, or a song's file, cast to a real renderer for a while: whether it takes and keeps
/// playing what nori sends. Not run by CI or by default; for open-source renderers such as
/// gmrender-resurrect and upmpdcli (with mpd), found through `NORI_RENDERER_SEARCH`, an address
/// answering SSDP searches (never the network's group, where real devices answer):
/// `NORI_RENDERER_SEARCH=127.0.0.1:41901 NORI_RENDERER=nori-test-gmr NORI_CAST=sound cargo test -p
/// nori-plugins --features testing --test plugins -- casters::a_real_renderer --ignored --nocapture`.
/// `NORI_CAST=file` casts `NORI_SONG` (a file here) as a server that refuses HEAD serves it.
#[test]
#[ignore]
fn a_real_renderer_plays_what_nori_casts() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let search: std::net::SocketAddr = var("NORI_RENDERER_SEARCH").parse().unwrap();
    let name = var("NORI_RENDERER");
    let files = var("NORI_CAST") == "file";
    let seconds: u64 = std::env::var("NORI_CAST_S").ok().and_then(|s| s.parse().ok()).unwrap_or(20);
    let rig = Rig::new("casters-real-renderer");
    rig.set("castOriginal", files);
    if files {
        let song = std::fs::read(var("NORI_SONG")).unwrap();
        *rig.media.base.lock().unwrap() = serve_song(song);
    }
    rig.moment(0, true);
    nori_plugins::testing::dlna_search_at(&rig.plugins, search);
    rig.plugins.output_picker(true);
    until("the renderer is offered", || rig.plugins.cast_targets().iter().any(|t| t.plugin == "nori.dlna" && t.name == name));
    let target = rig.plugins.cast_targets().into_iter().find(|t| t.plugin == "nori.dlna" && t.name == name).unwrap();
    rig.plugins.cast_to(target);
    let start = Instant::now();
    let mut said = String::new();
    if files {
        while start.elapsed() < Duration::from_secs(seconds) {
            std::thread::sleep(Duration::from_secs(1));
            let now = format!("{:?}", rig.session.cast().map(|c| (c.kind, c.playing, c.position_ms)));
            if now != said {
                println!("{:>5.1}s cast {now}", start.elapsed().as_secs_f64());
                said = now;
            }
        }
    } else {
        // A 440 Hz tone at -20 dB, as the engine pumps nori's sound: the sink's lead at once, then in
        // real time that far ahead (nori_engine::cast).
        let sink = loop {
            if let Some(s) = rig.sink.lock().unwrap().clone() {
                break s;
            }
            assert!(start.elapsed() < STUCK, "no sink");
            std::thread::sleep(Duration::from_millis(10));
        };
        let rate = sink.rate.unwrap();
        sink.open(rate, 2);
        // `NORI_PAUSE=<at>,<for>` (s): nori pauses then, as long, and plays on; the pump stops
        // meanwhile, holding its lead, as the engine's does.
        let mut pause = std::env::var("NORI_PAUSE").ok().and_then(|p| p.split_once(',').map(|(a, b)| (a.parse::<f64>().unwrap(), b.parse::<f64>().unwrap())));
        let (mut frame, block) = (0u64, rate as usize / 100);
        let mut buf = vec![0i16; block * 2];
        let began = Instant::now();
        let mut due = began;
        let mut paused: Option<Instant> = None;
        let mut lead = Duration::from_millis(sink.lead.map_or(500, |l| l.start_ms) as u64);
        while began.elapsed() < Duration::from_secs(seconds) {
            if let Some((at, long)) = pause {
                let t = began.elapsed().as_secs_f64();
                if paused.is_none() && t >= at && t < at + long {
                    rig.moment(0, false);
                    sink.paused_with(due.saturating_duration_since(Instant::now()));
                    paused = Some(Instant::now());
                    println!("{:>5.1}s paused", start.elapsed().as_secs_f64());
                } else if let Some(since) = paused.filter(|_| t >= at + long) {
                    due += since.elapsed();
                    rig.moment(0, true);
                    pause.take();
                    paused = None;
                    println!("{:>5.1}s played on", start.elapsed().as_secs_f64());
                }
                if paused.is_some() {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
            }
            // Left: the tone; right: a step each 10 ms, so what a renderer played shows any gap or repeat.
            for i in 0..block {
                let v = (3277.0 * (2.0 * std::f64::consts::PI * 440.0 * (frame + i as u64) as f64 / f64::from(rate)).sin()) as i16;
                buf[2 * i] = v;
                buf[2 * i + 1] = 1000 + (frame / block as u64 % 20_000) as i16;
            }
            frame += block as u64;
            sink.write(&buf);
            due += Duration::from_micros(10_000);
            sink.playing_until(due);
            // The start's lead at once (again for a device that starts the stream anew), then the one kept.
            let l = sink.lead.unwrap_or(nori_plugins::Lead { start_ms: 500, ms: 500 });
            if sink.take_started() {
                lead = Duration::from_millis(l.start_ms as u64);
            }
            if lead > Duration::from_millis(l.ms as u64) && due >= Instant::now() + lead {
                lead = Duration::from_millis(l.ms as u64);
            }
            if let Some(wait) = due.checked_duration_since(Instant::now() + lead) {
                std::thread::sleep(wait);
            }
            let now = format!("{:?}", rig.session.cast().map(|c| (c.kind, c.playing)));
            if now != said {
                println!("{:>5.1}s cast {now}", start.elapsed().as_secs_f64());
                said = now;
            }
        }
    }
    let notices = rig.session.notices.lock().unwrap().clone();
    let cast = rig.session.cast();
    println!("after {seconds}s: cast {cast:?}, notices {notices:?}");
    assert!(notices.is_empty(), "a failure was said: {notices:?}");
    let kind = if files { CastKind::Target } else { CastKind::Sink };
    assert!(cast.is_some_and(|c| c.kind == kind), "it plays what was sent");
    assert!(rig.plugins.cast_button(CastButton::Stop));
}

/// A server for one song as Navidrome's API serves it: GET with ranges, HEAD refused; its address.
fn serve_song(song: Vec<u8>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    let song = Arc::new(song);
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut c) = conn else { continue };
            let song = song.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut line = String::new();
                if r.read_line(&mut line).is_err() {
                    return;
                }
                let mut range = None;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                    if let Some((_, v)) = h.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("range")) {
                        range = Some(v.trim().to_string());
                    }
                }
                if line.starts_with("HEAD") {
                    let _ = write!(c, "HTTP/1.1 405 Method Not Allowed\r\nAllow: GET, POST\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
                let n = song.len();
                let (from, to) = range
                    .and_then(|r| r.strip_prefix("bytes=").map(str::to_string))
                    .and_then(|r| r.split_once('-').map(|(a, b)| (a.parse::<usize>().unwrap_or(0), b.parse::<usize>().map_or(n - 1, |b| b.min(n - 1)))))
                    .unwrap_or((0, n - 1));
                if from >= n {
                    let _ = write!(c, "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{n}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
                let _ = write!(c, "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/flac\r\nContent-Range: bytes {from}-{to}/{n}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", to - from + 1);
                let _ = c.write_all(&song[from..=to]);
            });
        }
    });
    at
}
