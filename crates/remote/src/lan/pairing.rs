//! The door of a device waiting to be paired, open only while its code shows: what pairing's messages
//! travel through between two devices on one network without the sync server, and the other device's
//! side of it ([`pairing_exchange`]). It admits anyone: pairing's messages are made to cross a relay
//! nobody trusts, and both users compare the words. Native only.

use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::door::{read_request, wake, ACCEPT_PAUSE};
use super::{pack_frames, unpack_frames};

/// What the door answers pairing's messages with.
pub type Answerer = Box<dyn Fn(Vec<Vec<u8>>) -> Vec<Vec<u8>> + Send + Sync>;

/// The path pairing's messages are posted to.
const PATH: &str = "/pair";

/// Connections served at once: two devices pairing need one; the rest are closed unread.
const MAX_CONNECTIONS: usize = 4;

/// The longest a connection waits for the other side to read or write.
const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// The longest the other device waits to reach one of the door's addresses.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// The most bytes of pairing's messages in one request or answer: a few small payloads.
const BODY_MOST: usize = 64 << 10;

struct Shared {
    answer: Answerer,
    closed: AtomicBool,
    live: AtomicUsize,
}

/// The listener; it closes when dropped. Its thread blocks in `accept`.
pub struct PairingDoor {
    port: u16,
    shared: Arc<Shared>,
}

impl PairingDoor {
    /// Listens on every interface, on a port the system picks, answering with `answer`.
    pub fn open(answer: Answerer) -> std::io::Result<PairingDoor> {
        let listener = TcpListener::bind(("0.0.0.0", 0))?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared { answer, closed: AtomicBool::new(false), live: AtomicUsize::new(0) });
        let s = shared.clone();
        std::thread::Builder::new().name("nori-pair-door".into()).spawn(move || {
            for conn in listener.incoming() {
                if s.closed.load(Ordering::Acquire) {
                    break;
                }
                let Ok(conn) = conn else {
                    std::thread::sleep(ACCEPT_PAUSE);
                    continue;
                };
                if s.live.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                    s.live.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let served = std::thread::Builder::new().name("nori-pair-in".into()).spawn({
                    let s = s.clone();
                    move || {
                        serve(&s, conn);
                        s.live.fetch_sub(1, Ordering::AcqRel);
                    }
                });
                if served.is_err() {
                    s.live.fetch_sub(1, Ordering::AcqRel);
                }
            }
        })?;
        Ok(PairingDoor { port, shared })
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for PairingDoor {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        // Wakes the accepting thread so it sees the door closed. Whoever closes it is showing a pairing's next
        // step: it waits a second at most, though a firewall holds the connection.
        wake(&SocketAddr::from(([127, 0, 0, 1], self.port)));
    }
}

fn serve(s: &Shared, conn: TcpStream) {
    let _ = conn.set_read_timeout(Some(IO_TIMEOUT));
    let _ = conn.set_write_timeout(Some(IO_TIMEOUT));
    let Ok(mut out) = conn.try_clone() else { return };
    let mut reader = BufReader::new(conn);
    let (status, body) = match read_request(&mut reader) {
        _ if s.closed.load(Ordering::Acquire) => ("410 Gone", Vec::new()),
        Some((method, target, body, _)) if method == "POST" && target == PATH && body.len() <= BODY_MOST => match unpack_frames(&body) {
            Ok(said) => match pack_frames(&(s.answer)(said)) {
                Ok(answer) if answer.len() <= BODY_MOST => ("200 OK", answer),
                _ => ("500 Internal Server Error", Vec::new()),
            },
            Err(_) => ("400 Bad Request", Vec::new()),
        },
        Some(_) => ("404 Not Found", Vec::new()),
        None => return,
    };
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: application/msgpack\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    let _ = out.write_all(head.as_bytes()).and_then(|_| out.write_all(&body));
    let _ = out.shutdown(Shutdown::Both);
}

/// Posts `payloads` to the pairing door at the first of `doors` that answers, and returns its answer;
/// None when none does. Blocks for a few seconds at most per door.
pub fn pairing_exchange(doors: &[SocketAddr], payloads: &[Vec<u8>]) -> Option<Vec<Vec<u8>>> {
    let body = pack_frames(payloads).ok()?;
    if body.len() > BODY_MOST {
        return None;
    }
    doors.iter().find_map(|door| exchange_with(*door, &body))
}

fn exchange_with(door: SocketAddr, body: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut conn = TcpStream::connect_timeout(&door, CONNECT_TIMEOUT).ok()?;
    conn.set_read_timeout(Some(IO_TIMEOUT)).ok()?;
    conn.set_write_timeout(Some(IO_TIMEOUT)).ok()?;
    let head = format!("POST {PATH} HTTP/1.1\r\nHost: {door}\r\nContent-Type: application/msgpack\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    conn.write_all(head.as_bytes()).ok()?;
    conn.write_all(body).ok()?;
    let (status, answer) = read_response(&mut BufReader::new(conn))?;
    (status == 200).then(|| unpack_frames(&answer).ok()).flatten()
}

/// The status and body of an answer, at most [`BODY_MOST`] bytes of it.
fn read_response(r: &mut impl BufRead) -> Option<(u16, Vec<u8>)> {
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let status = line.split_whitespace().nth(1)?.parse().ok()?;
    let mut length = None;
    loop {
        line.clear();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let h = line.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse::<usize>().ok();
            }
        }
    }
    let length = length.filter(|l| *l <= BODY_MOST)?;
    let mut body = vec![0; length];
    r.read_exact(&mut body).ok()?;
    Some((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    #[test]
    fn a_pairing_door_answers_the_messages_posted_to_it() {
        let door = PairingDoor::open(Box::new(|said| said.into_iter().map(|mut p| { p.reverse(); p }).collect())).unwrap();
        let unused = TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap();
        let answer = pairing_exchange(&[unused, at(door.port())], &[vec![1, 2, 3], vec![]]);
        assert_eq!(answer, Some(vec![vec![3, 2, 1], vec![]]), "a door that is not there is passed over");
        let welcome = vec![vec![0xff; 60 << 10]];
        assert!(pairing_exchange(&[at(door.port())], &welcome).as_ref() == Some(&welcome), "a full-sized welcome fits both ways");
        assert_eq!(pairing_exchange(&[at(door.port())], &[vec![0; BODY_MOST]]), None, "too much for a pairing");
        let port = door.port();
        drop(door);
        assert_eq!(pairing_exchange(&[at(port)], &[vec![1]]), None, "closed with the code");
        assert_eq!(pairing_exchange(&[], &[vec![1]]), None);
    }
}
