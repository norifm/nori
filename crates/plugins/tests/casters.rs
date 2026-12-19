//! nori's own casters against devices of the tests' own: a DLNA renderer (SSDP and SOAP over HTTP on
//! loopback) and a Chromecast (CASTV2 over TLS, its messages written here apart from the host's code).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use nori_model::{ItemKey, Song};
use nori_net::transport::{Exchange, FailureKind, HttpMethod, Network, Transport, TransportError, TransportResponse};
use nori_plugins::wit::types as t;
use nori_plugins::{Card, Cast, CastButton, CastKind, CastLook, Control, Found, Hook, ItemKind, Library, Media, Moment, Plugins, Profile, Repeat, Service, Side, TxtEntry, Value};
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
        write!(c, "{method} {} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n", if path.is_empty() { "/" } else { path }, body.len()).unwrap();
        c.write_all(&body).unwrap();
        let mut answer = Vec::new();
        c.read_to_end(&mut answer).map_err(|e| TransportError::Failed { kind: FailureKind::Connect, detail: Some(e.to_string()) })?;
        let split = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let status = String::from_utf8_lossy(&answer[9..12]).parse().unwrap();
        Ok(TransportResponse { status, headers: Vec::new(), body: answer[split + 4..].to_vec() })
    }
    fn address_changed(&self) {}
    fn network(&self) -> Network {
        Network::Unmetered
    }
}

fn song(id: &str) -> Song {
    Song { id: id.into(), title: id.to_uppercase(), artist: "Ada".into(), album: "Blue".into(), duration: 180, content_type: "audio/flac".into(), ..Default::default() }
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

struct Urls;

impl Media for Urls {
    fn stream_url(&self, id: &str) -> Option<String> {
        Some(format!("http://192.168.77.1:4533/rest/stream?id={id}"))
    }
    fn cover_url(&self, id: &str, _: u32) -> Option<String> {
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
    _media: Arc<Urls>,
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
        let media = Arc::new(Urls);
        plugins.set_media(Arc::downgrade(&media) as std::sync::Weak<dyn Media>);
        plugins.use_tasks(Arc::new(nori_tasks::Native::simulated("casters-clock", 0).unwrap()));
        let played: Played = Arc::default();
        let to = played.clone();
        plugins.set_cards(Box::new(move |c| {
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
        Rig { _dir: dir, plugins, session, played, _media: media, _no_renderer: no_renderer }
    }

    fn set(&self, key: &str, on: bool) {
        self.session.stored.lock().unwrap().insert(key.into(), Value::Switch(on));
    }

    fn played(&self) -> Option<String> {
        self.played.lock().unwrap().last().cloned()
    }

    /// The player now plays (or not) queue song `index`.
    fn moment(&self, index: u32, playing: bool) {
        let song = ItemKey { source: None, id: ["a", "b"][index as usize].into() };
        self.plugins.played(Moment { playing, index: Some(index), song: Some(song), position_ms: 0, output: "Speaker".into() });
    }
}

// A DLNA renderer.

/// A renderer that answers searches at a UDP port and SOAP at an HTTP one; what it was asked.
struct Renderer {
    search: std::net::SocketAddr,
    searches: Arc<Mutex<u32>>,
    actions: Arc<Mutex<Vec<(String, String)>>>,
}

const DESCRIPTION: &str = "<?xml version=\"1.0\"?><root xmlns=\"urn:schemas-upnp-org:device-1-0\"><device>\
    <friendlyName>Test renderer</friendlyName><UDN>uuid:test-1</UDN><serviceList>\
    <service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType><controlURL>/avt</controlURL></service>\
    <service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType><controlURL>/rc</controlURL></service>\
    </serviceList></device></root>";

fn tag<'a>(xml: &'a str, name: &str) -> &'a str {
    let from = xml.find(&format!("<{name}>")).map(|at| at + name.len() + 2).unwrap_or(0);
    xml[from..].split(&format!("</{name}>")).next().unwrap_or_default()
}

impl Renderer {
    fn start() -> Renderer {
        let http = TcpListener::bind("127.0.0.1:0").unwrap();
        let http_port = http.local_addr().unwrap().port();
        let (state, volume) = (Arc::new(Mutex::new("STOPPED".to_string())), Arc::new(Mutex::new(30)));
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
                    let said = match action.as_str() {
                        "Play" => {
                            *s = "PLAYING".into();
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
                        "GetTransportInfo" => format!("<CurrentTransportState>{s}</CurrentTransportState>"),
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
        Renderer { search, searches, actions }
    }

    fn asked(&self, action: &str) -> Option<String> {
        self.actions.lock().unwrap().iter().rev().find(|(a, _)| a == action).map(|(_, b)| b.clone())
    }
}

#[test]
fn a_dlna_renderer_is_found_while_the_list_is_open_and_plays_noris_sound() {
    let rig = Rig::new("casters-dlna");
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
    assert!(renderer.asked("Play").is_some());
    assert!(rig.plugins.hears(Hook::PlaybackStarted) && rig.plugins.follows(), "casting, the player is followed");

    assert!(rig.plugins.cast_button(CastButton::VolumeUp));
    until("the volume is set", || rig.session.cast().is_some_and(|c| c.volume == Some(35)));
    assert_eq!(tag(&renderer.asked("SetVolume").unwrap(), "DesiredVolume"), "35");

    // nori pauses: the renderer is paused, not left to play out what it holds.
    rig.moment(0, true);
    rig.moment(0, false);
    until("the renderer pauses", || renderer.asked("Pause").is_some());

    assert!(rig.plugins.cast_button(CastButton::Stop));
    until("the cast ends", || rig.session.casts.lock().unwrap().last() == Some(&None));
    assert!(renderer.asked("Stop").is_some());
    assert_eq!(rig.played().as_deref(), Some("here"));
    assert!(!rig.plugins.hears(Hook::PlaybackStarted), "the player isn't followed after");
}

#[test]
fn a_cast_that_fails_says_so_in_the_clients_words() {
    let rig = Rig::new("casters-failed");
    assert_eq!(rig.plugins.word("nori.dlna".into(), "failed".into(), "pl".into()).as_deref(), Some("Nie udało się odtworzyć na {0}."));
    assert_eq!(rig.plugins.word("nori.chromecast".into(), "failed".into(), "fr".into()).as_deref(), Some("Couldn't play on {0}."));
    // A Chromecast that isn't there.
    let gone = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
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
    say: std::sync::mpsc::Sender<Option<(String, Json)>>,
}

impl Chromecast {
    fn start() -> Chromecast {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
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
        std::thread::spawn(move || {
            let (sock, _) = l.accept().unwrap();
            sock.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
            let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(Arc::new(config)).unwrap(), sock);
            let app = json!({ "appId": "CC1AD845", "sessionId": "s1", "transportId": "t1" });
            let mut volume = 0.4;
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
                let answer = match (namespace.as_str(), payload["type"].as_str().unwrap()) {
                    (RECEIVER, "LAUNCH") => Some((RECEIVER, status(json!([app]), volume))),
                    (RECEIVER, "SET_VOLUME") => {
                        volume = payload["volume"]["level"].as_f64().unwrap();
                        Some((RECEIVER, status(json!([app]), volume)))
                    }
                    (RECEIVER, "STOP") => Some((RECEIVER, status(json!([]), volume))),
                    (MEDIA, "LOAD") => {
                        assert_eq!(to, "t1", "media goes to the app");
                        let state = if payload["autoplay"] == true { "PLAYING" } else { "PAUSED" };
                        Some((MEDIA, json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 7, "playerState": state, "currentTime": payload["currentTime"] }] })))
                    }
                    (MEDIA, kind @ ("PAUSE" | "PLAY")) => {
                        let state = if kind == "PLAY" { "PLAYING" } else { "PAUSED" };
                        Some((MEDIA, json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 7, "playerState": state }] })))
                    }
                    (HEARTBEAT, "PING") => Some((HEARTBEAT, json!({ "type": "PONG" }))),
                    _ => None,
                };
                if let Some((namespace, payload)) = answer {
                    let from = if namespace == MEDIA { "t1" } else { "receiver-0" };
                    tls.write_all(&cast_message(from, "sender-0", namespace, &payload)).unwrap();
                }
                let (h, told) = &*noted;
                h.lock().unwrap().push((namespace, payload));
                told.notify_all();
            }
        });
        Chromecast { port, heard, say }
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
    let device = Chromecast::start();
    cast_to(&rig, &device);
    assert_eq!(device.heard("LAUNCH", 1)["appId"], "CC1AD845");
    let load = device.heard("LOAD", 1);
    assert!(load["media"]["contentId"].as_str().unwrap().ends_with("/a/wav"), "{load}");
    assert_eq!((load["media"]["streamType"].as_str(), load["media"]["contentType"].as_str()), (Some("LIVE"), Some("audio/wav")));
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

    // nori pauses, then plays again: the live stream is gone after a pause, so it is loaded anew. The
    // device playing already is left as it is.
    rig.moment(0, true);
    rig.moment(0, false);
    assert_eq!(device.heard("PAUSE", 1)["mediaSessionId"], 7);
    rig.moment(0, true);
    device.heard("LOAD", 2);
    let (h, _) = &*device.heard;
    assert_eq!(h.lock().unwrap().iter().filter(|(_, p)| p["type"] == "LOAD").count(), 2, "only the paused stream is loaded again");

    assert!(rig.plugins.cast_button(CastButton::Stop));
    assert_eq!(device.heard("STOP", 1)["sessionId"], "s1");
    until("the cast ends", || rig.session.casts.lock().unwrap().last() == Some(&None));
    assert_eq!(rig.played().as_deref(), Some("here"));
}

#[test]
fn a_chromecast_fetches_the_songs_files_and_noris_queue_follows_it() {
    let rig = Rig::new("casters-chromecast-files");
    rig.set("castOriginal", true);
    rig.moment(0, true);
    let device = Chromecast::start();
    cast_to(&rig, &device);
    let load = device.heard("LOAD", 1);
    assert_eq!(load["media"]["contentId"], "http://192.168.77.1:4533/rest/stream?id=a");
    assert_eq!((load["media"]["contentType"].as_str(), load["media"]["streamType"].as_str(), load["media"]["duration"].as_u64()), (Some("audio/flac"), Some("BUFFERED"), Some(180)));
    assert_eq!(load["media"]["metadata"]["title"], "A");
    assert_eq!(load["media"]["metadata"]["images"][0]["url"], "http://192.168.77.1:4533/rest/getCoverArt?id=a");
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
