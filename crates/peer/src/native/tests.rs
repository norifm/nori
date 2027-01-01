use super::*;
use futures_channel::mpsc;
use futures_util::StreamExt;
use tokio::time::timeout;

fn loopback() -> Vec<IpAddr> {
    vec![
        std::net::Ipv4Addr::LOCALHOST.into(),
        Ipv6Addr::LOCALHOST.into(),
    ]
}

fn local_link(offer: Option<String>, events: Sender<Event>, stun: &str) -> Option<Link> {
    Link::start_on(offer, events, stun, loopback)
}

#[tokio::test]
async fn drop_during_setup() {
    let (tx, mut rx) = mpsc::channel(1);
    let link = local_link(None, tx, "").unwrap();
    assert!(matches!(rx.next().await, Some(Event::Description(_))));
    drop(link);
    assert!(timeout(Duration::from_secs(1), rx.next())
        .await
        .unwrap()
        .is_none());
}
#[tokio::test]
async fn setup_timeout() {
    let (tx, mut rx) = mpsc::channel(1);
    let (_stop, stopped) = oneshot::channel();
    let (_commands, commands) = tokio::sync::mpsc::channel(2);
    timeout(
        Duration::from_secs(1),
        run(
            None,
            tx,
            commands,
            stopped,
            loopback(),
            None,
            Duration::from_millis(100),
        ),
    )
    .await
    .unwrap();
    assert!(matches!(rx.next().await, Some(Event::Description(_))));
    assert!(rx.next().await.is_none());
}
#[test]
fn bounded() {
    let (tx, _rx) = tokio::sync::mpsc::channel(2);
    let link = Link {
        commands: tx,
        _stop: oneshot::channel().0,
    };
    assert!(link.send(vec![]).is_none());
    assert!(link.send(vec![0; MAX_PACKET + 1]).is_none());
    link.send(vec![0; MAX_PACKET]).unwrap();
    link.send(vec![0; MAX_PACKET]).unwrap();
    assert!(link.send(vec![1]).is_none());
}

#[tokio::test]
async fn queued_ranges_resume_in_order_in_both_directions() {
    timeout(Duration::from_secs(8), async {
        let (g, mut ge) = mpsc::channel(36);
        let (h, mut he) = mpsc::channel(36);
        let guest = local_link(None, g, "").unwrap();
        let Some(Event::Description(offer)) = ge.next().await else {
            panic!("offer")
        };
        let host = local_link(Some(offer), h, "").unwrap();
        let Some(Event::Description(answer)) = he.next().await else {
            panic!("answer")
        };
        guest.answer(answer).unwrap();
        assert!(matches!(ge.next().await, Some(Event::Ready)));
        assert!(matches!(he.next().await, Some(Event::Ready)));

        // Each range exceeds SCTP credit. Queue the next before reading either side.
        let range = |tag: u8| {
            (0..MAX_PACKET)
                .map(|i| tag + (i / FRAME) as u8)
                .collect::<Vec<_>>()
        };
        for tag in [0, 32] {
            guest.send(range(tag)).unwrap();
            host.send(range(tag + 64)).unwrap();
        }
        for (events, base) in [(&mut he, 0), (&mut ge, 64)] {
            for tag in [base, base + 32] {
                for expected in range(tag).chunks(FRAME) {
                    let Some(Event::Data(frame)) = events.next().await else {
                        panic!("missing frame")
                    };
                    assert!(frame == expected, "range {tag} out of order");
                }
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn stalled_receiver_closes_link() {
    timeout(Duration::from_secs(5), async {
        let (g, mut ge) = mpsc::channel(0);
        let (h, mut he) = mpsc::channel(2);
        let guest = local_link(None, g, "").unwrap();
        let Some(Event::Description(offer)) = ge.next().await else {
            panic!("offer")
        };
        let host = local_link(Some(offer), h, "").unwrap();
        let Some(Event::Description(answer)) = he.next().await else {
            panic!("answer")
        };
        guest.answer(answer).unwrap();
        assert!(matches!(ge.next().await, Some(Event::Ready)));
        assert!(matches!(he.next().await, Some(Event::Ready)));
        // A futures sender has one reserved slot in addition to the queue capacity.
        host.send(vec![1; PART]).unwrap();
        guest.commands.closed().await;
        assert!(matches!(ge.next().await,Some(Event::Data(frame)) if frame.len()==FRAME));
        assert!(ge.next().await.is_none());
    })
    .await
    .unwrap()
}

#[test]
fn stun_configuration() {
    assert_eq!(
        stun_server("stun:my.stun.example"),
        Some(("my.stun.example".into(), 3478))
    );
    assert_eq!(stun_server("stun:[::1]"), Some(("::1".into(), 3478)));
    assert_eq!(
        stun_server("stun:my.stun.example:3478"),
        Some(("my.stun.example".into(), 3478))
    );
    assert_eq!(stun_server("stun:[::1]:3478"), Some(("::1".into(), 3478)));
    for invalid in [
        "turn:host:3478",
        "stun://host:3478",
        "stun:user@host:3478",
        "stun:host:0",
        "stun:host:65536",
        "stun::3478",
        "stun:::1:3478",
        "stun:[host]:3478",
    ] {
        assert!(stun_server(invalid).is_none());
    }
}

#[test]
fn destination_policy() {
    let v4 = "192.0.2.1:50000".parse().unwrap();
    let v6 = "[2001:db8::1]:50000".parse().unwrap();
    for peer in [
        "0.0.0.0:3478",
        "127.0.0.1:3478",
        "10.0.0.1:53",
        "192.0.2.2:0",
        "169.254.169.254:3478",
        "224.0.0.1:3478",
        "255.255.255.255:3478",
        "[::]:3478",
        "[::1]:3478",
        "[::ffff:127.0.0.1]:3478",
        "[::127.0.0.1]:3478",
        "[fe80::1]:3478",
        "[ff02::1]:3478",
    ] {
        let peer = peer.parse().unwrap();
        assert!(!allowed(v4, peer) && !allowed(v6, peer), "{peer}");
    }
    assert!(allowed(v4, "10.0.0.1:51000".parse().unwrap()));
    assert!(allowed(v6, "[fd00::2]:51000".parse().unwrap()));
    assert!(!allowed(v4, v6));
}

fn candidates(sdp: &str, kind: &str) -> Vec<SocketAddr> {
    sdp.lines()
        .filter_map(|line| line.strip_prefix("a=candidate:"))
        .filter(|line| line.contains(kind))
        .map(|line| {
            let mut fields = line.split_whitespace();
            SocketAddr::new(
                fields.nth(4).unwrap().parse().unwrap(),
                fields.next().unwrap().parse().unwrap(),
            )
        })
        .collect()
}

async fn mock_stun(server: &UdpSocket, mapped: SocketAddr) -> SocketAddr {
    use stun_types::message::MessageWriteExt;
    let mut buf = [0; 1024];
    let (size, source) = server.recv_from(&mut buf).await.unwrap();
    assert!(source.ip().is_loopback());
    let request = Message::from_bytes(&buf[..size]).unwrap();
    assert!(request.has_method(BINDING) && request.has_class(MessageClass::Request));
    let id = request.transaction_id();
    let reply = |transaction, addr| {
        let kind = MessageType::from_class_method(MessageClass::Success, BINDING);
        let mut response = Message::builder(kind, transaction, MessageWriteVec::new());
        response
            .add_attribute(&XorMappedAddress::new(addr, transaction))
            .unwrap();
        response.finish()
    };
    let mut wrong = mapped;
    wrong.set_port(33333);
    let unrelated = UdpSocket::bind((source.ip(), 0)).await.unwrap();
    unrelated.send_to(&reply(id, wrong), source).await.unwrap();
    server
        .send_to(&reply((u128::from(id) ^ 1).into(), wrong), source)
        .await
        .unwrap();
    server.send_to(&[0; 5], source).await.unwrap();
    server.send_to(&reply(id, mapped), source).await.unwrap();
    source
}

#[tokio::test]
async fn stun_v4_and_v6_use_the_advertised_socket() {
    for (bind, public) in [
        ("127.0.0.1:0", "192.0.2.1:51000"),
        ("[::1]:0", "[2001:db8::1]:51000"),
    ] {
        timeout(Duration::from_secs(5), async {
            let server = UdpSocket::bind(bind).await.unwrap();
            let url = format!("stun:{}", server.local_addr().unwrap());
            let (events, mut rx) = mpsc::channel(2);
            let link = local_link(None, events, &url).unwrap();
            let mapped = public.parse().unwrap();
            let source = mock_stun(&server, mapped).await;
            let Some(Event::Description(offer)) = rx.next().await else {
                panic!("no offer")
            };
            let hosts = candidates(&offer, "typ host");
            assert!(hosts.contains(&source));
            assert_eq!(hosts.len(), 2);
            assert_eq!(candidates(&offer, "typ srflx"), [mapped]);
            drop(link);
            assert!(rx.next().await.is_none());
            for host in hosts {
                UdpSocket::bind(host).await.expect("host socket released");
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn blocked_stun_preserves_hosts_and_completed_mappings() {
    fn two_sockets() -> Vec<IpAddr> {
        vec![std::net::Ipv4Addr::LOCALHOST.into(); 2]
    }
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let url = format!("stun:{}", server.local_addr().unwrap());
    let (events, mut rx) = mpsc::channel(2);
    let mapped = "192.0.2.3:51000".parse().unwrap();
    timeout(Duration::from_secs(5), async {
        let _link = Link::start_on(None, events, &url, two_sockets).unwrap();
        let first = mock_stun(&server, mapped).await;
        let (_, second) = server.recv_from(&mut [0; 512]).await.unwrap();
        assert_ne!(first, second);
        let Some(Event::Description(offer)) = rx.next().await else {
            panic!("no offer")
        };
        let hosts = candidates(&offer, "typ host");
        assert!(hosts.contains(&first) && hosts.contains(&second));
        assert_eq!(candidates(&offer, "typ srflx"), [mapped]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn drop_interrupts_stun_and_releases_sockets() {
    timeout(Duration::from_secs(1), async {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let url = format!("stun:{}", server.local_addr().unwrap());
        let (events, mut rx) = mpsc::channel(1);
        let link = local_link(None, events, &url).unwrap();
        let (_, addr) = server.recv_from(&mut [0; 512]).await.unwrap();
        drop(link);
        assert!(rx.next().await.is_none());
        UdpSocket::bind(addr).await.expect("STUN socket released");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn local_drop_notifies_remote_peer() {
    timeout(Duration::from_secs(5), async {
        let (g, mut ge) = mpsc::channel(2);
        let (h, mut he) = mpsc::channel(2);
        let guest = local_link(None, g, "").unwrap();
        let Some(Event::Description(offer)) = ge.next().await else {
            panic!("offer")
        };
        let host = local_link(Some(offer), h, "").unwrap();
        let Some(Event::Description(answer)) = he.next().await else {
            panic!("answer")
        };
        guest.answer(answer).unwrap();
        assert!(matches!(ge.next().await, Some(Event::Ready)));
        assert!(matches!(he.next().await, Some(Event::Ready)));
        drop(host);
        assert!(ge.next().await.is_none());
        assert!(guest.send(vec![1]).is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn receiver_drop_closes_commands() {
    let (tx, mut rx) = mpsc::channel(2);
    let link = local_link(None, tx, "").unwrap();
    assert!(matches!(rx.next().await, Some(Event::Description(_))));
    drop(rx);
    timeout(Duration::from_secs(4), link.commands.closed())
        .await
        .unwrap();
    assert!(link.send(vec![1]).is_none());
}

#[test]
fn rejects_extra_media_and_relays() {
    let media = "m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n";
    assert!(!valid_description(&format!("{media}{media}")));
    assert!(!valid_description(&format!(
        "{media}a=candidate:1 1 udp 1 192.0.2.1 50000 typ  relay\r\n"
    )));
    assert!(!valid_description(&format!(
        "{media}{}",
        "a=candidate:1 1 udp 1 192.0.2.1 50000 typ host\r\n".repeat(65)
    )));
}

#[tokio::test]
async fn unanswered_stun_still_connects_on_ipv6() {
    fn v6() -> Vec<IpAddr> {
        vec![Ipv6Addr::LOCALHOST.into()]
    }
    let server = UdpSocket::bind("[::1]:0").await.unwrap();
    let url = format!("stun:{}", server.local_addr().unwrap());
    let (g, mut ge) = mpsc::channel(2);
    let (h, mut he) = mpsc::channel(2);
    let guest = Link::start_on(None, g, &url, v6).unwrap();
    let offer = timeout(Duration::from_secs(5), async {
        let (_, source) = server.recv_from(&mut [0; 512]).await.unwrap();
        let Some(Event::Description(offer)) = ge.next().await else {
            panic!("offer")
        };
        assert_eq!(candidates(&offer, "typ host"), [source]);
        assert!(candidates(&offer, "typ srflx").is_empty());
        offer
    })
    .await
    .unwrap();
    timeout(Duration::from_secs(5), async {
        let host = Link::start_on(Some(offer), h, "", v6).unwrap();
        let Some(Event::Description(answer)) = he.next().await else {
            panic!("answer")
        };
        guest.answer(answer).unwrap();
        assert!(matches!(ge.next().await, Some(Event::Ready)));
        assert!(matches!(he.next().await, Some(Event::Ready)));
        host.send(vec![42]).unwrap();
        assert!(matches!(ge.next().await, Some(Event::Data(bytes)) if bytes == [42]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn wrong_fingerprint_never_opens_channel() {
    timeout(Duration::from_secs(5), async {
        let (g, mut ge) = mpsc::channel(2);
        let (h, mut he) = mpsc::channel(2);
        let guest = local_link(None, g, "").unwrap();
        let Some(Event::Description(offer)) = ge.next().await else {
            panic!("offer")
        };
        let _host = local_link(Some(offer), h, "").unwrap();
        let Some(Event::Description(mut answer)) = he.next().await else {
            panic!("answer")
        };
        let prefix = "a=fingerprint:sha-256 ";
        let at = answer.find(prefix).unwrap() + prefix.len();
        let replacement = if answer.as_bytes()[at] == b'0' {
            "1"
        } else {
            "0"
        };
        answer.replace_range(at..at + 1, replacement);
        guest.answer(answer).unwrap();
        assert!(ge.next().await.is_none());
    })
    .await
    .unwrap();
}

#[test]
fn separate_slow_replies_open_the_send_window_but_a_nearby_peer_keeps_small_bursts() {
    let now = Instant::now();
    for (rtt, full_window) in [(5, false), (100, true)] {
        let mut window = SendWindow::default();
        for reply in 0..3 {
            let at = now + Duration::from_secs(reply);
            assert!(window.permit(at, 2 * FRAME, FRAME));
            assert_eq!(
                window.permit(at, 3 * FRAME, FRAME),
                full_window && reply == 2
            );
            window.blocked(at, 3 * FRAME);
            // An unrelated wake or a second frame in one reply is not a second sample.
            assert_eq!(
                window.permit(at, 3 * FRAME, FRAME),
                full_window && reply == 2
            );
            let ack = at + Duration::from_millis(rtt);
            assert!(window.permit(ack, 2 * FRAME, FRAME));
            assert!(window.permit(ack, FRAME, FRAME));
        }
    }
}
