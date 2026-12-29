//! The sync server's WebSockets for the desktop, the terminal and the iPhone (nori-sync's [`Sockets`]):
//! RFC 6455 over TCP, with TLS by the rustls and Mozilla roots ureq uses, through the proxy the
//! environment names (an `http://` one, by CONNECT). A profile's proxy and client certificate do not
//! apply: the sync server is no profile's server.
//!
//! Each socket has a thread that reads, blocked in the read, and one that writes what is queued for it,
//! under the TLS state's lock, which the reader takes only to decrypt what came. So nothing polls, and a
//! send never waits: sync sends under its own lock, which the interface takes too, and a route that
//! stalled would hold both until its write timed out.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use nori_core::sync::{Ended, SocketId, Sockets, Syncing};
use rustls::{ClientConfig, ClientConnection, RootCertStore};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest the TLS and WebSocket handshakes take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// The largest message read: the sync server's kept copy, at most 1 MiB by default, and its head.
const MAX_MESSAGE: usize = 2 << 20;
/// The most bytes queued for a socket: past it the route takes nothing, and the socket is given up.
const MAX_QUEUED: usize = 8 << 20;
/// How long closing a socket waits for its goodbye to go out, which takes well under a millisecond on a
/// route that is not stalled; an app that quits ends the writing thread.
const GOODBYE_WAIT: Duration = Duration::from_millis(100);
/// The largest handshake answer read.
const MAX_ANSWER: usize = 16 << 10;

/// The platform's WebSockets for nori-sync: [`WebSockets::tell`] the sync they belong to once it is made.
#[derive(Default)]
pub struct WebSockets(Arc<Shared>);

#[derive(Default)]
struct Shared {
    open: Mutex<HashMap<SocketId, Arc<Conn>>>,
    hears: OnceLock<Weak<Syncing>>,
}

impl Shared {
    fn hear(&self, f: impl FnOnce(&Syncing)) {
        if let Some(s) = self.hears.get().and_then(Weak::upgrade) {
            f(&s);
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One socket.
#[derive(Default)]
struct Conn {
    /// What goes to the writing thread, once connected.
    out: Mutex<Option<Outbox>>,
    /// Closed by sync: nothing more is told of it.
    closed: AtomicBool,
}

impl Conn {
    /// Queues a frame; the writing thread sends it.
    fn write(&self, op: Op, payload: &[u8]) {
        let mut out = lock(&self.out);
        let Some(o) = out.as_ref() else { return };
        let bytes = frame(op, payload, mask());
        if o.waiting.fetch_add(bytes.len(), Ordering::Relaxed) + bytes.len() > MAX_QUEUED {
            nori_core::alog::info("sync socket: the route takes nothing: given up");
            let _ = o.stream.shutdown(Shutdown::Both);
            *out = None;
            return;
        }
        let _ = o.frames.send(bytes);
    }

    /// Ends the writing: the thread sends what is queued, then shuts the socket.
    fn hang_up(&self) -> Option<mpsc::Receiver<()>> {
        lock(&self.out).take().map(|o| o.done)
    }
}

/// The queue of a socket's writing thread; dropped, the thread ends once it is empty.
struct Outbox {
    frames: mpsc::Sender<Vec<u8>>,
    /// The bytes queued and not sent yet.
    waiting: Arc<AtomicUsize>,
    /// Closed when the thread has ended.
    done: mpsc::Receiver<()>,
    stream: TcpStream,
}

impl Outbox {
    /// Starts the thread that writes to `writer`. A write that fails shuts the socket, which ends its
    /// reader: a frame partly written leaves nothing the server could read after it.
    fn start(mut writer: Writer) -> io::Result<Outbox> {
        let (frames, queued) = mpsc::channel::<Vec<u8>>();
        let (ended, done) = mpsc::channel();
        let (waiting, stream) = (Arc::new(AtomicUsize::new(0)), writer.stream().try_clone()?);
        let left = waiting.clone();
        std::thread::Builder::new().name("nori-sync-send".into()).spawn(move || {
            let _ended: mpsc::Sender<()> = ended;
            for bytes in queued {
                if let Err(e) = writer.write(&bytes) {
                    nori_core::alog::info(&format!("sync socket: could not send: {e}"));
                    break;
                }
                left.fetch_sub(bytes.len(), Ordering::Relaxed);
            }
            let _ = writer.stream().shutdown(Shutdown::Both);
        })?;
        Ok(Outbox { frames, waiting, done, stream })
    }
}

impl WebSockets {
    pub fn new() -> Arc<WebSockets> {
        Arc::default()
    }

    /// What the sockets hear goes to `syncing`.
    pub fn tell(&self, syncing: &Arc<Syncing>) {
        let _ = self.0.hears.set(Arc::downgrade(syncing));
    }
}

impl Sockets for WebSockets {
    fn open(&self, id: SocketId, url: String) {
        let conn = Arc::new(Conn::default());
        lock(&self.0.open).insert(id, conn.clone());
        let shared = self.0.clone();
        let spawned = std::thread::Builder::new().name("nori-sync-socket".into()).spawn(move || {
            let how = run(id, &url, &conn, &shared);
            lock(&shared.open).remove(&id);
            if !conn.closed.load(Ordering::Relaxed) {
                shared.hear(|s| s.ended(id, how));
            }
        });
        if let Err(e) = spawned {
            // Not told: sync opens a socket under its own lock, which hearing of it would wait for. An
            // opening that hears nothing times out and is tried again.
            nori_core::alog::info(&format!("sync socket: no thread: {e}"));
            lock(&self.0.open).remove(&id);
        }
    }

    fn send(&self, id: SocketId, frame: Vec<u8>) {
        if let Some(c) = lock(&self.0.open).get(&id).cloned() {
            c.write(Op::Binary, &frame);
        }
    }

    fn ping(&self, id: SocketId) {
        if let Some(c) = lock(&self.0.open).get(&id).cloned() {
            c.write(Op::Ping, &[]);
        }
    }

    fn close(&self, id: SocketId) {
        let Some(c) = lock(&self.0.open).remove(&id) else { return };
        c.closed.store(true, Ordering::Relaxed);
        c.write(Op::Close, &1000u16.to_be_bytes());
        if let Some(done) = c.hang_up() {
            let _ = done.recv_timeout(GOODBYE_WAIT);
        }
    }
}

/// Connects socket `id` to `url` and reads it until it ends; how it ended.
fn run(id: SocketId, url: &str, conn: &Conn, shared: &Shared) -> Ended {
    let (mut reader, writer, mut frames) = match connect(url) {
        Ok(c) => c,
        Err(Failed::Status(status, body)) => return Ended::Status { status, body },
        Err(Failed::Io(e)) => {
            nori_core::alog::info(&format!("sync socket: connection failed ({:?})", e.kind()));
            return Ended::Dropped;
        }
    };
    {
        let mut out = lock(&conn.out);
        if conn.closed.load(Ordering::Relaxed) {
            let _ = writer.stream().shutdown(Shutdown::Both);
            return Ended::Dropped;
        }
        *out = match Outbox::start(writer) {
            Ok(o) => Some(o),
            Err(e) => {
                nori_core::alog::info(&format!("sync socket: no thread: {e}"));
                return Ended::Dropped;
            }
        };
    }
    loop {
        loop {
            match frames.next() {
                Ok(Some(Got::Message(Op::Binary, data))) => {
                    if !conn.closed.load(Ordering::Relaxed) {
                        shared.hear(|s| s.frame(id, data));
                    }
                }
                // The text keep-alive's answer, which this client never asks for.
                Ok(Some(Got::Message(_, _))) => {}
                Ok(Some(Got::Pong)) => shared.hear(|s| s.pong(id)),
                Ok(Some(Got::Ping(data))) => conn.write(Op::Pong, &data),
                Ok(Some(Got::Close(code))) => {
                    conn.write(Op::Close, &code.unwrap_or(1000).to_be_bytes());
                    conn.hang_up();
                    // A close frame without a code is told as no refusal: 1005.
                    return Ended::Closed { code: code.unwrap_or(1005) };
                }
                Ok(None) => break,
                Err(e) => {
                    nori_core::alog::info(&format!("sync socket: the server broke the protocol: {e}"));
                    conn.hang_up();
                    return Ended::Closed { code: 1002 };
                }
            }
        }
        match reader.read_into(&mut frames.buf) {
            Ok(true) => {}
            Ok(false) | Err(_) => {
                conn.hang_up();
                return Ended::Dropped;
            }
        }
    }
}

enum Failed {
    /// The server answered the handshake with this status, and the start of its body.
    Status(u16, String),
    Io(io::Error),
}

impl From<io::Error> for Failed {
    fn from(e: io::Error) -> Failed {
        Failed::Io(e)
    }
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

/// The parts of a `ws://` or `wss://` address.
#[derive(Debug, PartialEq)]
struct Address {
    tls: bool,
    host: String,
    port: u16,
    /// The path and query.
    target: String,
}

fn address(url: &str) -> Option<Address> {
    let (scheme, rest) = url.split_once("://")?;
    let tls = match scheme {
        "wss" => true,
        "ws" => false,
        _ => return None,
    };
    let (authority, target) = rest.find('/').map_or((rest, "/"), |at| rest.split_at(at));
    let (host, port) = match authority.rsplit_once(':').filter(|(h, _)| !h.ends_with(']') || h.starts_with('[')) {
        Some((h, p)) if !h.is_empty() && !authority.ends_with(']') => (h, p.parse().ok()?),
        _ => (authority, if tls { 443 } else { 80 }),
    };
    Some(Address { tls, host: host.trim_start_matches('[').trim_end_matches(']').to_string(), port, target: target.to_string() })
}

fn tls_config() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            let config = ClientConfig::builder_with_provider(Arc::new(crate::crypto()))
                .with_safe_default_protocol_versions()
                .expect("ring's protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
            Arc::new(config)
        })
        .clone()
}

/// A TCP connection to `a`, through the environment's proxy unless it excepts the host.
fn tcp(a: &Address, url: &str) -> Result<TcpStream, Failed> {
    let proxy = ureq::Proxy::try_from_env().filter(|p| url.parse::<ureq::http::Uri>().is_ok_and(|u| !p.is_no_proxy(&u)));
    let Some(proxy) = proxy else { return Ok(dial(&a.host, a.port)?) };
    if proxy.protocol() != ureq::ProxyProtocol::Http {
        return Err(Failed::Io(io::Error::other("the sync server goes through an http:// proxy only")));
    }
    let mut stream = dial(proxy.host(), proxy.port())?;
    let target = if a.host.contains(':') { format!("[{}]:{}", a.host, a.port) } else { format!("{}:{}", a.host, a.port) };
    let mut ask = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let (Some(user), Some(password)) = (proxy.username(), proxy.password()) {
        ask.push_str(&format!("Proxy-Authorization: Basic {}\r\n", STANDARD.encode(format!("{user}:{password}"))));
    }
    ask.push_str("\r\n");
    stream.write_all(ask.as_bytes())?;
    let answer = head(&mut |buf: &mut Vec<u8>| plain_read(&mut stream, buf))?;
    if answer.status != 200 || !answer.rest.is_empty() {
        return Err(Failed::Io(io::Error::other(format!("the proxy answered {}", answer.status))));
    }
    Ok(stream)
}

fn dial(host: &str, port: u16) -> io::Result<TcpStream> {
    let mut failed = io::Error::new(io::ErrorKind::NotFound, format!("{host} has no address"));
    for addr in (host, port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(s) => {
                s.set_nodelay(true)?;
                s.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
                s.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
                return Ok(s);
            }
            Err(e) => failed = e,
        }
    }
    Err(failed)
}

/// Reads more of `stream` onto `buf`; false at its end.
fn plain_read(stream: &mut TcpStream, buf: &mut Vec<u8>) -> io::Result<bool> {
    let mut chunk = [0; 16 << 10];
    let n = stream.read(&mut chunk)?;
    buf.extend_from_slice(&chunk[..n]);
    Ok(n > 0)
}

/// An HTTP answer's head.
#[derive(Debug, PartialEq)]
struct Head {
    status: u16,
    /// Names lowercase.
    headers: Vec<(String, String)>,
    /// What came after the head.
    rest: Vec<u8>,
}

/// The start of a refused handshake's body, after `rest`: what came before the server stopped or
/// [`MAX_ANSWER`] bytes.
fn body_start(mut rest: Vec<u8>, reader: &mut Reader) -> String {
    while rest.len() < MAX_ANSWER && matches!(reader.read_into(&mut rest), Ok(true)) {}
    String::from_utf8_lossy(&rest).into_owned()
}

/// An HTTP answer's head, read with `read`.
fn head(read: &mut dyn FnMut(&mut Vec<u8>) -> io::Result<bool>) -> io::Result<Head> {
    let mut buf = Vec::new();
    let end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        if buf.len() > MAX_ANSWER || !read(&mut buf)? {
            return Err(invalid("no answer"));
        }
    };
    let text = std::str::from_utf8(&buf[..end]).map_err(|_| invalid("an answer that is no text"))?;
    let mut lines = text.split("\r\n");
    let status = lines.next().and_then(|l| l.split(' ').nth(1)).and_then(|s| s.parse().ok()).ok_or_else(|| invalid("no status"))?;
    let headers = lines.filter_map(|l| l.split_once(':')).map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_string())).collect();
    Ok(Head { status, headers, rest: buf[end + 4..].to_vec() })
}

/// The key a server answers a handshake with `key` by.
fn accept_key(key: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes());
    STANDARD.encode(digest.as_ref())
}

fn mask() -> [u8; 4] {
    let mut m = [0; 4];
    getrandom::fill(&mut m).expect("the system has randomness");
    m
}

/// No extensions or subprotocols were offered in the upgrade request.
fn accepts_upgrade(headers: &[(String, String)], key: &str) -> bool {
    let has_token = |name: &str, token: &str| {
        headers.iter().any(|(n, v)| n == name && v.split(',').any(|part| part.trim().eq_ignore_ascii_case(token)))
    };
    let mut accepts = headers.iter().filter(|(name, _)| name == "sec-websocket-accept");
    has_token("upgrade", "websocket")
        && has_token("connection", "upgrade")
        && accepts.next().is_some_and(|(_, value)| *value == accept_key(key))
        && accepts.next().is_none()
        && !headers.iter().any(|(n, _)| matches!(n.as_str(), "sec-websocket-extensions" | "sec-websocket-protocol"))
}

/// Opens `url`: TCP, TLS, the WebSocket handshake.
fn connect(url: &str) -> Result<(Reader, Writer, Frames), Failed> {
    let a = address(url).ok_or_else(|| invalid("not a WebSocket address"))?;
    let stream = tcp(&a, url)?;
    let (mut reader, mut writer) = if a.tls {
        let name = rustls::pki_types::ServerName::try_from(a.host.clone()).map_err(|_| invalid("not a server name"))?;
        let mut tls = ClientConnection::new(tls_config(), name).map_err(io::Error::other)?;
        let mut s = stream.try_clone()?;
        while tls.is_handshaking() {
            tls.complete_io(&mut s)?;
        }
        let tls = Arc::new(Mutex::new(tls));
        (Reader::Tls(tls.clone(), stream.try_clone()?), Writer::Tls(tls, stream))
    } else {
        (Reader::Plain(stream.try_clone()?), Writer::Plain(stream))
    };
    let key = STANDARD.encode(mask().iter().chain(&mask()).chain(&mask()).chain(&mask()).copied().collect::<Vec<u8>>());
    let mut host = if a.host.contains(':') { format!("[{}]", a.host) } else { a.host.clone() };
    if a.port != if a.tls { 443 } else { 80 } {
        host.push_str(&format!(":{}", a.port));
    }
    let ask = format!(
        "GET {} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nUser-Agent: {}\r\n\r\n",
        a.target,
        nori_core::transport::USER_AGENT
    );
    writer.write(ask.as_bytes())?;
    let Head { status, headers, rest } = head(&mut |buf: &mut Vec<u8>| reader.read_into(buf))?;
    if status != 101 {
        return Err(Failed::Status(status, body_start(rest, &mut reader)));
    }
    if !accepts_upgrade(&headers, &key) {
        return Err(Failed::Io(invalid("invalid WebSocket upgrade")));
    }
    reader.timeout(None)?;
    Ok((reader, writer, Frames { buf: rest, ..Frames::default() }))
}

enum Reader {
    Plain(TcpStream),
    /// The TLS state, shared with the writer, and the TCP stream read.
    Tls(Arc<Mutex<ClientConnection>>, TcpStream),
}

impl Reader {
    fn timeout(&self, t: Option<Duration>) -> io::Result<()> {
        match self {
            Reader::Plain(s) | Reader::Tls(_, s) => s.set_read_timeout(t),
        }
    }

    /// Reads what comes next onto `buf`, waiting for it without holding the TLS state; false at the end.
    fn read_into(&mut self, buf: &mut Vec<u8>) -> io::Result<bool> {
        let (tls, stream) = match self {
            Reader::Plain(s) => return plain_read(s, buf),
            Reader::Tls(tls, s) => (tls, s),
        };
        let mut chunk = [0; 16 << 10];
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(false);
        }
        let mut c = lock(tls);
        let mut came = &chunk[..n];
        // Once the peer has said goodbye, TLS takes nothing of what follows.
        while !came.is_empty() && c.read_tls(&mut came)? > 0 {
            c.process_new_packets().map_err(io::Error::other)?;
        }
        let mut plain = [0; 16 << 10];
        loop {
            match c.reader().read(&mut plain) {
                Ok(0) => return Ok(false),
                Ok(k) => buf.extend_from_slice(&plain[..k]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        while c.wants_write() {
            c.write_tls(stream)?;
        }
        Ok(true)
    }
}

enum Writer {
    Plain(TcpStream),
    Tls(Arc<Mutex<ClientConnection>>, TcpStream),
}

impl Writer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Writer::Plain(s) => s.write_all(bytes),
            Writer::Tls(tls, s) => {
                let (mut c, mut rest) = (lock(tls), bytes);
                // rustls takes 64 KiB before what it holds is written out.
                while !rest.is_empty() || c.wants_write() {
                    let taken = c.writer().write(rest)?;
                    if taken == 0 && !c.wants_write() {
                        return Err(io::ErrorKind::WriteZero.into());
                    }
                    rest = &rest[taken..];
                    while c.wants_write() {
                        c.write_tls(s)?;
                    }
                }
                Ok(())
            }
        }
    }

    fn stream(&self) -> &TcpStream {
        match self {
            Writer::Plain(s) | Writer::Tls(_, s) => s,
        }
    }
}

/// A frame's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Text = 1,
    Binary = 2,
    Close = 8,
    Ping = 9,
    Pong = 10,
}

/// A frame from this client: always masked, never in pieces.
fn frame(op: Op, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = vec![0x80 | op as u8];
    match payload.len() {
        n if n < 126 => out.push(0x80 | n as u8),
        n if n <= u16::MAX as usize => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

/// What the server sent, read as whole messages.
#[derive(Debug, PartialEq)]
enum Got {
    Message(Op, Vec<u8>),
    Ping(Vec<u8>),
    Pong,
    /// The close frame's code, if it has one.
    Close(Option<u16>),
}

/// Frames as they come, read into messages.
#[derive(Default)]
struct Frames {
    buf: Vec<u8>,
    /// A message in pieces so far, and its kind.
    pieces: Option<(Op, Vec<u8>)>,
}

impl Frames {
    /// The next whole message or control frame; None until more comes.
    fn next(&mut self) -> Result<Option<Got>, &'static str> {
        loop {
            let b = &self.buf;
            if b.len() < 2 {
                return Ok(None);
            }
            if b[1] & 0x80 != 0 {
                return Err("a masked frame from the server");
            }
            let (len, at) = match b[1] & 0x7f {
                126 if b.len() >= 4 => (u16::from_be_bytes([b[2], b[3]]) as usize, 4),
                127 if b.len() >= 10 => (u64::from_be_bytes(b[2..10].try_into().expect("8 bytes")).min(usize::MAX as u64) as usize, 10),
                126 | 127 => return Ok(None),
                n => (n as usize, 2),
            };
            if len > MAX_MESSAGE {
                return Err("a frame too large");
            }
            if b.len() < at + len {
                return Ok(None);
            }
            let (fin, code) = (b[0] & 0x80 != 0, b[0] & 0x0f);
            let payload: Vec<u8> = self.buf.drain(..at + len).skip(at).collect();
            let op = match code {
                0 => {
                    let Some((op, mut data)) = self.pieces.take() else { return Err("a piece of no message") };
                    data.extend_from_slice(&payload);
                    if data.len() > MAX_MESSAGE {
                        return Err("a message too large");
                    }
                    if fin {
                        return Ok(Some(Got::Message(op, data)));
                    }
                    self.pieces = Some((op, data));
                    continue;
                }
                1 => Op::Text,
                2 => Op::Binary,
                8 => return Ok(Some(Got::Close(payload.get(..2).map(|c| u16::from_be_bytes([c[0], c[1]]))))),
                9 => return Ok(Some(Got::Ping(payload))),
                10 => return Ok(Some(Got::Pong)),
                _ => return Err("an unknown frame"),
            };
            if fin {
                return Ok(Some(Got::Message(op, payload)));
            }
            self.pieces = Some((op, payload));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A TLS connection past its handshake, the server's end in `serve` on a thread of its own.
    fn tls_pair(serve: impl FnOnce(rustls::ServerConnection, TcpStream) + Send + 'static) -> (ClientConnection, TcpStream) {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
        #[allow(deprecated)]
        let ring = || Arc::new(rustls::crypto::ring::default_provider());
        let cert = CertificateDer::from(include_bytes!("../tests/data/proxy-cert.der").to_vec());
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(include_bytes!("../tests/data/proxy-key.der").to_vec()));
        let mut roots = RootCertStore::empty();
        roots.add(cert.clone()).unwrap();
        let server = rustls::ServerConfig::builder_with_provider(ring()).with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(vec![cert], key).unwrap();
        let client = ClientConfig::builder_with_provider(ring()).with_safe_default_protocol_versions().unwrap().with_root_certificates(roots).with_no_client_auth();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut tls = rustls::ServerConnection::new(Arc::new(server)).unwrap();
            while tls.is_handshaking() {
                tls.complete_io(&mut c).unwrap();
            }
            serve(tls, c);
        });
        let mut tls = ClientConnection::new(Arc::new(client), ServerName::try_from("127.0.0.1").unwrap()).unwrap();
        while tls.is_handshaking() {
            tls.complete_io(&mut stream).unwrap();
        }
        (tls, stream)
    }

    /// TLS takes nothing after the server's goodbye: more bytes behind it end the socket, not its thread's
    /// rest.
    #[test]
    fn bytes_after_the_server_s_goodbye_end_the_socket() {
        let (tls, stream) = tls_pair(|mut tls, mut c| {
            tls.send_close_notify();
            let mut last = Vec::new();
            while tls.wants_write() {
                tls.write_tls(&mut last).unwrap();
            }
            last.extend([0; 12 << 10]);
            c.write_all(&last).unwrap();
            // Open until the client leaves: only the goodbye ends it.
            while c.read(&mut [0; 64]).is_ok_and(|n| n > 0) {}
        });
        let mut reader = Reader::Tls(Arc::new(Mutex::new(tls)), stream);
        let (ended, end) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(true) = reader.read_into(&mut Vec::new()) {}
            ended.send(())
        });
        assert_eq!(end.recv_timeout(nori_testdir::STUCK), Ok(()));
    }

    /// A frame longer than the 64 KiB rustls holds (a catalog's part is 65,550 bytes, a kept copy up to
    /// 1 MiB) reaches the server whole over TLS, and the frame after it too.
    #[test]
    fn a_long_frame_goes_out_whole_over_tls() {
        let (heard, came) = std::sync::mpsc::channel();
        let (tls, stream) = tls_pair(move |mut tls, mut c| {
            let mut all = Vec::new();
            let _ = rustls::Stream::new(&mut tls, &mut c).read_to_end(&mut all);
            let _ = heard.send(all);
        });
        let tls = Arc::new(Mutex::new(tls));
        // Read meanwhile, as a socket's is: Linux drops what is still on its way out of one closed with
        // something unread, here the server's session tickets.
        let mut reader = Reader::Tls(tls.clone(), stream.try_clone().unwrap());
        std::thread::spawn(move || while let Ok(true) = reader.read_into(&mut Vec::new()) {});
        let conn = Conn { out: Mutex::new(Some(Outbox::start(Writer::Tls(tls, stream)).unwrap())), closed: AtomicBool::new(false) };
        let frames = [vec![7u8; 65_550], vec![8; 1 << 20], vec![9; 3]];
        for f in &frames {
            conn.write(Op::Binary, f);
        }
        conn.hang_up();
        let all = came.recv_timeout(nori_testdir::STUCK).unwrap();
        // RFC 6455 binary frames, with their lengths on the wire before the four mask bytes.
        let headers: [&[u8]; 3] = [
            &[0x82, 0xff, 0, 0, 0, 0, 0, 1, 0, 14],
            &[0x82, 0xff, 0, 0, 0, 0, 0, 16, 0, 0],
            &[0x82, 0x83],
        ];
        let mut wire = all.as_slice();
        for (f, header) in frames.iter().zip(headers) {
            let masked = wire.strip_prefix(header).expect("masked binary frame with the expected length");
            let (mask, body) = masked.split_at(4);
            let (payload, rest) = body.split_at(f.len());
            assert!(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m).eq(f.iter().copied()), "corrupt {}-byte frame", f.len());
            wire = rest;
        }
        assert!(wire.is_empty());
    }

    /// A route that stalls holds up no send: sync sends under the lock the interface takes. One that takes
    /// nothing for long is given up, and its reader hears it.
    #[test]
    fn a_stalled_route_holds_up_no_send() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_unread, _) = listener.accept().unwrap();
        let mut reader = Reader::Plain(stream.try_clone().unwrap());
        let (ended, end) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(true) = reader.read_into(&mut Vec::new()) {}
            ended.send(())
        });
        let conn = Conn { out: Mutex::new(Some(Outbox::start(Writer::Plain(stream)).unwrap())), closed: AtomicBool::new(false) };
        let (sent, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for _ in 0..2 * MAX_QUEUED / (1 << 20) {
                conn.write(Op::Binary, &vec![1; 1 << 20]);
            }
            sent.send(lock(&conn.out).is_none())
        });
        assert_eq!(done.recv_timeout(nori_testdir::STUCK), Ok(true), "given up, and never waited for");
        assert_eq!(end.recv_timeout(nori_testdir::STUCK), Ok(()));
    }

    #[test]
    fn a_handshake_is_accepted_by_the_key_rfc_6455_gives() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let accept = ("sec-websocket-accept".into(), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=".into());
        let mut headers = vec![("upgrade".into(), "WebSocket".into()), ("connection".into(), "keep-alive, Upgrade".into()), accept];
        assert!(accepts_upgrade(&headers, key));
        assert!(!accepts_upgrade(&headers, "another key"));
        assert!(!accepts_upgrade(&headers[1..], key));
        headers.push(headers[2].clone());
        assert!(!accepts_upgrade(&headers, key));
        headers[3] = ("sec-websocket-extensions".into(), "permessage-deflate".into());
        assert!(!accepts_upgrade(&headers, key));
    }

    #[test]
    fn frames_go_out_masked_as_rfc_6455_shows() {
        // RFC 6455 5.7: a masked "Hello".
        assert_eq!(frame(Op::Text, b"Hello", [0x37, 0xfa, 0x21, 0x3d]), [0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58]);
        assert_eq!(frame(Op::Ping, b"", [1, 2, 3, 4]), [0x89, 0x80, 1, 2, 3, 4]);
        let long = frame(Op::Binary, &[0; 300], [0; 4]);
        assert_eq!(long[..4], [0x82, 0xfe, 0x01, 0x2c]);
        assert_eq!(long.len(), 4 + 4 + 300);
        assert_eq!(frame(Op::Binary, &vec![0; 70_000], [0; 4])[..10], [0x82, 0xff, 0, 0, 0, 0, 0, 1, 0x11, 0x70]);
    }

    #[test]
    fn frames_come_in_as_whole_messages() {
        let mut f = Frames::default();
        // RFC 6455 5.7: "Hello" in two pieces, a ping between them, then a 256-byte binary message.
        f.buf.extend_from_slice(&[0x01, 0x03, 0x48, 0x65, 0x6c, 0x89, 0x02, b'h', b'i', 0x80, 0x02, 0x6c, 0x6f]);
        assert_eq!(f.next(), Ok(Some(Got::Ping(b"hi".to_vec()))));
        assert_eq!(f.next(), Ok(Some(Got::Message(Op::Text, b"Hello".to_vec()))));
        assert_eq!(f.next(), Ok(None));
        f.buf.extend_from_slice(&[0x82, 0x7e, 0x01]);
        assert_eq!(f.next(), Ok(None), "a length cut short");
        f.buf.push(0x00);
        f.buf.extend_from_slice(&[7; 255]);
        assert_eq!(f.next(), Ok(None), "a payload cut short");
        f.buf.push(7);
        assert_eq!(f.next(), Ok(Some(Got::Message(Op::Binary, vec![7; 256]))));
        f.buf.extend_from_slice(&[0x88, 0x0b, 0x0f, 0xa6, b'd', b'a', b'i', b'l', b'y', b'_', b'l', b'i', b'm']);
        assert_eq!(f.next(), Ok(Some(Got::Close(Some(4006)))));
        f.buf.extend_from_slice(&[0x88, 0x00, 0x8a, 0x00]);
        assert_eq!((f.next(), f.next()), (Ok(Some(Got::Close(None))), Ok(Some(Got::Pong))));
        assert!(Frames { buf: vec![0x82, 0x81, 0, 0, 0, 0, 0], ..Frames::default() }.next().is_err(), "the server masks nothing");
        assert!(Frames { buf: vec![0x80, 0x00], ..Frames::default() }.next().is_err(), "a piece of no message");
    }

    #[test]
    fn an_address_reads_into_its_parts() {
        let a = |url: &str| address(url).map(|a| (a.tls, a.host, a.port, a.target));
        assert_eq!(a("wss://sync.norifm.com/room/x?v=1&kind=group"), Some((true, "sync.norifm.com".into(), 443, "/room/x?v=1&kind=group".into())));
        assert_eq!(a("ws://127.0.0.1:8080/room/x"), Some((false, "127.0.0.1".into(), 8080, "/room/x".into())));
        assert_eq!(a("ws://[::1]:9000/p"), Some((false, "::1".into(), 9000, "/p".into())));
        assert_eq!(a("wss://[::1]/p"), Some((true, "::1".into(), 443, "/p".into())));
        assert_eq!(a("https://example.com/"), None);
    }

    #[test]
    fn an_answer_s_head_is_read_however_it_comes() {
        let mut pieces = vec![b"HTTP/1.1 101 Switching".to_vec(), b" Protocols\r\nSec-WebSocket-Accept: abc\r\n\r\n\x82\x01x".to_vec()].into_iter();
        let answer = head(&mut |buf: &mut Vec<u8>| Ok(pieces.next().map(|p| buf.extend(p)).is_some())).unwrap();
        assert_eq!(answer, Head { status: 101, headers: vec![("sec-websocket-accept".to_string(), "abc".to_string())], rest: b"\x82\x01x".to_vec() });
        let mut none = vec![b"HTTP/1.1 503".to_vec()].into_iter();
        assert!(head(&mut |buf: &mut Vec<u8>| Ok(none.next().map(|p| buf.extend(p)).is_some())).is_err(), "it ended before its head did");
    }
}
