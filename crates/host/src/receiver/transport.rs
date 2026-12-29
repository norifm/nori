//! Each connection owns its queues. Dropping it cancels even a pending handshake and
//! discards unread frames before a replacement can use the same channel number.

use std::future::pending;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::{protocol::WebSocketConfig, Message};
use url::Url;

const DEADLINE: Duration = Duration::from_secs(8);
// A server can send an entire queue in one message. Keep only a few ahead of the receiver.
const MAX_MESSAGE: usize = 8 << 20;
const MAX_SEND: usize = 512 << 10;
const OUTBOX: usize = 16;

#[derive(Debug)]
pub(super) enum Frame {
    Opened(u8),
    Text(u8, String),
    Binary(u8, Bytes),
    Closed(u8),
}

struct Outgoing {
    text: String,
    last: bool,
}

struct Socket {
    task: JoinHandle<()>,
    outgoing: mpsc::Sender<Outgoing>,
    incoming: mpsc::Receiver<Frame>,
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) struct Transport {
    base: Url,
    sockets: [Option<Socket>; 2],
}

impl Transport {
    pub(super) fn new(address: &str) -> Result<Self, String> {
        let address = address.trim();
        let address = if address.contains("://") { address.to_owned() } else { format!("https://{address}") };
        let invalid = "invalid receiver server address";
        let mut base = Url::parse(&address).map_err(|_| invalid)?;
        if !base.has_host() || !base.username().is_empty() || base.password().is_some() || base.query().is_some() || base.fragment().is_some() {
            return Err(invalid.into());
        }
        let scheme = match base.scheme() {
            "http" => "ws",
            "https" => "wss",
            _ => return Err(invalid.into()),
        };
        base.set_scheme(scheme).map_err(|_| invalid)?;
        Ok(Self { base, sockets: [None, None] })
    }

    fn endpoint(&self, path: &str) -> Result<String, String> {
        let invalid = "invalid receiver socket path";
        if !path.starts_with('/') || path.starts_with("//") || path.contains(['\\', '#']) || path.chars().any(char::is_control) {
            return Err(invalid.into());
        }
        // Only change the path and query. URL resolution of a leading slash would lose
        // a reverse proxy's prefix, and a network-path reference could change the host.
        let (path, query) = path.split_once('?').map_or((path, None), |(p, q)| (p, Some(q)));
        let prefix = self.base.path().trim_end_matches('/');
        let mut url = self.base.clone();
        url.set_path(&format!("{prefix}{path}"));
        url.set_query(query);
        // set_path normalizes dot segments, including percent-encoded ones.
        if !url.path().starts_with(&format!("{prefix}/")) {
            return Err(invalid.into());
        }
        Ok(url.into())
    }

    pub(super) fn connect(&mut self, channel: u8, path: String) -> Result<(), String> {
        let url = self.endpoint(&path)?;
        let slot = self.sockets.get_mut(channel as usize).ok_or("invalid receiver channel")?;
        let (outgoing, commands) = mpsc::channel(OUTBOX);
        let (events, incoming) = mpsc::channel(2);
        let task = tokio::spawn(run(channel, url, commands, events));
        *slot = Some(Socket { task, outgoing, incoming });
        Ok(())
    }

    pub(super) fn send(&mut self, channel: u8, text: String) -> Result<(), String> {
        let socket = self.sockets.get(channel as usize).and_then(Option::as_ref).ok_or("receiver channel is not connected")?;
        if text.len() > MAX_SEND {
            return Err("receiver message too large".into());
        }
        socket.outgoing.try_send(Outgoing { text, last: false }).map_err(|e| e.to_string())
    }

    /// Give an established socket a brief chance to flush a protocol goodbye.
    /// Drain incoming frames so a full audio inbox cannot stall the writer.
    pub(super) async fn finish(&mut self, channel: u8, text: String) {
        let Some(socket) = self.sockets.get_mut(channel as usize).and_then(Option::as_mut) else { return };
        if text.len() <= MAX_SEND && socket.outgoing.try_send(Outgoing { text, last: true }).is_ok() {
            let _ = timeout(Duration::from_millis(250), async { while socket.incoming.recv().await.is_some() {} }).await;
        }
    }

    pub(super) fn disconnect(&mut self) {
        self.sockets = [None, None];
    }

    pub(super) async fn next(&mut self) -> Frame {
        // recv is cancellation-safe. Only retire a socket once all its frames have
        // been delivered, including when its task exited during the handshake.
        async fn receive(slot: &mut Option<Socket>, channel: u8) -> Frame {
            let Some(socket) = slot else { return pending().await };
            if let Some(frame) = socket.incoming.recv().await {
                return frame;
            }
            *slot = None;
            Frame::Closed(channel)
        }

        let [first, second] = &mut self.sockets;
        tokio::select! {
            frame = receive(first, 0) => frame,
            frame = receive(second, 1) => frame,
        }
    }
}

async fn run(channel: u8, url: String, mut commands: mpsc::Receiver<Outgoing>, events: mpsc::Sender<Frame>) {
    let config = WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
    // A single handshake. A redirect is a failure, even to another URL on this server.
    let connect = connect_async_with_config(url, Some(config), true);
    let Ok(Ok((mut socket, _))) = timeout(DEADLINE, connect).await else { return };
    if events.send(Frame::Opened(channel)).await.is_err() {
        return;
    }
    loop {
        let frame = tokio::select! {
            command = commands.recv() => {
                let Some(Outgoing { text, last }) = command else { return };
                if !matches!(timeout(DEADLINE, socket.send(Message::text(text))).await, Ok(Ok(()))) || last {
                    return;
                }
                continue;
            }
            message = socket.next() => match message {
                Some(Ok(Message::Text(text))) => Frame::Text(channel, text.to_string()),
                Some(Ok(Message::Binary(bytes))) => Frame::Binary(channel, bytes),
                Some(Ok(Message::Ping(_))) => {
                    // tungstenite queued the pong while reading the ping.
                    if !matches!(timeout(DEADLINE, socket.flush()).await, Ok(Ok(()))) {
                        return;
                    }
                    continue;
                }
                Some(Ok(Message::Pong(_) | Message::Frame(_))) => continue,
                Some(Ok(Message::Close(_))) => {
                    let _ = timeout(DEADLINE, socket.flush()).await;
                    return;
                }
                _ => return,
            }
        };
        if events.send(frame).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::{
        handshake::server::{Request, Response},
        http,
    };
    use tokio_tungstenite::{accept_async, accept_hdr_async};

    #[test]
    fn endpoints_stay_under_the_profile() {
        let t = Transport::new(" https://music.example:8443/proxy/ ").unwrap();
        assert_eq!(t.endpoint("/ws?a=b").unwrap(), "wss://music.example:8443/proxy/ws?a=b");
        let local = Transport::new("http://[::1]:8095").unwrap();
        assert_eq!(local.endpoint("/audio").unwrap(), "ws://[::1]:8095/audio");
        assert_eq!(Transport::new("music.example").unwrap().endpoint("/ws").unwrap(), "wss://music.example/ws");
        for path in ["", "ws", "//other", "wss://other", "/\\other", "/../ws", "/%2E%2e/ws", "/x#y", "/x\r\n"] {
            assert!(t.endpoint(path).is_err(), "{path:?}");
        }
        for address in ["", "ftp://server", "http://user:pw@server", "https://server?q", "https://server#x"] {
            assert!(Transport::new(address).is_err(), "{address:?}");
        }
    }

    async fn pair() -> (Transport, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let t = Transport::new(&format!("http://{}/music", listener.local_addr().unwrap())).unwrap();
        (t, listener)
    }

    #[tokio::test]
    async fn blocked_handshake_does_not_hold_up_the_other_channel() {
        timeout(DEADLINE, async {
            let (mut t, listener) = pair().await;
            t.connect(0, "/api".into()).unwrap();
            let (blocked, _) = listener.accept().await.unwrap();
            t.connect(1, "/audio".into()).unwrap();
            let mut socket = accept_async(listener.accept().await.unwrap().0).await.unwrap();
            assert!(matches!(t.next().await, Frame::Opened(1)));
            // A timer or a command can cancel next() at any point.
            assert!(t.next().now_or_never().is_none());
            t.send(1, "start".into()).unwrap();
            assert_eq!(socket.next().await.unwrap().unwrap(), Message::text("start"));
            socket.send(Message::Ping(Bytes::from_static(b"ping"))).await.unwrap();
            assert_eq!(socket.next().await.unwrap().unwrap(), Message::Pong(Bytes::from_static(b"ping")));
            socket.send(Message::text("ready")).await.unwrap();
            socket.send(Message::binary(&b"pcm"[..])).await.unwrap();
            socket.close(None).await.unwrap();
            assert!(matches!(t.next().await, Frame::Text(1, text) if text == "ready"));
            assert!(matches!(t.next().await, Frame::Binary(1, data) if data.as_ref() == b"pcm"));
            assert!(matches!(t.next().await, Frame::Closed(1)));
            assert!(t.next().now_or_never().is_none());
            drop(blocked);
            assert!(matches!(t.next().await, Frame::Closed(0)));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn disconnect_discards_both_inboxes_and_cancels_pending_io() {
        timeout(DEADLINE, async {
            let (mut t, listener) = pair().await;
            assert!(t.connect(2, "/ws".into()).is_err());
            assert!(t.send(0, "offline".into()).is_err());
            for channel in [0, 1] {
                t.connect(channel, "/ws".into()).unwrap();
                for _ in 0..OUTBOX {
                    t.send(channel, "queued".into()).unwrap();
                }
                assert!(t.send(channel, "overflow".into()).is_err());
                let mut socket = accept_async(listener.accept().await.unwrap().0).await.unwrap();
                // A sent command proves that Opened was queued, without consuming it.
                assert_eq!(socket.next().await.unwrap().unwrap(), Message::text("queued"));
            }
            t.disconnect();
            assert!(t.next().now_or_never().is_none());
            t.connect(0, "/new".into()).unwrap();
            let (blocked, _) = listener.accept().await.unwrap();
            t.disconnect();
            // The request may already be buffered and the response write can succeed
            // before TCP reports that the client has gone away.
            if let Ok(mut socket) = accept_async(blocked).await {
                assert!(matches!(socket.next().await, None | Some(Err(_))));
            }
            assert!(t.next().now_or_never().is_none());
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn goodbye_reaches_a_busy_socket_before_teardown() {
        timeout(DEADLINE, async {
            let (mut t, listener) = pair().await;
            t.connect(1, "/audio".into()).unwrap();
            let mut socket = accept_async(listener.accept().await.unwrap().0).await.unwrap();
            assert!(matches!(t.next().await, Frame::Opened(1)));
            for _ in 0..5 {
                socket.send(Message::text("unread")).await.unwrap();
            }
            t.finish(1, "goodbye".into()).await;
            drop(t);
            assert_eq!(socket.next().await.unwrap().unwrap(), Message::text("goodbye"));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn redirects_end_the_handshake() {
        timeout(DEADLINE, async {
            let (mut t, listener) = pair().await;
            t.connect(0, "/ws".into()).unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let location = format!("ws://{}/other", listener.local_addr().unwrap());
            let redirect = |req: &Request, _: Response| {
                assert_eq!(req.uri().path(), "/music/ws");
                Err(http::Response::builder().status(302).header("Location", location).body(None).unwrap())
            };
            assert!(accept_hdr_async(stream, redirect).await.is_err());
            assert!(matches!(t.next().await, Frame::Closed(0)));
        })
        .await
        .unwrap();
    }
}
