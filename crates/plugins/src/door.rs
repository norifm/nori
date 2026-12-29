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
/// The tries it makes in that time. On macOS a connection to the computer itself now and then takes a whole
/// second, as if its first packet was lost, while another try gets through at once.
const WAKE_TRIES: u32 = 4;
/// How long the door waits after an accept that failed (the process is out of descriptors): accepting
/// again at once would fail the same way.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

pub(crate) struct Request {
    pub method: String,
    /// Without the query.
    pub path: String,
    pub query: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Asked over HTTP/1.1 (or later): it takes a chunked answer.
    pub http11: bool,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The features are the fourth field of the DIDL resource's protocolInfo.
    pub fn dlna_headers(&self, features: &str) -> String {
        let mut headers = String::new();
        if let Some(mode) = self.header("transferMode.dlna.org") {
            if let Some(mode) = ["Streaming", "Background", "Interactive"].into_iter().find(|m| m.eq_ignore_ascii_case(mode)) {
                headers += &format!("transferMode.dlna.org: {mode}\r\n");
            }
        }
        if self.header("getcontentFeatures.dlna.org") == Some("1") {
            headers += &format!("contentFeatures.dlna.org: {features}\r\n");
        }
        headers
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
                let Ok(conn) = conn else {
                    std::thread::sleep(ACCEPT_PAUSE);
                    continue;
                };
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
        if (0..WAKE_TRIES).any(|_| TcpStream::connect_timeout(&self.wake, WAKE_WAIT / WAKE_TRIES).is_ok()) {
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
    let http11 = parts.next().is_some_and(|v| v.strip_prefix("HTTP/").is_some_and(|v| v != "1.0" && v != "0.9"));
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
    Some(Request { method, path, query, headers, body, http11 })
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        206 => "Partial Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        _ => "",
    }
}

/// Writes `r` and closes the connection.
pub(crate) fn respond(mut conn: &TcpStream, r: &Response) {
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
    let Some((host, port, path)) = http_parts(url) else { return respond(&conn, &Response::status(502)) };
    let Ok(mut upstream) = TcpStream::connect((host.as_str(), port)) else { return respond(&conn, &Response::status(502)) };
    let method = if request.method == "HEAD" { "HEAD" } else { "GET" };
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n");
    if let Some(range) = request.header("range") {
        head.push_str(&format!("Range: {range}\r\n"));
    }
    head.push_str("\r\n");
    if upstream.write_all(head.as_bytes()).is_err() {
        return respond(&conn, &Response::status(502));
    }
    let _ = std::io::copy(&mut upstream, &mut conn);
    let _ = conn.shutdown(Shutdown::Both);
}

/// One answer of a song's server to a ranged GET, as nori's own HTTP brought it.
pub(crate) struct Fetched {
    pub status: u16,
    /// Names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Fetched {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Fetches a range of a song (`bytes=a-b`) from its server, taking no more than so many bytes of the answer: a
/// server that ignores ranges sends the whole song. Asked without that limit it has the whole song come first,
/// and answers this range and the next of it.
pub(crate) type Fetch = std::sync::Arc<dyn Fn(&str, Option<u64>) -> Result<Fetched, String> + Send + Sync>;

/// What DLNA is told of a relayed song, in its DIDL and its answers: it takes byte ranges (OP=01), so a
/// renderer lets it be sought; it is the original (CI=0), streamed or fetched ahead (minidlna's flags).
pub(crate) const FILE_FEATURES: &str = "DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000";
/// How long the next tries of a piece that failed wait: a renderer takes a song cut short as its end.
const AGAIN: [Duration; 3] = [Duration::from_millis(250), Duration::from_secs(1), Duration::from_secs(3)];

/// Bytes `from` to `end` of a song, asked again when its server fails for a moment.
fn piece_of(fetch: &Fetch, from: u64, end: u64) -> Result<Fetched, String> {
    let range = format!("bytes={from}-{end}");
    let mut waits = AGAIN.iter();
    loop {
        let got = fetch(&range, Some(end - from + 1));
        let passing = got.as_ref().map_or(true, |f| f.status >= 500);
        match waits.next().filter(|_| passing) {
            Some(wait) => std::thread::sleep(*wait),
            None => return got,
        }
    }
}

/// The first piece a device gets is small, so it starts at once; the rest come in larger ones.
const FIRST_PIECE: u64 = 256 << 10;
const PIECE: u64 = 1 << 20;

/// `bytes=a-` or `bytes=a-b`: where a range starts and, if it says, ends.
pub(crate) fn byte_range(header: &str) -> Option<(u64, Option<u64>)> {
    let (from, to) = header.trim().strip_prefix("bytes=")?.split_once('-')?;
    let from = from.trim().parse().ok()?;
    let to = match to.trim() {
        "" => None,
        to => Some(to.parse().ok()?),
    };
    to.is_none_or(|t| t >= from).then_some((from, to))
}

/// Serves a song to a device as a file server does (HEAD, a range, the whole), fetching it from its
/// server in pieces through `fetch`. DLNA renderers ask HEAD before they fetch, and a Subsonic API
/// refuses it (Navidrome: 405), so a renderer given the server's URL plays nothing; some won't follow
/// a redirect either. A server that ignores ranges sends the whole song once, and its parts are read of that.
/// When `piece_limit` is set, no upstream request asks for more than that many bytes.
pub(crate) fn relay(fetch: &Fetch, request: &Request, mut conn: &TcpStream, piece_limit: Option<u64>) {
    let first_piece = piece_limit.filter(|&n| n > 0).map_or(FIRST_PIECE, |n| FIRST_PIECE.min(n));
    let piece_size = piece_limit.filter(|&n| n > 0).map_or(PIECE, |n| PIECE.min(n));
    let head_only = request.method.eq_ignore_ascii_case("HEAD");
    let range = request.header("range");
    // A suffix request needs the file size first. Use the same one-byte probe as HEAD.
    let suffix = range.and_then(|r| r.trim().strip_prefix("bytes=-")?.parse::<u64>().ok());
    let asked = range.and_then(byte_range);
    let (mut from, to) = asked.unwrap_or((0, None));
    let first_end = if head_only || suffix.is_some() { from } else { to.unwrap_or(u64::MAX).min(from.saturating_add(first_piece - 1)) };
    let first_range = format!("bytes={from}-{first_end}");
    let first_most = (first_end - from).saturating_add(1);
    let mut first = match fetch(&first_range, Some(first_most)) {
        Ok(f) => f,
        Err(_) => return respond(conn, &Response::status(502)),
    };
    // Ranges ignored: more of the song is on its way than was taken. HEAD needs its length alone.
    let told = first.header("content-length").and_then(|l| l.parse::<u64>().ok());
    if first.status == 200 && first.body.len() as u64 >= first_most && !(head_only && told.is_some()) {
        first = match fetch(&first_range, None) {
            Ok(f) => f,
            Err(_) => return respond(conn, &Response::status(502)),
        };
    }
    // What the server has from where the device asked: a piece of it (206) or all of it (200).
    // Its length, as `Content-Range` says it, in a 206 and in a 416 (`bytes */total`).
    let length = first.header("content-range").and_then(|r| r.rsplit('/').next()?.trim().parse::<u64>().ok());
    let (total, mut piece, mut at) = match first.status {
        206 => match length {
            Some(total) => (total, first.body, from),
            None => return respond(conn, &Response::status(502)),
        },
        200 => (told.filter(|_| head_only).unwrap_or(first.body.len() as u64), first.body, 0),
        416 => (length.unwrap_or(0), Vec::new(), 0),
        status => return respond(conn, &Response::status(status)),
    };
    if let Some(n) = suffix {
        from = total.saturating_sub(n);
    }
    let partial = asked.is_some() || suffix.is_some();
    if from >= total && (total > 0 || partial) {
        let r = Response { status: 416, headers: vec![("Content-Range".into(), format!("bytes */{total}"))], body: Vec::new() };
        return respond(conn, &r);
    }
    let end = to.map_or(total.saturating_sub(1), |t| t.min(total.saturating_sub(1)));
    let kind = first.headers.iter().find(|(k, _)| k == "content-type").map_or("application/octet-stream", |(_, v)| v.as_str()).to_string();
    let (status, range) = match partial {
        true => (206, format!("Content-Range: bytes {from}-{end}/{total}\r\n")),
        false => (200, String::new()),
    };
    let dlna = request.dlna_headers(FILE_FEATURES);
    let head = format!(
        "HTTP/1.1 {status} {}\r\n{dlna}Content-Type: {kind}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n{range}Connection: close\r\n\r\n",
        reason(status),
        if total == 0 { 0 } else { end - from + 1 }
    );
    if conn.write_all(head.as_bytes()).is_err() || head_only || total == 0 {
        let _ = conn.shutdown(Shutdown::Both);
        return;
    }
    // No write timeout: a paused renderer stops reading but keeps the connection, and resumes where it
    // was. One that vanished leaves its writes unacknowledged, and TCP ends them after its retries.
    let mut next = from;
    while next <= end {
        // The part of the piece held that the device still needs.
        let skip = usize::try_from(next - at).unwrap_or(usize::MAX);
        let take = (piece.len().saturating_sub(skip) as u64).min(end - next + 1) as usize;
        if take == 0 {
            let piece_end = end.min(next.saturating_add(piece_size - 1));
            match piece_of(fetch, next, piece_end) {
                Ok(f) if f.status == 206 && !f.body.is_empty() => (piece, at) = (f.body, next),
                _ => break,
            }
            continue;
        }
        if conn.write_all(&piece[skip..skip + take]).is_err() {
            break;
        }
        next += take as u64;
    }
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

    /// A song of `n` bytes on a server that answers ranges (206) or ignores them (200); the ranges asked.
    fn song_server(n: usize, ranges: bool) -> (Fetch, Arc<std::sync::Mutex<Vec<String>>>) {
        let taken = |mut f: Fetched, most: Option<u64>| {
            f.body.truncate(most.map_or(usize::MAX, |m| m as usize));
            f
        };
        let song: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        let fetch: Fetch = Arc::new(move |range: &str, most: Option<u64>| {
            log.lock().unwrap().push(range.to_string());
            let kind = ("content-type".to_string(), "audio/mpeg".to_string());
            if !ranges {
                let length = ("content-length".to_string(), song.len().to_string());
                return Ok(taken(Fetched { status: 200, headers: vec![kind, length], body: song.clone() }, most));
            }
            let (from, to) = byte_range(range).unwrap();
            if from as usize >= song.len() {
                return Ok(Fetched { status: 416, headers: vec![("content-range".into(), format!("bytes */{}", song.len()))], body: Vec::new() });
            }
            let to = to.map_or(song.len() - 1, |t| (t as usize).min(song.len() - 1));
            let range = ("content-range".to_string(), format!("bytes {from}-{to}/{}", song.len()));
            Ok(taken(Fetched { status: 206, headers: vec![kind, range], body: song[from as usize..=to].to_vec() }, most))
        });
        (fetch, asked)
    }

    /// What a device gets asking `method` with `range` of the relayed song: the head and the body.
    fn ask(fetch: &Fetch, method: &str, range: Option<&str>) -> (String, Vec<u8>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut device = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (conn, _) = listener.accept().unwrap();
        let headers = range.map(|r| vec![("Range".to_string(), r.to_string())]).unwrap_or_default();
        let request = Request { method: method.into(), path: "/f/0".into(), query: None, headers, body: Vec::new(), http11: true };
        let fetch = fetch.clone();
        // Served as the door serves it, on a thread of its own: a song outgrows the socket's buffer.
        let serving = std::thread::spawn(move || relay(&fetch, &request, &conn, None));
        let mut answer = Vec::new();
        device.read_to_end(&mut answer).unwrap();
        serving.join().unwrap();
        let split = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        (String::from_utf8_lossy(&answer[..split]).into_owned(), answer[split..].to_vec())
    }

    #[test]
    fn a_relayed_song_is_served_as_a_file_server_serves_it() {
        let n = 3 * (1 << 20) + 12_345;
        let song: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
        let (fetch, asked) = song_server(n, true);

        // HEAD, which the server's API would refuse: what the song is, in one byte's fetch.
        let (head, body) = ask(&fetch, "HEAD", None);
        assert!(head.starts_with("HTTP/1.1 200 OK") && head.contains(&format!("Content-Length: {n}")) && head.contains("Content-Type: audio/mpeg") && head.contains("Accept-Ranges: bytes"), "{head}");
        assert!(body.is_empty());
        assert_eq!(asked.lock().unwrap().drain(..).collect::<Vec<_>>(), ["bytes=0-0"]);

        // The whole song, in pieces: a small first one, so the device starts at once.
        let (head, body) = ask(&fetch, "GET", None);
        assert!(head.starts_with("HTTP/1.1 200 OK") && head.contains(&format!("Content-Length: {n}")), "{head}");
        assert!(body == song);
        let pieces = asked.lock().unwrap().drain(..).collect::<Vec<_>>();
        assert_eq!(pieces, ["bytes=0-262143", "bytes=262144-1310719", "bytes=1310720-2359295", "bytes=2359296-3158072"], "256 KiB, then 1 MiB pieces up to the end");

        // A range from the middle, and one to the end (the renderer reads a song's tags there).
        let (head, body) = ask(&fetch, "GET", Some("bytes=1000-1999"));
        assert!(head.starts_with("HTTP/1.1 206") && head.contains("Content-Range: bytes 1000-1999/") && head.contains("Content-Length: 1000"), "{head}");
        assert!(body == song[1000..2000]);
        let (head, body) = ask(&fetch, "GET", Some(&format!("bytes={}-", n - 10)));
        assert!(head.contains(&format!("Content-Range: bytes {}-{}/{n}", n - 10, n - 1)), "{head}");
        assert!(body == song[n - 10..]);

        // Past its end.
        let (head, _) = ask(&fetch, "GET", Some(&format!("bytes={n}-")));
        assert!(head.starts_with("HTTP/1.1 416") && head.contains(&format!("Content-Range: bytes */{n}")), "{head}");
    }

    /// A server that fails for a moment mid-song: the device gets the whole song all the same.
    #[test]
    fn a_piece_that_fails_is_asked_for_again() {
        let n = 256 * 1024 + 5000;
        let (serve, _) = song_server(n, true);
        let attempts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = attempts.clone();
        let fetch: Fetch = Arc::new(move |range: &str, most: Option<u64>| {
            let mut attempts = log.lock().unwrap();
            attempts.push(range.to_string());
            if attempts.len() == 2 {
                return Err("the network changed".into());
            }
            serve(range, most)
        });
        let (head, body) = ask(&fetch, "GET", None);
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert_eq!(*attempts.lock().unwrap(), ["bytes=0-262143", "bytes=262144-267143", "bytes=262144-267143"]);
        assert!(body.into_iter().eq((0..n).map(|i| (i % 251) as u8)), "the whole song without a gap or repeat");
    }

    #[test]
    fn a_server_that_ignores_ranges_has_its_song_cut_here() {
        let song: Vec<u8> = (0..5000).map(|i| (i % 251) as u8).collect();
        let (fetch, asked) = song_server(5000, false);
        let (head, body) = ask(&fetch, "GET", Some("bytes=100-199"));
        assert!(head.starts_with("HTTP/1.1 206") && head.contains("Content-Range: bytes 100-199/5000"), "{head}");
        assert!(body == song[100..200]);
        let (head, body) = ask(&fetch, "GET", None);
        assert!(head.contains("Content-Length: 5000") && body == song, "{head}");
        assert_eq!(asked.lock().unwrap().drain(..).count(), 3, "sent whole, the short range's part first: {asked:?}");
        // A song far too long to hold: HEAD takes its length from the headers.
        let (fetch, asked) = song_server(5000, false);
        let light: Fetch = Arc::new(move |range: &str, most: Option<u64>| {
            assert!(most.is_some_and(|m| m <= FIRST_PIECE), "never all of it");
            fetch(range, most)
        });
        let (head, body) = ask(&light, "HEAD", None);
        assert!(head.contains("Content-Length: 5000") && body.is_empty(), "{head}");
        assert_eq!(asked.lock().unwrap().len(), 1);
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
            respond(&conn, &Response::status(200));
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
        let door = Door::open(Duration::ZERO, Box::new(|_, conn| respond(&conn, &Response::status(200)))).unwrap();
        let mut conn = TcpStream::connect(("127.0.0.1", door.port())).unwrap();
        conn.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        assert_eq!(conn.read(&mut [0; 1]).ok(), Some(0), "it waits for a request with no end");
    }
}
