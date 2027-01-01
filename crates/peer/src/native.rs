//! One ordered WebRTC data channel. Only active peers have a thread and sockets.
//! The thread sleeps until a datagram, an application command or an RTC deadline.

use super::{Event, FRAME, PART};
use futures_channel::mpsc::Sender;
use futures_util::{stream::FuturesUnordered, StreamExt};
use std::{
    future::poll_fn,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    task::Poll,
    time::{Duration, Instant},
};
use str0m::{
    change::{SdpAnswer, SdpOffer},
    channel::{ChannelConfig, ChannelId},
    net::{Protocol, Receive, Transmit},
    Candidate, Event as RtcEvent, IceConnectionState, IceCreds, Input, Output, Rtc, RtcConfig,
};
use stun_types::{
    attribute::XorMappedAddress,
    message::{Message, MessageClass, MessageType, MessageWrite, MessageWriteVec, BINDING},
};
use tokio::{
    io::ReadBuf,
    net::{lookup_host, UdpSocket},
    sync::{mpsc, oneshot},
    time::{sleep_until, timeout},
};

const MAX_PACKET: usize = PART + 20;
const MAX_SDP: usize = 32 * 1024;
const SETUP: Duration = Duration::from_secs(14);
const GATHER: Duration = Duration::from_millis(1800);
// Bound the number of sockets and candidate pairs even on hosts with many aliases.
const MAX_HOSTS: usize = 16;
const MAX_REMOTE_CANDIDATES: usize = 64;

enum Command {
    Answer(String),
    Send(Vec<u8>),
}

pub struct Link {
    commands: mpsc::Sender<Command>,
    // Dropping the owner must interrupt DNS, STUN and blocked writes too.
    _stop: oneshot::Sender<()>,
}

impl Link {
    pub fn start(offer: Option<String>, events: Sender<Event>, stun: &str) -> Option<Self> {
        Self::start_on(offer, events, stun, interfaces)
    }

    fn start_on(
        offer: Option<String>,
        events: Sender<Event>,
        stun: &str,
        addresses: fn() -> Vec<IpAddr>,
    ) -> Option<Self> {
        if events.is_closed() || offer.as_deref().is_some_and(|s| !valid_description(s)) {
            return None;
        }
        let server = if stun.is_empty() {
            None
        } else {
            Some(stun_server(stun)?)
        };
        let (commands, rx) = mpsc::channel(2);
        let (stop, stopped) = oneshot::channel();
        std::thread::Builder::new()
            .name("jam-peer".into())
            .spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    rt.block_on(run(offer, events, rx, stopped, addresses(), server, SETUP));
                    // A timed-out OS resolver call may still be finishing on a blocking worker.
                    rt.shutdown_background();
                }
            })
            .ok()?;
        Some(Self {
            commands,
            _stop: stop,
        })
    }

    pub fn answer(&self, sdp: String) -> Option<()> {
        if !valid_description(&sdp) {
            return None;
        }
        self.commands.try_send(Command::Answer(sdp)).ok()
    }

    pub fn send(&self, bytes: Vec<u8>) -> Option<()> {
        if bytes.is_empty() || bytes.len() > MAX_PACKET {
            return None;
        }
        self.commands.try_send(Command::Send(bytes)).ok()
    }
}

fn valid_description(sdp: &str) -> bool {
    if sdp.len() > MAX_SDP {
        return false;
    }
    for (index, line) in sdp
        .lines()
        .filter(|l| l.starts_with("a=candidate:"))
        .enumerate()
    {
        if index >= MAX_REMOTE_CANDIDATES
            || line
                .split_ascii_whitespace()
                .nth(7)
                .is_none_or(|kind| !matches!(kind, "host" | "srflx" | "prflx"))
        {
            return false;
        }
    }
    let mut media = sdp.lines().filter(|l| l.starts_with("m="));
    media
        .next()
        .is_some_and(|l| l.starts_with("m=application ") && l.contains("webrtc-datachannel"))
        && media.next().is_none()
}

fn stun_server(url: &str) -> Option<(String, u16)> {
    let address = url.strip_prefix("stun:")?;
    let (host, port) = if address.ends_with(']') || !address.contains(':') {
        (address, "3478")
    } else {
        address.rsplit_once(':')?
    };
    if !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = port.parse::<u16>().ok().filter(|p| *p != 0)?;
    let host = if let Some(literal) = host.strip_prefix('[') {
        literal
            .strip_suffix(']')?
            .parse::<Ipv6Addr>()
            .ok()?
            .to_string()
    } else {
        if host.is_empty()
            || host.len() > 253
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
        {
            return None;
        }
        host.to_owned()
    };
    Some((host, port))
}

// Scoped link-local addresses cannot be signaled with a portable interface index.
// Never send ICE to a multicast, broadcast, unspecified or IPv4-mapped address.
fn unicast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => (1..224).contains(&v.octets()[0]) && !v.is_link_local(),
        IpAddr::V6(v) => {
            !v.is_multicast()
                && !v.is_unicast_link_local()
                && (v.is_loopback() || v.to_ipv4().is_none())
        }
    }
}

fn interfaces() -> Vec<IpAddr> {
    let mut ips = Vec::new();
    for interface in if_addrs::get_if_addrs().unwrap_or_default() {
        let ip = interface.ip();
        if interface.is_oper_up() && !ip.is_loopback() && unicast(ip) && !ips.contains(&ip) {
            ips.push(ip);
        }
    }
    ips
}

struct Endpoint {
    addr: SocketAddr,
    socket: UdpSocket,
}

impl Endpoint {
    async fn bind(ip: IpAddr) -> Option<Self> {
        let socket = UdpSocket::bind((ip, 0)).await.ok()?;
        let addr = socket.local_addr().ok()?;
        Some(Self { addr, socket })
    }

    async fn discover(&self, servers: &[SocketAddr]) -> Option<Candidate> {
        let mut endpoints = servers
            .iter()
            .filter(|s| {
                s.is_ipv4() == self.addr.is_ipv4()
                    && unicast(s.ip())
                    && s.ip().is_loopback() == self.addr.ip().is_loopback()
            })
            .cycle();
        let mut random = [0; 16];
        getrandom::fill(&mut random).ok()?;
        let id = u128::from_be_bytes(random).into();
        let kind = MessageType::from_class_method(MessageClass::Request, BINDING);
        let request = Message::builder(kind, id, MessageWriteVec::new()).finish();
        let mut buf = [0; 2048];
        for delay in [500, 1000, 2000] {
            let server = endpoints.next()?;
            if self.socket.send_to(&request, server).await.is_err() {
                continue;
            }
            let retry = tokio::time::Instant::now() + Duration::from_millis(delay);
            while let Ok(packet) =
                tokio::time::timeout_at(retry, self.socket.recv_from(&mut buf)).await
            {
                let Ok((size, from)) = packet else { break };
                if from != *server {
                    continue;
                }
                let Ok(reply) = Message::from_bytes(&buf[..size]) else {
                    continue;
                };
                if reply.transaction_id() != id
                    || !reply.has_method(BINDING)
                    || !reply.has_class(MessageClass::Success)
                {
                    continue;
                }
                let Ok(attr) = reply.attribute::<XorMappedAddress>() else {
                    continue;
                };
                let mapped = attr.addr(id);
                if mapped != self.addr
                    && mapped.port() != 0
                    && unicast(mapped.ip())
                    && !mapped.ip().is_loopback()
                    && mapped.is_ipv4() == self.addr.is_ipv4()
                {
                    return Candidate::server_reflexive(mapped, self.addr, "udp").ok();
                }
                if mapped == self.addr {
                    return None;
                }
            }
        }
        None
    }
}

async fn gather(mapped: &mut Vec<Candidate>, sockets: &[Endpoint], server: (String, u16)) {
    let Ok(resolved) = lookup_host((server.0.as_str(), server.1)).await else {
        return;
    };
    let servers: Vec<_> = resolved.collect();
    let mut requests: FuturesUnordered<_> = sockets.iter().map(|s| s.discover(&servers)).collect();
    // Commit each mapping immediately, even when another interface times out.
    while let Some(candidate) = requests.next().await {
        if let Some(c) = candidate {
            mapped.push(c);
        }
    }
}

// Do not let signaled or peer-reflexive ICE addresses target privileged ports
// or cross into loopback. Production sockets always use a non-loopback base.
fn allowed(base: SocketAddr, peer: SocketAddr) -> bool {
    peer.port() >= 1024
        && base.is_ipv4() == peer.is_ipv4()
        && unicast(peer.ip())
        && peer.ip().is_loopback() == base.ip().is_loopback()
}

fn route<'a>(sockets: &'a [Endpoint], packet: &Transmit) -> Option<&'a UdpSocket> {
    if packet.proto != Protocol::Udp || !allowed(packet.source, packet.destination) {
        return None;
    }
    sockets
        .iter()
        .find(|s| s.addr == packet.source)
        .map(|s| &s.socket)
}

// Register the same task with every socket. Rotate the first socket after each
// datagram so one busy interface cannot starve the other candidate pairs.
async fn receive(
    sockets: &[Endpoint],
    first: &mut usize,
    buf: &mut [u8],
) -> std::io::Result<(usize, SocketAddr, SocketAddr)> {
    poll_fn(|cx| {
        for offset in 0..sockets.len() {
            let index = (*first + offset) % sockets.len();
            let endpoint = &sockets[index];
            let mut data = ReadBuf::new(buf);
            match endpoint.socket.poll_recv_from(cx, &mut data) {
                Poll::Pending => continue,
                Poll::Ready(result) => {
                    *first = index + 1;
                    return Poll::Ready(
                        result.map(|from| (data.filled().len(), from, endpoint.addr)),
                    );
                }
            }
        }
        Poll::Pending
    })
    .await
}

async fn run(
    offer: Option<String>,
    events: Sender<Event>,
    mut rx: mpsc::Receiver<Command>,
    stopped: oneshot::Receiver<()>,
    addresses: Vec<IpAddr>,
    server: Option<(String, u16)>,
    setup: Duration,
) -> Option<()> {
    let deadline = Instant::now() + setup;
    let mut sockets = Vec::new();
    for ip in addresses {
        if let Some(endpoint) = Endpoint::bind(ip).await {
            sockets.push(endpoint);
            if sockets.len() == MAX_HOSTS {
                break;
            }
        }
    }
    sockets.first()?;
    let mut mapped = Vec::new();
    tokio::pin!(stopped);
    if let Some(server) = server {
        tokio::select! {
            biased;
            _ = &mut stopped => return None,
            _ = timeout(GATHER, gather(&mut mapped, &sockets, server)) => {}
        }
    }
    if events.is_closed() || rx.is_closed() {
        return None;
    }
    let credentials = IceCreds {
        ufrag: format!("{:016x}", getrandom::u64().ok()?),
        pass: format!(
            "{:016x}{:016x}",
            getrandom::u64().ok()?,
            getrandom::u64().ok()?
        ),
    };
    let rtc = RtcConfig::new()
        .set_local_ice_credentials(credentials)
        .set_sctp_max_message_size(FRAME as u32)
        .set_sctp_max_buffered_amount(8 * FRAME)
        .build(Instant::now());
    let mut session = Session {
        rtc,
        sockets,
        events,
        channel: None,
        ready: false,
    };
    tokio::select! {
        biased;
        _ = stopped => {}
        _ = session.drive(offer, mapped, &mut rx, deadline) => {}
    }
    rx.close();
    session.shutdown();
    Some(())
}

// Sending a whole range at once can overflow a nearby browser's UDP socket.
// Use a small burst until two separate replies both take time to get their
// first ACK. Distant peers benefit from the full SCTP window. No extra timers.
#[derive(Default)]
struct SendWindow {
    slow: u8,
    nearby: bool,
    waiting: Option<(Instant, usize)>,
}

impl SendWindow {
    fn permit(&mut self, now: Instant, buffered: usize, next: usize) -> bool {
        if let Some((sent, _)) = self.waiting.filter(|&(_, initial)| buffered < initial) {
            self.waiting = None;
            if now.duration_since(sent) < Duration::from_millis(20) {
                self.nearby = true;
            } else {
                self.slow += 1;
            }
        }
        self.slow >= 2 || buffered + next <= 3 * FRAME
    }

    fn blocked(&mut self, now: Instant, buffered: usize) {
        if !self.nearby && self.slow < 2 {
            self.waiting = Some((now, buffered));
        }
    }
}

struct Session {
    rtc: Rtc,
    sockets: Vec<Endpoint>,
    events: Sender<Event>,
    channel: Option<ChannelId>,
    ready: bool,
}

impl Session {
    // str0m requires a full drain after each mutation, including each frame write.
    async fn drain(&mut self) -> Option<Instant> {
        loop {
            if self.events.is_closed() || !self.rtc.is_alive() {
                return None;
            }
            match self.rtc.poll_output().ok()? {
                Output::Timeout(deadline) => return Some(deadline),
                Output::Transmit(packet) => {
                    if let Some(socket) = route(&self.sockets, &packet) {
                        // An unreachable route on one NIC must not kill ICE on other interfaces.
                        let _ = socket.send_to(&packet.contents, packet.destination).await;
                    }
                }
                Output::Event(event) => match event {
                    RtcEvent::ChannelOpen(id, _) if Some(id) == self.channel && !self.ready => {
                        self.ready = true;
                        self.events.try_send(Event::Ready).ok()?;
                    }
                    RtcEvent::ChannelData(d)
                        if self.ready
                            && Some(d.id) == self.channel
                            && d.binary
                            && d.data.len() <= FRAME =>
                    {
                        self.events.try_send(Event::Data(d.data)).ok()?;
                    }
                    RtcEvent::ChannelData(_)
                    | RtcEvent::ChannelOpen(..)
                    | RtcEvent::ChannelClose(_)
                    | RtcEvent::Closed
                    | RtcEvent::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        return None;
                    }
                    _ => {}
                },
            }
        }
    }

    fn shutdown(&mut self) {
        // Drain the DTLS close notification without waiting for remote replies.
        if self.rtc.close().is_err() {
            return;
        }
        while let Ok(output) = self.rtc.poll_output() {
            match output {
                Output::Timeout(_) => break,
                Output::Transmit(packet) => {
                    if let Some(socket) = route(&self.sockets, &packet) {
                        let _ = socket.try_send_to(&packet.contents, packet.destination);
                    }
                }
                Output::Event(_) => {}
            }
        }
    }

    async fn drive(
        &mut self,
        offer: Option<String>,
        mapped: Vec<Candidate>,
        rx: &mut mpsc::Receiver<Command>,
        setup: Instant,
    ) -> Option<()> {
        for index in 0..self.sockets.len() {
            let candidate = Candidate::host(self.sockets[index].addr, "udp").ok()?;
            self.rtc.add_local_candidate(candidate)?;
            self.drain().await?;
        }
        for candidate in mapped {
            self.rtc.add_local_candidate(candidate);
            self.drain().await?;
        }
        let config = ChannelConfig {
            label: "nori".into(),
            ordered: true,
            negotiated: Some(0),
            ..Default::default()
        };
        let (id, mut pending, description) = if let Some(sdp) = offer {
            let answer = self
                .rtc
                .sdp_api()
                .accept_offer(SdpOffer::from_sdp_string(&sdp).ok()?)
                .ok()?;
            self.drain().await?;
            (
                self.rtc.direct_api().create_data_channel(config),
                None,
                answer.to_sdp_string(),
            )
        } else {
            let mut changes = self.rtc.sdp_api();
            let id = changes.add_channel_with_config(config);
            let (offer, pending) = changes.apply()?;
            (id, Some(pending), offer.to_sdp_string())
        };
        self.channel = Some(id);
        if !valid_description(&description) {
            return None;
        }
        self.events.try_send(Event::Description(description)).ok()?;
        self.drain().await?;
        // ICE has no deadline until its clock is initialized, even with an offer.
        self.rtc.handle_input(Input::Timeout(Instant::now())).ok()?;
        let mut deadline = self.drain().await?;
        let mut buf = [0; 2048];
        let mut first = 0;
        let mut outgoing = None;
        let mut window = SendWindow::default();
        while !rx.is_closed() && !self.events.is_closed() {
            if !self.ready {
                if Instant::now() >= setup {
                    break;
                }
                deadline = deadline.min(setup);
            }
            tokio::select! {
                command = rx.recv(), if outgoing.is_none() => match command? {
                    Command::Answer(sdp) => {
                        let answer = SdpAnswer::from_sdp_string(&sdp).ok()?;
                        self.rtc.sdp_api().accept_answer(pending.take()?, answer).ok()?;
                    }
                    Command::Send(bytes) => {
                        if !self.ready { break; }
                        outgoing = Some((bytes, 0));
                    }
                },
                packet = receive(&self.sockets, &mut first, &mut buf) => {
                    use std::io::ErrorKind;
                    let (n, source, destination) = match packet {
                        Ok(packet) => packet,
                        // ICMP errors can be delivered on the next UDP receive.
                        Err(e) if matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused
                            | ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable | ErrorKind::Interrupted) => continue,
                        Err(_) => break,
                    };
                    if !allowed(destination, source) { continue; }
                    let Ok(contents) = buf[..n].try_into() else { continue };
                    let input = Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination, contents });
                    if !self.rtc.accepts(&input) { continue; }
                    self.rtc.handle_input(input).ok()?;
                }
                _ = sleep_until(deadline.into()) => self.rtc.handle_input(Input::Timeout(Instant::now())).ok()?,
            }
            deadline = self.drain().await?;
            if let Some((bytes, offset)) = &mut outgoing {
                let first_burst = *offset == 0;
                for frame in bytes[*offset..].chunks(FRAME) {
                    let mut channel = self.rtc.channel(id)?;
                    if !window.permit(Instant::now(), channel.buffered_amount(), frame.len()) {
                        break;
                    }
                    let accepted = channel.write(true, frame).ok()?;
                    deadline = self.drain().await?;
                    if !accepted {
                        break;
                    }
                    *offset += frame.len();
                }
                if *offset == bytes.len() {
                    outgoing = None;
                } else if first_burst && *offset > 0 {
                    window.blocked(Instant::now(), self.rtc.channel(id)?.buffered_amount());
                }
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests;
