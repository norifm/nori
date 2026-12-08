//! A remote stopped while the desktop's transport holds a jam's relay poll, against a relay on this machine
//! that answers a first poll at once and holds the later ones for as long as the client keeps them.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

use nori_core::client::{Client, NetProfile};
use nori_core::remote::wire::{DeviceKind, Op};
use nori_core::remote::{Remote, RemoteMe, RemotePlayer, RemoteShown};
use nori_core::transport::{Exchange, Network, Transport, TransportError, TransportResponse};
use nori_core::{Core, ServerConfig};
use nori_http::Http;
use nori_testdir::STUCK;

#[derive(Debug, PartialEq)]
enum Heard {
    /// A poll arrived that the relay holds.
    Held,
    /// The client hung up a held poll.
    HungUp,
}

/// Reads up to the end of a request's head.
fn head(c: &mut TcpStream) -> Option<String> {
    let mut got = Vec::new();
    let mut b = [0; 1];
    while !got.ends_with(b"\r\n\r\n") {
        if c.read(&mut b).ok()? == 0 {
            return None;
        }
        got.push(b[0]);
    }
    Some(String::from_utf8_lossy(&got).into_owned())
}

fn exchange(mut c: TcpStream, heard: Sender<Heard>) {
    let Some(head) = head(&mut c) else { return };
    if head.contains("hold=1") {
        let _ = heard.send(Heard::Held);
        // Holds until the client hangs up.
        while c.read(&mut [0; 64]).is_ok_and(|n| n > 0) {}
        let _ = heard.send(Heard::HungUp);
        return;
    }
    let body = r#"{"seq":1,"you":"me","rooms":[],"events":[]}"#;
    let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

fn relay(heard: Sender<Heard>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in listener.incoming().flatten() {
            let heard = heard.clone();
            std::thread::spawn(move || exchange(c, heard));
        }
    });
    port
}

/// How a held poll ended for the client.
#[derive(Debug, PartialEq)]
enum Ended {
    /// It came back: answered, or failed on its own timeout.
    Returned,
    /// The client gave it up before it came back.
    GivenUp,
}

/// [`Http`] telling how each held poll ended, its own timeout longer than the test waits.
struct Watched {
    http: Arc<Http>,
    ended: Mutex<Sender<Ended>>,
}

/// Says [`Ended::GivenUp`] when dropped before [`Polling::returned`].
struct Polling<'a>(Option<&'a Mutex<Sender<Ended>>>);

impl Polling<'_> {
    fn returned(mut self) {
        let _ = self.0.take().map(|to| to.lock().unwrap().send(Ended::Returned));
    }
}

impl Drop for Polling<'_> {
    fn drop(&mut self) {
        let _ = self.0.take().map(|to| to.lock().unwrap().send(Ended::GivenUp));
    }
}

#[async_trait::async_trait]
impl Transport for Watched {
    async fn get(&self, url: String, timeout_ms: u32) -> Result<TransportResponse, TransportError> {
        self.send(Exchange { url, timeout_ms, ..Default::default() }).await
    }

    async fn send(&self, mut request: Exchange) -> Result<TransportResponse, TransportError> {
        let held = request.url.contains("hold=1");
        if held {
            request.timeout_ms = 10 * STUCK.as_millis() as u32;
        }
        let polling = Polling(held.then_some(&self.ended));
        let answer = self.http.send(request).await;
        polling.returned();
        answer
    }

    fn address_changed(&self) {}

    fn network(&self) -> Network {
        Network::Unmetered
    }
}

struct Nothing;

impl RemotePlayer for Nothing {
    fn apply(&self, _: Op) {}
}

impl RemoteShown for Nothing {
    fn marks_changed(&self) {}

    fn changed(&self) {}
    fn jam_ended(&self, _: Option<String>) {}
}

#[test]
fn stopping_ends_a_held_poll_at_once() {
    let (heard_to, heard) = channel();
    let url = format!("http://127.0.0.1:{}", relay(heard_to));
    let core = Core::new(String::new(), "held".into(), Default::default()).unwrap();
    core.configure(ServerConfig { url: url.clone(), user: "ann".into(), password: "pw".into(), ..Default::default() }).unwrap();
    let (ended_to, ended) = channel();
    let client = Client::new(core, Arc::new(Watched { http: Http::new(), ended: Mutex::new(ended_to) }), Default::default());
    client.set_profile(NetProfile { url, ..Default::default() });
    let remote = Remote::new(client, RemoteMe { name: "Desk".into(), kind: DeviceKind::Desktop }, Arc::new(Nothing), Arc::new(Nothing), None, None);
    remote.clone().watch(true);
    assert_eq!(heard.recv_timeout(STUCK), Ok(Heard::Held));

    // The relay never answers the held poll, and its timeout is longer than the test waits: only being
    // given up ends it.
    let (done_to, done) = channel();
    std::thread::spawn(move || {
        remote.stop();
        let _ = done_to.send(());
    });
    assert!(done.recv_timeout(STUCK).is_ok(), "stopped");
    assert_eq!(ended.recv_timeout(STUCK), Ok(Ended::GivenUp), "stopping gave the held poll up");
    assert_eq!(heard.recv_timeout(STUCK), Ok(Heard::HungUp), "the request ended");
}
