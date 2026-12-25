//! Google Cast's own protocol (CASTV2) to a Chromecast: TLS to its port, each message a big-endian
//! length and a protobuf `CastMessage` whose payload is JSON. Only the fields nori uses are encoded:
//! the protocol version, source, destination, namespace and a UTF-8 payload.
//!
//! A connection is the socket, a lock on its TLS state, and a reader thread that waits in the socket's
//! read with no lock held and no timeout: a quiet device costs no wake. What it reads goes to the
//! caster's thread as [`Job::Heard`].

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::ClientConnection;

use super::Job;

pub(crate) const CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
pub(crate) const HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
pub(crate) const RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
pub(crate) const MEDIA: &str = "urn:x-cast:com.google.cast.media";
/// The receiver itself, which runs apps.
pub(crate) const PLATFORM: &str = "receiver-0";
pub(crate) const SENDER: &str = "sender-0";

/// The largest message nori takes: a Chromecast's are a few KiB.
const MAX_MESSAGE: usize = 64 * 1024;
const CONNECT_WAIT: Duration = Duration::from_secs(5);
const WRITE_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Message {
    pub(crate) source: String,
    pub(crate) destination: String,
    pub(crate) namespace: String,
    pub(crate) payload: String,
}

fn varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn field_text(out: &mut Vec<u8>, field: u64, text: &str) {
    varint(out, field << 3 | 2);
    varint(out, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}

/// `message` as it goes on the wire, its length first.
pub(crate) fn encode(message: &Message) -> Vec<u8> {
    let mut body = Vec::new();
    // protocol_version: CASTV2_1_0 (0).
    varint(&mut body, 1 << 3);
    varint(&mut body, 0);
    field_text(&mut body, 2, &message.source);
    field_text(&mut body, 3, &message.destination);
    field_text(&mut body, 4, &message.namespace);
    // payload_type: STRING (0).
    varint(&mut body, 5 << 3);
    varint(&mut body, 0);
    field_text(&mut body, 6, &message.payload);
    let mut out = (body.len() as u32).to_be_bytes().to_vec();
    out.extend(body);
    out
}

fn read_varint(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *bytes.get(*at)?;
        *at += 1;
        v |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

/// A `CastMessage`'s body (without its length); None if it is not one. Fields nori doesn't use are
/// skipped, a binary payload among them.
pub(crate) fn decode(bytes: &[u8]) -> Option<Message> {
    let mut m = Message { source: String::new(), destination: String::new(), namespace: String::new(), payload: String::new() };
    let mut at = 0;
    while at < bytes.len() {
        let key = read_varint(bytes, &mut at)?;
        match key & 7 {
            0 => {
                read_varint(bytes, &mut at)?;
            }
            2 => {
                let len = read_varint(bytes, &mut at)? as usize;
                let value = bytes.get(at..at.checked_add(len)?)?;
                at += len;
                let text = || String::from_utf8_lossy(value).into_owned();
                match key >> 3 {
                    2 => m.source = text(),
                    3 => m.destination = text(),
                    4 => m.namespace = text(),
                    6 => m.payload = text(),
                    _ => {}
                }
            }
            // 64- and 32-bit fields: none in a CastMessage, skipped all the same.
            1 => at = at.checked_add(8)?,
            5 => at = at.checked_add(4)?,
            _ => return None,
        }
    }
    (at == bytes.len()).then_some(m)
}

/// Takes whole messages off the front of `buffer`.
fn messages(buffer: &mut Vec<u8>) -> Result<Vec<Message>, String> {
    let mut out = Vec::new();
    while buffer.len() >= 4 {
        let len = u32::from_be_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;
        if len > MAX_MESSAGE {
            return Err(format!("a message of {len} bytes"));
        }
        if buffer.len() < 4 + len {
            break;
        }
        let body: Vec<u8> = buffer.drain(..4 + len).skip(4).collect();
        out.push(decode(&body).ok_or("not a CastMessage")?);
    }
    Ok(out)
}

/// An open connection to a Chromecast; closed when dropped.
pub(crate) struct Link {
    /// Which connection of the caster's this is: what it hears of an older one is not this one's.
    pub(crate) serial: u64,
    socket: TcpStream,
    tls: Arc<Mutex<ClientConnection>>,
}

impl Link {
    /// Connects to `at` over TLS; what the device says goes to `to` as connection `serial`'s.
    pub(crate) fn open(at: SocketAddr, serial: u64, to: Sender<Job>) -> Result<Link, String> {
        if !crate::lan::private(at.ip()) {
            return Err(format!("{at} is not on the LAN"));
        }
        let config = crate::sockets::lan_tls().map_err(|e| e.to_string())?;
        let mut socket = TcpStream::connect_timeout(&at, CONNECT_WAIT).map_err(|e| format!("{at}: {e}"))?;
        socket.set_nodelay(true).map_err(|e| e.to_string())?;
        socket.set_write_timeout(Some(WRITE_WAIT)).map_err(|e| e.to_string())?;
        let mut tls = ClientConnection::new(config, ServerName::IpAddress(at.ip().into())).map_err(|e| e.to_string())?;
        // The handshake waits a while for its answers; the reader after it waits as long as it takes.
        socket.set_read_timeout(Some(CONNECT_WAIT)).map_err(|e| e.to_string())?;
        while tls.is_handshaking() {
            tls.complete_io(&mut socket).map_err(|e| format!("TLS: {e}"))?;
        }
        socket.set_read_timeout(None).map_err(|e| e.to_string())?;
        let tls = Arc::new(Mutex::new(tls));
        let reader = (socket.try_clone().map_err(|e| e.to_string())?, tls.clone());
        std::thread::Builder::new().name("nori-cast-read".into()).spawn(move || read(reader.0, reader.1, serial, to)).map_err(|e| e.to_string())?;
        Ok(Link { serial, socket, tls })
    }

    pub(crate) fn send(&self, namespace: &str, destination: &str, payload: &serde_json::Value) -> Result<(), String> {
        let message = Message { source: SENDER.into(), destination: destination.into(), namespace: namespace.into(), payload: payload.to_string() };
        let mut tls = self.tls.lock().unwrap_or_else(PoisonError::into_inner);
        tls.writer().write_all(&encode(&message)).map_err(|e| e.to_string())?;
        let mut socket = &self.socket;
        while tls.wants_write() {
            tls.write_tls(&mut socket).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // The reader's read ends with it.
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

/// Reads until the connection closes; each message, then the close, goes to the caster's thread.
fn read(mut socket: TcpStream, tls: Arc<Mutex<ClientConnection>>, serial: u64, to: Sender<Job>) {
    let (mut raw, mut plain, mut buffer) = ([0u8; 16 * 1024], [0u8; 16 * 1024], Vec::new());
    let why = loop {
        let n = match socket.read(&mut raw) {
            Ok(0) => break "closed".to_string(),
            Ok(n) => n,
            Err(e) => break e.to_string(),
        };
        let mut conn = tls.lock().unwrap_or_else(PoisonError::into_inner);
        let mut fed = &raw[..n];
        let taken: Result<(), String> = (|| {
            // Once the device has said goodbye, TLS takes nothing of what follows.
            while !fed.is_empty() && conn.read_tls(&mut fed).map_err(|e| e.to_string())? > 0 {
                conn.process_new_packets().map_err(|e| e.to_string())?;
            }
            loop {
                match conn.reader().read(&mut plain) {
                    Ok(0) => return Err("closed".into()),
                    Ok(n) => buffer.extend_from_slice(&plain[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
                    Err(e) => return Err(e.to_string()),
                }
            }
        })();
        // An answer TLS owes the device (a key update) goes out at once.
        let mut out = &socket;
        while conn.wants_write() {
            if conn.write_tls(&mut out).is_err() {
                break;
            }
        }
        drop(conn);
        if let Err(e) = taken {
            break e;
        }
        match messages(&mut buffer) {
            Ok(heard) => {
                for m in heard {
                    if to.send(Job::Heard(serial, m)).is_err() {
                        return;
                    }
                }
            }
            Err(e) => break e,
        }
    };
    nori_model::alog::info(&format!("nori.chromecast: connection {serial} ends: {why}"));
    let _ = to.send(Job::Closed(serial));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(payload: &str) -> Message {
        Message { source: SENDER.into(), destination: PLATFORM.into(), namespace: RECEIVER.into(), payload: payload.into() }
    }

    #[test]
    fn a_message_reads_back_as_it_was_written() {
        let m = message(r#"{"type":"LAUNCH","appId":"CC1AD845","requestId":1}"#);
        let wire = encode(&m);
        assert_eq!(u32::from_be_bytes(wire[..4].try_into().unwrap()) as usize, wire.len() - 4);
        let mut buffer = wire.clone();
        assert_eq!(messages(&mut buffer), Ok(vec![m]));
        assert!(buffer.is_empty());
    }

    /// TLS takes nothing after the device's goodbye: more bytes behind it close the connection, not its
    /// reader's rest.
    #[test]
    fn bytes_after_the_device_s_goodbye_close_the_connection() {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(include_bytes!("../../tests/data/tls-key.der").to_vec()));
        let cert = CertificateDer::from(include_bytes!("../../tests/data/tls-cert.der").to_vec());
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(vec![cert], key).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut tls = rustls::ServerConnection::new(Arc::new(config)).unwrap();
            while tls.is_handshaking() {
                tls.complete_io(&mut c).unwrap();
            }
            tls.send_close_notify();
            let mut last = Vec::new();
            while tls.wants_write() {
                tls.write_tls(&mut last).unwrap();
            }
            last.extend([0; 12 << 10]);
            c.write_all(&last).unwrap();
            // Open until nori leaves: only the goodbye ends it.
            while c.read(&mut [0; 64]).is_ok_and(|n| n > 0) {}
        });
        let (to, heard) = std::sync::mpsc::channel();
        let _link = Link::open(at, 7, to).unwrap();
        assert!(matches!(heard.recv_timeout(nori_testdir::STUCK), Ok(Job::Closed(7))));
    }

    /// The bytes of a known message, as Google's protobuf writes them.
    #[test]
    fn the_wire_is_protobufs() {
        let m = Message { source: "a".into(), destination: "b".into(), namespace: "c".into(), payload: "{}".into() };
        assert_eq!(encode(&m), [0, 0, 0, 17, 0x08, 0, 0x12, 1, b'a', 0x1a, 1, b'b', 0x22, 1, b'c', 0x28, 0, 0x32, 2, b'{', b'}']);
    }

    #[test]
    fn messages_are_taken_whole_however_they_come() {
        let (a, b) = (message("{\"type\":\"PING\"}"), message(&"x".repeat(300)));
        let wire: Vec<u8> = [encode(&a), encode(&b)].concat();
        let mut buffer = Vec::new();
        let mut heard = Vec::new();
        for chunk in wire.chunks(7) {
            buffer.extend_from_slice(chunk);
            heard.extend(messages(&mut buffer).unwrap());
        }
        assert_eq!(heard, [a, b]);
    }

    #[test]
    fn unknown_fields_are_skipped_and_junk_is_refused() {
        let mut body = encode(&message("{}"))[4..].to_vec();
        // payload_binary (7), and a 64-bit field 9.
        body.extend([0x3a, 2, 1, 2, 0x49, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(decode(&body).map(|m| m.payload), Some("{}".into()));
        assert_eq!(decode(&[0x12, 9, b'a']), None);
        let mut huge = ((MAX_MESSAGE + 1) as u32).to_be_bytes().to_vec();
        assert!(messages(&mut huge).is_err());
    }
}
