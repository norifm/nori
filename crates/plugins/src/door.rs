//! The plugins' LAN door: plain HTTP on a port the system picks, open only while a plugin serves
//! something on it. Its own listener, not remote control's door: what is asked here (a speaker
//! fetching a stream, a renderer's event) comes unsigned, and remote control's door takes nothing that
//! is not signed with the account's secret. Each connection gets a thread of its own while it lasts.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Connections served at once; later ones are closed unread.
const MAX_CONNECTIONS: usize = 16;
/// Bytes of a request's line and headers.
const HEAD_MOST: u64 = 16 << 10;
/// Bytes of a request's body (a UPnP event's XML).
const BODY_MOST: usize = 1 << 20;
/// How long a closing door waits to reach its own port, which wakes its accepting thread.
const WAKE_WAIT: Duration = Duration::from_secs(1);

pub(crate) struct Request {
    pub method: String,
    /// Without the query.
    pub path: String,
    pub query: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

pub(crate) struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn status(status: u16) -> Response {
        Response { status, headers: Vec::new(), body: Vec::new() }
    }
}

/// What the door does with each request: it answers on the connection, or keeps it (a stream).
pub(crate) type Answer = Box<dyn Fn(Request, TcpStream) + Send + Sync>;

pub(crate) struct Door {
    port: u16,
    /// Where a connection wakes the accepting thread: the door's own port.
    wake: SocketAddr,
    closed: Arc<AtomicBool>,
    accepting: Option<std::thread::JoinHandle<()>>,
}

impl Door {
    /// Each connection waits at most `request_wait` for its request.
    pub fn open(request_wait: Duration, answer: Answer) -> std::io::Result<Door> {
        let listener = TcpListener::bind(("0.0.0.0", 0))?;
        let port = listener.local_addr()?.port();
        let closed = Arc::new(AtomicBool::new(false));
        let (shut, answer, live) = (closed.clone(), Arc::new(answer), Arc::new(AtomicUsize::new(0)));
        let accepting = std::thread::Builder::new().name("nori-plugin-door".into()).spawn(move || {
            for conn in listener.incoming() {
                if shut.load(Ordering::Acquire) {
                    break;
                }
                let Ok(conn) = conn else { continue };
                if live.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                    live.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                answered_apart(std::thread::Builder::new().name("nori-plugin-door-in".into()), conn, request_wait, answer.clone(), Place(live.clone()));
            }
        })?;
        Ok(Door { port, wake: SocketAddr::from((Ipv4Addr::LOCALHOST, port)), closed, accepting: Some(accepting) })
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

/// Answers `conn` on a `thread` of its own, which holds its `place` until it ends.
fn answered_apart(thread: std::thread::Builder, conn: TcpStream, request_wait: Duration, answer: Arc<Answer>, place: Place) {
    let _ = thread.spawn(move || {
        let _place = place;
        if let Some(request) = conn.set_read_timeout(Some(request_wait)).ok().and_then(|()| conn.try_clone().ok()).and_then(|c| read(&mut BufReader::new(c))) {
            answer(request, conn);
        }
    });
}

/// A connection's place among the [`MAX_CONNECTIONS`], given back however its thread ends, or if it
/// never starts.
struct Place(Arc<AtomicUsize>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        // Wakes the accepting thread so it sees the door closed; the port is closed once it has gone. A
        // wake that doesn't connect (a firewall holding it) leaves the thread to end at the next
        // connection: whoever closes the door (a plugin turned off, from the window) never waits on it.
        if TcpStream::connect_timeout(&self.wake, WAKE_WAIT).is_ok() {
            if let Some(t) = self.accepting.take() {
                let _ = t.join();
            }
        }
    }
}

/// The next request on a connection; None at its end or past its budgets.
fn read(r: &mut impl BufRead) -> Option<Request> {
    let mut head = (&mut *r).take(HEAD_MOST);
    let mut line = String::new();
    let mut next = |line: &mut String| {
        line.clear();
        head.read_line(line).ok().filter(|_| line.ends_with('\n')).map(|_| ())
    };
    next(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next()?.to_string(), parts.next()?.to_string());
    let mut headers = Vec::new();
    loop {
        next(&mut line)?;
        let h = line.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let length: usize = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")).map_or(Some(0), |(_, v)| v.parse().ok())?;
    if length > BODY_MOST {
        return None;
    }
    let mut body = vec![0; length];
    r.read_exact(&mut body).ok()?;
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (target, None),
    };
    Some(Request { method, path, query, headers, body })
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        206 => "Partial Content",
        400 => "Bad Request",
        404 => "Not Found",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        _ => "",
    }
}

/// Writes `r` and closes the connection.
pub(crate) fn respond(mut conn: TcpStream, r: &Response) {
    let mut head = format!("HTTP/1.1 {} {}\r\n", r.status, reason(r.status));
    for (k, v) in r.headers.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("content-length") && !k.eq_ignore_ascii_case("connection")) {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n", r.body.len()));
    let _ = conn.write_all(head.as_bytes()).and_then(|_| conn.write_all(&r.body));
    let _ = conn.shutdown(Shutdown::Both);
}

/// Forwards `request` to `url` (plain HTTP) and pipes its answer back as it comes: a song a device
/// fetches through the door, with its range.
pub(crate) fn forward(url: &str, request: &Request, mut conn: TcpStream) {
    let Some((host, port, path)) = http_parts(url) else { return respond(conn, &Response::status(502)) };
    let Ok(mut upstream) = TcpStream::connect((host.as_str(), port)) else { return respond(conn, &Response::status(502)) };
    let method = if request.method == "HEAD" { "HEAD" } else { "GET" };
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n");
    if let Some(range) = request.header("range") {
        head.push_str(&format!("Range: {range}\r\n"));
    }
    head.push_str("\r\n");
    if upstream.write_all(head.as_bytes()).is_err() {
        return respond(conn, &Response::status(502));
    }
    let _ = std::io::copy(&mut upstream, &mut conn);
    let _ = conn.shutdown(Shutdown::Both);
}

/// An `http://` URL's host, port and path with its query.
fn http_parts(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = rest.find('/').map_or((rest, "/"), |at| (&rest[..at], &rest[at..]));
    // A bracketed IPv6 address keeps its colons.
    let (host, port) = match authority.rsplit_once(':').filter(|(_, p)| !p.contains(']')) {
        Some((h, p)) => (h.trim_matches(['[', ']']).to_string(), p.parse().ok()?),
        None => (authority.trim_matches(['[', ']']).to_string(), 80),
    };
    Some((host, port, path.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_reads_with_its_headers_and_body() {
        let raw = b"NOTIFY /p/fm.nori.x/event?sid=1 HTTP/1.1\r\nSID: uuid:1\r\nContent-Length: 5\r\n\r\nhello";
        let r = read(&mut &raw[..]).unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str(), r.query.as_deref(), r.header("sid"), r.body.as_slice()), ("NOTIFY", "/p/fm.nori.x/event", Some("sid=1"), Some("uuid:1"), &b"hello"[..]));
        assert!(read(&mut &b"GET / HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n"[..]).is_none(), "a body past its budget");
        assert_eq!(http_parts("http://127.0.0.1:4533/rest/stream?id=1"), Some(("127.0.0.1".into(), 4533, "/rest/stream?id=1".into())));
        assert_eq!(http_parts("http://music.lan"), Some(("music.lan".into(), 80, "/".into())));
        assert_eq!(http_parts("https://music.lan"), None);
    }

    #[test]
    fn a_door_closed_has_ended_its_thread_and_let_its_answer_go() {
        let held = Arc::new(());
        let kept = held.clone();
        let door = Door::open(nori_testdir::STUCK, Box::new(move |_, _| drop(kept.clone()))).unwrap();
        assert_eq!(Arc::strong_count(&held), 2);
        drop(door);
        assert_eq!(Arc::strong_count(&held), 1);
    }

    /// A door that can't reach its own port to wake its thread still closes at once.
    #[test]
    fn a_door_closes_though_its_wake_never_connects() {
        let mut door = Door::open(nori_testdir::STUCK, Box::new(|_, _| ())).unwrap();
        // TEST-NET-1: nothing answers there.
        door.wake = SocketAddr::from(([192, 0, 2, 1], door.port));
        let (closed, gone) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(door);
            let _ = closed.send(());
        });
        assert_eq!(gone.recv_timeout(nori_testdir::STUCK), Ok(()));
    }

    /// The door's answer to `path`: its status line, or empty when the connection was closed unread.
    fn asked(port: u16, path: &str) -> String {
        let mut conn = TcpStream::connect(("127.0.0.1", port)).unwrap();
        conn.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        let _ = conn.write_all(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes());
        let mut answer = String::new();
        let _ = conn.read_to_string(&mut answer);
        answer.lines().next().unwrap_or_default().to_string()
    }

    #[test]
    fn a_connection_whose_answer_panicked_gives_its_place_back() {
        let panicked = Arc::new(AtomicUsize::new(0));
        let counting = panicked.clone();
        let door = Door::open(nori_testdir::STUCK, Box::new(move |r, conn| {
            if r.path == "/panic" {
                counting.fetch_add(1, Ordering::AcqRel);
                panic!("a bug in the answer");
            }
            respond(conn, &Response::status(200));
        }))
        .unwrap();
        for n in 1..=MAX_CONNECTIONS {
            assert_eq!(asked(door.port(), "/panic"), "");
            assert_eq!(panicked.load(Ordering::Acquire), n, "its answer panicked");
        }
        // The last thread may still be unwinding: the door answers once it has gone.
        let since = std::time::Instant::now();
        while asked(door.port(), "/") != "HTTP/1.1 200 OK" {
            assert!(since.elapsed() < nori_testdir::STUCK, "every place is taken");
        }
    }

    #[test]
    fn a_connection_whose_thread_cannot_start_gives_its_place_back() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (conn, _) = listener.accept().unwrap();
        let live = Arc::new(AtomicUsize::new(1));
        // A stack larger than any address space: the thread can't start.
        answered_apart(std::thread::Builder::new().stack_size(usize::MAX / 2), conn, nori_testdir::STUCK, Arc::new(Box::new(|_, _| {})), Place(live.clone()));
        assert_eq!(live.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_connection_that_cannot_be_given_its_deadline_is_closed() {
        let door = Door::open(Duration::ZERO, Box::new(|_, conn| respond(conn, &Response::status(200)))).unwrap();
        let mut conn = TcpStream::connect(("127.0.0.1", door.port())).unwrap();
        conn.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        assert_eq!(conn.read(&mut [0; 1]).ok(), Some(0), "it waits for a request with no end");
    }
}
