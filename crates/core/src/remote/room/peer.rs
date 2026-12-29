//! An admitted listener asks for one range at a time over an ordered WebRTC data channel.
//! Only the offer and answer go through the room. Dropping membership drops the connection.
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
use native::Link;
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_arch = "wasm32")]
use browser::Link;

use super::{GuestLock, HostSource, JamSaid, Remote, RoomJam, Way};
use crate::client::Client;
use futures_channel::{mpsc, oneshot};
use futures_util::{future::{select, Either}, StreamExt};
use nori_remote::jam::By;
use nori_tasks::Tasks;
use nori_time::Duration;
use std::sync::{Arc, Weak};

const STUN: &str = match option_env!("NORI_JAM_STUN") {
    Some(server) => server,
    None => "stun:stun.cloudflare.com:3478",
};
const FRAME: usize = 16 * 1024;
pub(super) const PART: usize = 256 * 1024;
const MAX_SDP: usize = 32 * 1024;
const OPEN: Duration = Duration::from_secs(14);
const IDLE: Duration = Duration::from_secs(90);
const UNAVAILABLE: u32 = u32::MAX;
const DENIED: u32 = u32::MAX - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerFailure { Denied, Unavailable }

pub(super) type Part = Result<(Vec<u8>, Option<u64>), PeerFailure>;
const PREFIX: &str = "nori-peer:";

enum Event {
    Description(String),
    Ready,
    Data(Vec<u8>),
}

struct Read {
    seq: u64,
    from: u64,
    reply: oneshot::Sender<Part>,
}

pub(in crate::remote) struct Peer {
    pub(super) member: String,
    id: u64,
    answer: Option<oneshot::Sender<String>>,
    reads: mpsc::Sender<Read>,
    generation: Arc<()>,
    _stop: oneshot::Sender<()>,
}

/// Local handle for a guest loader. The URL is never sent to an HTTP transport.
#[derive(Clone)]
pub struct PeerSong {
    remote: Weak<Remote>,
    room: Weak<dyn nori_sync::JamRoom>,
    relay: bool,
    total: Arc<std::sync::OnceLock<u64>>,
    seq: u64,
}

impl Client {
    pub fn peer_song(&self, url: &str) -> Option<PeerSong> {
        let path = url.strip_prefix(PREFIX)?;
        let relay = path.starts_with("relay/");
        let seq = path.strip_prefix("relay/").unwrap_or(path).parse().ok()?;
        let remote = self.core.remote.lock().upgrade()?;
        let i = remote.inner.lock();
        let r = i.room_jam.as_ref().filter(|r| !r.hosts())?;
        let state = i.joined()?.1?.state.as_ref()?;
        let entry = state.entries.iter().find(|e| e.sequence == Some(seq))?;
        if r.given.get(&entry.id) != Some(if relay { &Way::Relay } else { &Way::Peer }) { return None }
        Some(PeerSong { relay, total: Default::default(), remote: Arc::downgrade(&remote), room: Arc::downgrade(&r.room), seq })
    }
}

impl PeerSong {
    pub fn blocking_read(&self, from: u64, cancel: impl FnOnce(Box<dyn FnOnce() + Send>)) -> Part {
        let (stop, stopped) = futures_util::future::AbortHandle::new_pair();
        cancel(Box::new(move || stop.abort()));
        crate::transport::block_on(futures_util::future::Abortable::new(self.read(from), stopped)).unwrap_or(Err(PeerFailure::Unavailable))
    }

    /// Opening a stream is lazy. Joining or requesting a song never initiates ICE.
    pub async fn read(&self, from: u64) -> Part {
        if self.relay {
            let remote = self.remote.upgrade().ok_or(PeerFailure::Unavailable)?;
            let part = remote.relay_read(&self.room, self.seq, from).await.ok_or(PeerFailure::Unavailable)?;
            if part.1.is_some_and(|n| *self.total.get_or_init(|| n) != n) { return Err(PeerFailure::Unavailable) }
            return Ok(part);
        }
        let part = self.request(from).await.unwrap_or(Err(PeerFailure::Unavailable));
        if matches!(part, Err(PeerFailure::Denied)) {
            // A guest may already be loading the following song while the host
            // still reports the previous one. A permanent refusal would skip it.
            let remote = self.remote.upgrade().ok_or(PeerFailure::Unavailable)?;
            let i = remote.inner.lock();
            let current = i.joined().and_then(|(_, host)| {
                let state = host?.state.as_ref()?;
                state.entries.iter().find(|e| Some(e.index) == state.index)?.sequence
            });
            if current != Some(self.seq) { return Err(PeerFailure::Unavailable) }
        }
        part
    }

    async fn request(&self, from: u64) -> Option<Part> {
        let remote = self.remote.upgrade()?;
        let (reply, result) = oneshot::channel();
        let mut reads = {
            let mut i = remote.inner.lock();
            if i.listening() != crate::remote::Listening::Playing { return None }
            let music = i.joined()?.1?.state.as_ref()?.jam.as_ref()?.music.as_ref()?;
            let lock = GuestLock::from_text(music.peer.as_deref()?)?;
            let r = i.room_jam.as_mut().filter(|r| r.inside && r.peer_consent == Some(true) && Weak::ptr_eq(&self.room, &Arc::downgrade(&r.room)))?;
            let host = r.host?;
            let peer = r.peers.entry(host).or_insert_with(|| {
                let id = remote.peer_number();
                remote.start_peer(host, String::new(), id, Side::Guest(lock))
            });
            peer.reads.clone()
        };
        // One slot per live producer. A far seek can cancel a loader even during negotiation.
        reads.try_send(Read { seq: self.seq, from, reply }).ok()?;
        let tasks = remote.tasks.clone();
        drop(remote);
        match select(result, tasks.sleep(Duration::from_secs(30))).await {
            Either::Left((Ok(part), _)) => Some(part),
            _ => None,
        }
    }
}

enum Side {
    Guest(GuestLock),
    Host(String),
}

struct Connection {
    remote: Weak<Remote>,
    number: u32,
    id: u64,
    tasks: Arc<dyn Tasks>,
    generation: Arc<()>,
}

impl RoomJam {
    pub(in crate::remote) fn stop_peer_wait(&mut self) {
        self.peer_prompt = false;
        self.peer_wait = None;
        self.requested_peer = false;
    }
}

impl Remote {
    /// Called only after the resolver has exhausted other routes. A permission request
    /// contains no ICE candidates and cannot start discovery on either device.
    pub(super) fn wait_for_peer(&self, music: &super::JamMusic, id: &str) -> bool {
        let mut i = self.inner.lock();
        if i.listening() != crate::remote::Listening::Playing { return true }
        let current = i.joined().and_then(|(_, host)| super::super::song_at(host?.state.as_ref()?)) == Some(id);
        let Some(r) = i.room_jam.as_mut().filter(|r| r.inside) else { return true };
        if r.peer_consent == Some(true) && music.peer.is_some() { return false }
        if !current || r.host.is_none() { return true }
        if r.peer_consent == Some(false) { return true }
        r.peer_wait = Some(id.to_owned());
        if r.peer_consent.is_none() {
            if !r.peer_prompt {
                r.peer_prompt = true;
                drop(i);
                self.shown.changed();
            }
        } else if let Some(host) = r.host.filter(|_| !r.requested_peer) {
            r.requested_peer = true;
            self.say_in(r, Some(host), &JamSaid::NeedPeer { on: true }, &[]);
        }
        true
    }

    pub(in crate::remote) fn cancel_peer_request(&self, r: &mut RoomJam) {
        if let Some(host) = r.host.filter(|_| r.requested_peer && r.inside) {
            self.say_in(r, Some(host), &JamSaid::NeedPeer { on: false }, &[]);
        }
        r.stop_peer_wait();
    }

    pub(super) fn requested_peer(&self, from: u32, member: &str, on: bool) {
        let mut i = self.inner.lock();
        if !i.hosted().is_some_and(|h| h.along && h.peer && h.jam.role(By::Member(member)).is_some()) { return }
        let Some(r) = i.room_jam.as_mut().filter(|r| r.inside && r.peer_consent.is_none()) else { return };
        let Some(g) = r.guests.get_mut(&from).filter(|g| g.member.id == member) else { return };
        g.needs_peer = on;
        r.peer_prompt = r.guests.values().any(|g| g.needs_peer);
        drop(i);
        self.shown.changed();
    }

    pub(in crate::remote) fn answer_peer_prompt(self: &Arc<Self>, allow: bool) {
        let mut i = self.inner.lock();
        let host_ready = i.joined().and_then(|(_, h)| h?.state.as_ref()?.jam.as_ref()?.music.as_ref()?.peer.as_ref()).is_some();
        let Some(r) = i.room_jam.as_mut().filter(|r| r.inside && r.peer_prompt) else { return };
        let hosting = r.hosts();
        r.peer_consent = Some(allow);
        r.peer_prompt = false;
        if !hosting && allow && !host_ready {
            if let Some(host) = r.host {
                r.requested_peer = true;
                self.say_in(r, Some(host), &JamSaid::NeedPeer { on: true }, &[]);
            }
        } else {
            r.stop_peer_wait();
        }
        drop(i);
        if hosting { self.publish(); } else { self.follow_lead(); }
        self.shown.changed();
    }

    pub(super) fn peer_source(&self, id: &str, relay: bool) -> Option<HostSource> {
        let i = self.inner.lock();
        if !relay && i.room_jam.as_ref()?.peer_consent != Some(true) { return None }
        let st = i.joined()?.1?.state.as_ref()?;
        let turn = st.entries.iter().find(|e| Some(e.index) == st.index).map_or(0, |e| e.turn);
        let seq = st.entries.iter().filter(|e| e.id == id).min_by_key(|e| e.turn.wrapping_sub(turn))?.sequence?;
        Some(HostSource { url: format!("{PREFIX}{}{seq}", if relay { "relay/" } else { "" }), parts: None })
    }

    fn peer_number(&self) -> u64 {
        // Do not reenter the remote's lock while a loader registers a connection.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    pub(super) fn peer_offer(self: &Arc<Self>, from: u32, member: String, id: u64, tail: &[u8]) {
        let mut i = self.inner.lock();
        if !i.hosted().is_some_and(|h| h.along && h.peer && h.jam.role(By::Member(&member)).is_some()) { return }
        let Some(r) = i.room_jam.as_mut().filter(|r| r.inside && r.peer_consent == Some(true)) else { return };
        if tail.len() > MAX_SDP + 256 { return }
        match r.peers.get(&from) {
            Some(p) if p.id == id => return,
            None if r.peers.len() >= 16 => return,
            _ => {}
        }
        let Some(sdp) = r.seal.open_offer(tail).and_then(|b| String::from_utf8(b).ok()).filter(|s| valid_description(s)) else { return };
        r.peers.insert(from, self.start_peer(from, member, id, Side::Host(sdp)));
    }

    pub(super) fn peer_answer(&self, from: u32, id: u64, sdp: String) {
        if !valid_description(&sdp) { return }
        if let Some(answer) = self.inner.lock().room_jam.as_mut().and_then(|r| r.peers.get_mut(&from)).filter(|p| p.id == id).and_then(|p| p.answer.take()) {
            let _ = answer.send(sdp);
        }
    }

    fn start_peer(self: &Arc<Self>, number: u32, member: String, id: u64, side: Side) -> Peer {
        let (stop, stopped) = oneshot::channel();
        let (answer, answered) = oneshot::channel();
        let (reads, pending) = mpsc::channel(4);
        let generation = Arc::new(());
        let c = Connection { generation: generation.clone(), remote: Arc::downgrade(self), number, id, tasks: self.tasks.clone() };
        self.tasks.spawn(Box::pin(async move {
            let _ = select(Box::pin(c.run(side, answered, pending)), stopped).await;
            if let Some(remote) = c.remote.upgrade() {
                if let Some(r) = &mut remote.inner.lock().room_jam {
                    if c.current(r) { r.peers.remove(&number); }
                }
            }
        }));
        Peer { member, id, generation, answer: Some(answer), reads, _stop: stop }
    }
}

/// Accept only a single data channel transport. No media tracks, relay candidates or renegotiation.
fn valid_description(sdp: &str) -> bool {
    let mut media = sdp.lines().filter(|l| l.starts_with("m="));
    sdp.len() <= MAX_SDP && media.next().is_some_and(|l| l.starts_with("m=application ") && l.contains("webrtc-datachannel"))
        && media.next().is_none() && !sdp.contains(" typ relay")
}

impl Connection {
    fn current(&self, room: &RoomJam) -> bool {
        room.peers.get(&self.number).is_some_and(|p| Arc::ptr_eq(&p.generation, &self.generation))
    }

    fn signal(&self, lock: Option<&GuestLock>, sdp: String) -> Option<()> {
        let remote = self.remote.upgrade()?;
        let i = remote.inner.lock();
        let r = i.room_jam.as_ref().filter(|r| r.inside && self.current(r))?;
        let id = self.id;
        if let Some(lock) = lock {
            let sealed = r.seal.private_offer(lock, sdp.as_bytes())?;
            remote.say_in(r, Some(self.number), &JamSaid::PeerOffer { id }, &sealed);
        } else {
            let to = r.peers.get(&self.number)?.member.clone();
            remote.say_in(r, Some(self.number), &JamSaid::PeerAnswer { to, id, sdp }, &[]);
        }
        Some(())
    }

    async fn run(&self, side: Side, answer: oneshot::Receiver<String>, mut reads: mpsc::Receiver<Read>) -> Option<()> {
        let (offer, lock) = match side {
            Side::Host(offer) => (Some(offer), None),
            Side::Guest(lock) => (None, Some(lock)),
        };
        let (tx, mut events) = mpsc::channel(PART / FRAME + 4);
        let link = Link::start(offer, tx, STUN)?;
        let handshake = async {
            let Event::Description(sdp) = events.next().await? else { return None };
            self.signal(lock.as_ref(), sdp)?;
            if lock.is_some() { link.answer(answer.await.ok()?)? }
            matches!(events.next().await?, Event::Ready).then_some(())
        };
        if !matches!(select(Box::pin(handshake), self.tasks.sleep(OPEN)).await, Either::Left((Some(()), _))) { return None }
        let mut ticket = 0u64;
        let mut pending = None;
        loop {
            let transfer = async {
                if lock.is_some() {
                    let mut read = match select(reads.next(), events.next()).await {
                        Either::Left((read, _)) => read?,
                        Either::Right((Some(Event::Data(header)), _)) => {
                            // A canceled seek may finish while the loader is still finding its new offset.
                            let reply = u64::from_le_bytes(header.get(..8)?.try_into().ok()?);
                            if reply > ticket { return None }
                            let _ = receive(&mut events, header, reply, 0).await?;
                            return Some(());
                        }
                        _ => return None,
                    };
                    if !read.reply.is_canceled() {
                        ticket += 1;
                        link.send(serde_json::to_vec(&(ticket, read.seq, read.from)).ok()?)?;
                        // Cancel only before the header. Once a response starts, drain its bounded frames.
                        let first = select(events.next(), read.reply.cancellation()).await;
                        if let Either::Left((Some(Event::Data(header)), _)) = first {
                            let part = receive(&mut events, header, ticket, read.from).await?;
                            let _ = read.reply.send(part);
                        } else if !read.reply.is_canceled() {
                            return None;
                        }
                    }
                } else {
                    let Event::Data(request) = (match pending.take() {
                        Some(event) => event,
                        None => events.next().await?,
                    }) else { return None };
                    let (ticket, seq, from) = serde_json::from_slice::<(u64, u64, u64)>(&request).ok()?;
                    // A newer range means the loader canceled this one before it started arriving.
                    match select(Box::pin(self.range(seq, from)), events.next()).await {
                        Either::Left((part, _)) => link.send(packet(ticket, part))?,
                        Either::Right((event, _)) => pending = Some(event?),
                    }
                }
                Some(())
            };
            if !matches!(select(Box::pin(transfer), self.tasks.sleep(IDLE)).await, Either::Left((Some(()), _))) { return None }
        }
    }

    async fn range(&self, seq: u64, from: u64) -> Part {
        let (client, key) = self.allowed(seq).ok_or(PeerFailure::Denied)?;
        let part = read_part(&client, key.clone(), from, false).await?;
        if self.allowed(seq).is_none_or(|(_, now)| now != key) { return Err(PeerFailure::Denied) }
        Ok(part)
    }

    fn allowed(&self, seq: u64) -> Option<(Arc<Client>, crate::ItemKey)> {
        let remote = self.remote.upgrade()?;
        let i = remote.inner.lock();
        let r = i.room_jam.as_ref().filter(|r| r.inside && self.current(r))?;
        let guest = &r.guests.get(&self.number)?.member.id;
        let h = i.hosted()?;
        if r.peer_consent != Some(true) || !h.along || !h.peer || &r.peers.get(&self.number)?.member != guest || h.jam.role(By::Member(guest)).is_none() { return None }
        let key = remote.audio_key(&i, seq)?;
        Some((remote.client.clone(), key))
    }
}

impl Remote {
    pub(super) fn audio_key(&self, i: &super::super::Inner, seq: u64) -> Option<crate::ItemKey> {
        self.client.core.session.playlist(|p| {
            let idx = p.index_of(seq)?;
            let current = p.current()?;
            let next = p.next();
            let mixing = i.playing.mixing && i.playing.mix_from == Some(idx as u32);
            (idx == current || Some(idx) == next || mixing || i.playing.index == Some(idx as u32)).then(|| p.ids()[idx].clone())
        })
    }
}

pub(super) async fn read_part(client: &Arc<Client>, key: crate::ItemKey, from: u64, original: bool) -> Part {
    let source = client.in_source(&key.source).map_err(|_| PeerFailure::Denied)?;
    if source.core.provider().resolver(&source).is_some() { return Err(PeerFailure::Denied) }
    let end = from.checked_add(PART as u64 - 1).ok_or(PeerFailure::Denied)?;
    let answer = if original {
        crate::providers::hosted::answer_original(client, key, from, Some(end)).await
    } else {
        crate::providers::hosted::answer_audio(client, key, from, Some(end)).await
    };
    let audio = match answer {
        Ok(audio) => audio,
        Err(crate::transport::NetError::Http { status: 416 }) => return Ok((Vec::new(), Some(from))),
        Err(_) => return Err(PeerFailure::Unavailable),
    };
    if audio.bytes.len() > PART { return Err(PeerFailure::Denied) }
    Ok((audio.bytes, audio.total))
}

fn packet(ticket: u64, part: Part) -> Vec<u8> {
    let (len, total, bytes) = match part {
        Ok((bytes, total)) => (bytes.len() as u32, total.unwrap_or(u64::MAX), bytes),
        Err(PeerFailure::Denied) => (DENIED, 0, Vec::new()),
        Err(PeerFailure::Unavailable) => (UNAVAILABLE, 0, Vec::new()),
    };
    let mut packet = Vec::with_capacity(20 + bytes.len());
    packet.extend_from_slice(&ticket.to_le_bytes());
    packet.extend_from_slice(&len.to_le_bytes());
    packet.extend_from_slice(&total.to_le_bytes());
    packet.extend_from_slice(&bytes);
    packet
}

async fn receive(events: &mut mpsc::Receiver<Event>, mut first: Vec<u8>, ticket: u64, from: u64) -> Option<Part> {
    loop {
        let reply = u64::from_le_bytes(first.get(..8)?.try_into().ok()?);
        let size = u32::from_le_bytes(first.get(8..12)?.try_into().ok()?);
        let total = u64::from_le_bytes(first.get(12..20)?.try_into().ok()?);
        let len = if matches!(size, DENIED | UNAVAILABLE) { 0 } else { size as usize };
        if len > PART || reply > ticket { return None }
        let mut bytes = first[20..].to_vec();
        while bytes.len() < len {
            let Event::Data(chunk) = events.next().await? else { return None };
            if chunk.is_empty() { return None }
            bytes.extend(chunk);
        }
        if bytes.len() != len { return None }
        if reply == ticket {
            return match size {
                DENIED => Some(Err(PeerFailure::Denied)),
                UNAVAILABLE => Some(Err(PeerFailure::Unavailable)),
                _ if len != 0 && from.checked_add(len as u64)? > total => None,
                _ => Some(Ok((bytes, (total != u64::MAX).then_some(total)))),
            };
        }
        let Event::Data(next) = events.next().await? else { return None };
        first = next;
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use tokio::time::timeout;

    #[test]
    fn real_data_channel_carries_one_requested_range_without_a_relay() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            timeout(Duration::from_secs(12), async {
                let (guest, mut guest_events) = mpsc::channel(24);
                let (host, mut host_events) = mpsc::channel(24);
                let listener = Link::start(None, guest, "").unwrap();
                let Some(Event::Description(offer)) = guest_events.next().await else { panic!("no offer") };
                assert!(valid_description(&offer));
                let sender = Link::start(Some(offer), host, "").unwrap();
                let Some(Event::Description(answer)) = host_events.next().await else { panic!("no answer") };
                assert!(valid_description(&answer));
                listener.answer(answer).unwrap();
                assert!(matches!(guest_events.next().await, Some(Event::Ready)));
                assert!(matches!(host_events.next().await, Some(Event::Ready)));
                let transfer = |ticket, result| {
                    listener.send(serde_json::to_vec(&(ticket, 7u64, 42u64)).unwrap()).unwrap();
                    sender.send(packet(ticket, result)).unwrap();
                };
                transfer(1, Err(PeerFailure::Denied));
                let Some(Event::Data(first)) = guest_events.next().await else { panic!("no refusal") };
                assert_eq!(receive(&mut guest_events, first, 1, 42).await.unwrap(), Err(PeerFailure::Denied));
                transfer(2, Ok(((0..PART).map(|i| i as u8).collect(), Some(PART as u64 + 42))));
                let Some(Event::Data(request)) = host_events.next().await else { panic!("no request") };
                assert_eq!(serde_json::from_slice::<(u64, u64, u64)>(&request).unwrap(), (1, 7, 42));
                let Some(Event::Data(first)) = guest_events.next().await else { panic!("no data") };
                let (bytes, total) = receive(&mut guest_events, first, 2, 42).await.unwrap().unwrap();
                assert_eq!(total, Some(PART as u64 + 42));
                assert_eq!(bytes, (0..PART).map(|i| i as u8).collect::<Vec<_>>());
            }).await.unwrap();
        });
    }
}
