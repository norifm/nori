use std::sync::atomic::AtomicU64;

use super::*;
use crate::wire::{read_up, Welcome};

const S: i64 = 1_000_000;
/// The Unix time when the tests' clock reads 0: 2023-11-14 22:13:20 UTC.
const UNIX: i64 = 1_700_000_000 * S;

/// What the link asked of the sockets.
#[derive(Debug, Clone, PartialEq)]
enum Asked {
    Open(SocketId, String),
    Send(SocketId, Vec<u8>),
    Ping(SocketId),
    Close(SocketId),
}

#[derive(Default)]
struct Recorded(Mutex<Vec<Asked>>);

impl Recorded {
    fn take(&self) -> Vec<Asked> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

impl Sockets for Recorded {
    fn open(&self, id: SocketId, url: String) {
        self.0.lock().unwrap().push(Asked::Open(id, url));
    }
    fn send(&self, id: SocketId, frame: Vec<u8>) {
        self.0.lock().unwrap().push(Asked::Send(id, frame));
    }
    fn ping(&self, id: SocketId) {
        self.0.lock().unwrap().push(Asked::Ping(id));
    }
    fn close(&self, id: SocketId) {
        self.0.lock().unwrap().push(Asked::Close(id));
    }
}

fn link() -> (Link, Arc<Recorded>) {
    let sockets = Arc::new(Recorded::default());
    (Link::new("https://sync.example".into(), None, sockets.clone(), Arc::new(AtomicU64::new(0)), 0, UNIX), sockets)
}

fn welcome(you: u16, members: Vec<u16>) -> Vec<u8> {
    Down::Welcome(Welcome { you, max_frame: 65_536, messages_per_minute: 240, bytes_per_minute: 4 << 20, max_members: 20, closes_at: None, members }).encode()
}

fn room() -> RoomName {
    RoomName::parse(&"g".repeat(43)).unwrap()
}

/// The socket the link last opened.
fn opened(asked: &[Asked]) -> SocketId {
    asked.iter().rev().find_map(|a| if let Asked::Open(id, _) = a { Some(*id) } else { None }).expect("a socket opened")
}

#[test]
fn the_catalog_uses_the_welcome_limits_and_starts_fresh_on_reconnect() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    link.send(&room, To::Everyone, vec![0; 780]);
    let first = opened(&sockets.take());
    let Down::Welcome(mut custom) = Down::decode(&welcome(1, vec![2])).unwrap() else { unreachable!() };
    custom.bytes_per_minute = 1_000;
    custom.messages_per_minute = 10;
    let welcome = Down::Welcome(custom).encode();
    link.frame(first, &welcome);
    assert_eq!(link.page_wait(&room, 0, 1, 120), Some(62_000), "the queued send includes its header");
    assert_eq!(link.page_wait(&room, 0, 1, 119), None);
    link.ask_time(&room);
    assert_eq!(link.page_wait(&room, 0, 1, 119), Some(62_000));
    link.ended(first, Ended::Dropped);
    link.at(link.due_at().unwrap());
    link.tick();
    let next = opened(&sockets.take());
    assert_ne!(first, next);
    link.frame(next, &welcome);
    assert_eq!(link.page_wait(&room, link.now(), 1, 120), None);
    for _ in 0..9 { link.get_copy(&room); }
    assert!(link.page_wait(&room, link.now(), 1, 120).is_some());
}

#[test]
fn a_room_is_a_socket_of_its_own_and_what_is_sent_before_its_welcome_waits_for_it() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    link.send(&room, To::Everyone, b"hello".to_vec());
    link.get_copy(&room);
    let asked = sockets.take();
    assert_eq!(asked, [Asked::Open(0, format!("wss://sync.example/room/{}?v=3&kind=group", room.as_str()))], "nothing sent before the welcome");
    link.frame(0, &welcome(4, vec![2]));
    assert_eq!(link.heard(), [Heard::Joined { room: room.clone(), me: Member(4), members: vec![Member(2)] }]);
    assert_eq!(sockets.take(), [Asked::Send(0, Up::SendAll(b"hello").encode()), Asked::Send(0, Up::KeptGet.encode())]);
    link.send(&room, To::Member(Member(2)), b"you".to_vec());
    assert_eq!(sockets.take(), [Asked::Send(0, Up::SendTo(2, b"you").encode())], "open, it goes at once");
    for (down, heard) in [
        (Down::Joined(9), Heard::Arrived { room: room.clone(), member: Member(9) }),
        (Down::Message { from: 9, alone: true, payload: b"hi".to_vec() }, Heard::Message { room: room.clone(), from: Member(9), alone: true, payload: b"hi".to_vec() }),
        (Down::Kept(Some(b"copy".to_vec())), Heard::Copy { room: room.clone(), blob: Some(b"copy".to_vec()) }),
        (Down::Refused { asked: crate::wire::Asked::KeptSwap, code: Code::WrongSecret, retry_after_ms: 0 }, Heard::Refused { room: room.clone(), asked: room::Asked::PutCopy, reason: Refusal::WrongSecret }),
        (Down::Refused { asked: crate::wire::Asked::KeptSwap, code: Code::Changed, retry_after_ms: 0 }, Heard::CopyChanged { room: room.clone() }),
        (Down::Refused { asked: crate::wire::Asked::KeptSwap, code: Code::KeptOff, retry_after_ms: 0 }, Heard::CopyOff { room: room.clone() }),
        (Down::Left(9), Heard::Left { room: room.clone(), member: Member(9) }),
    ] {
        link.frame(0, &down.encode());
        assert_eq!(link.heard(), [heard], "{down:?}");
    }
    for quiet in [Down::Done(crate::wire::Asked::KeptSwap), Down::Refused { asked: crate::wire::Asked::SendTo, code: Code::NoMember, retry_after_ms: 0 }] {
        link.frame(0, &quiet.encode());
        assert_eq!(link.heard(), [], "{quiet:?} needs nothing: the member's leaving is told apart");
    }
    link.leave(&room);
    assert_eq!(sockets.take(), [Asked::Close(0)]);
    link.frame(0, &Down::Joined(3).encode());
    assert_eq!((link.heard(), link.room(&room)), (vec![], None), "a socket let go is heard no more");
}

#[test]
fn devices_joining_together_share_the_clock_request() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    link.frame(0, &welcome(1, vec![]));
    sockets.take();
    for peer in [2, 3] {
        link.frame(0, &Down::Joined(peer).encode());
        link.sample_group_clock(&room, 1);
    }
    let sent = sockets.take();
    assert!(matches!(&sent[..], [Asked::Send(0, frame)] if matches!(read_up(frame), Up::Time(_))));
    for peer in [2, 3] {
        link.frame(0, &Down::Left(peer).encode());
    }
    link.at(100_000);
    link.frame(0, &Down::Time { t1: UNIX, t2: UNIX, t3: UNIX }.encode());
    link.sample_group_clock(&room, 2);
    assert!(sockets.take().is_empty(), "both devices left before the slow reply");
}

#[test]
fn the_server_s_time_is_read_from_the_way_there_and_back() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Meeting);
    link.ask_time(&room);
    link.at(300_000);
    link.frame(0, &welcome(1, vec![]));
    let sent = sockets.take().into_iter().find_map(|a| if let Asked::Send(_, f) = a { Some(f) } else { None }).unwrap();
    let Up::Time(t1) = read_up(&sent) else { panic!("a time request") };
    assert_eq!(t1, UNIX + 300_000, "stamped as it left, after the welcome");
    // The server's clock is 2 s ahead; the way there and back takes 40 ms.
    let server = t1 + 20_000 + 2 * S;
    link.at(340_000);
    link.frame(0, &Down::Time { t1, t2: server, t3: server }.encode());
    assert_eq!(link.heard().pop(), Some(Heard::Time { room: room.clone(), ms: (UNIX + 340_000 + 2 * S) / 1000, rtt_us: 40_000 }));
    link.ask_time(&room);
    let Some(Asked::Send(_, f)) = sockets.take().pop() else { panic!("sent at once") };
    let Up::Time(t1) = read_up(&f) else { panic!("a time request") };
    link.at(380_000);
    let server = t1 + 20_000 + 2 * S;
    link.frame(0, &Down::Time { t1, t2: server, t3: server }.encode());
    assert_eq!(link.heard(), [Heard::Time { room, ms: (UNIX + 380_000 + 2 * S) / 1000, rtt_us: 40_000 }]);
}

#[test]
fn a_dropped_connection_comes_back_after_a_random_short_wait_that_grows_while_connecting_fails() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    link.frame(0, &welcome(1, vec![2, 3]));
    link.heard();
    link.ended(0, Ended::Dropped);
    sockets.take();
    assert_eq!(link.heard(), [Heard::Left { room: room.clone(), member: Member(2) }, Heard::Left { room: room.clone(), member: Member(3) }], "no refusal: a drop is quiet");
    let mut now = 0;
    for failures in 0..10 {
        let Some(RoomState::Waiting { until, refused: None }) = link.room(&room) else { panic!("waiting") };
        let (low, high) = ((RETRY_US.0 << failures.min(8)).min(RETRY_IN_VIEW_US / 2), (RETRY_US.1 << failures.min(8)).min(RETRY_IN_VIEW_US));
        assert!((low..=high).contains(&(until - now)), "after {failures} failures: {} s", (until - now) / S);
        assert_eq!(link.due_at(), Some(until));
        link.at(until - 1);
        link.tick();
        assert_eq!(sockets.take(), [], "not before its time");
        now = until;
        link.at(now);
        link.tick();
        let id = opened(&sockets.take());
        link.ended(id, Ended::Dropped);
    }
    let id = {
        link.at(link.due_at().unwrap());
        link.tick();
        opened(&sockets.take())
    };
    link.frame(id, &welcome(7, vec![]));
    link.ended(id, Ended::Closed { code: 1001 });
    let Some(RoomState::Waiting { until, .. }) = link.room(&room) else { panic!("waiting") };
    assert!(until - link.now() <= RETRY_US.1, "a welcome starts the waits afresh");
}

/// A blip on a connection that held costs well under a second. The quick try is one per held connection:
/// a server that welcomes and drops every time is not asked several times a second.
#[test]
fn a_connection_that_held_is_tried_again_quickly_once_before_the_usual_waits() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    let mut id = opened(&sockets.take());
    let wait = || {
        let Some(RoomState::Waiting { until, refused: None }) = link.room(&room) else { panic!("waiting") };
        until - link.now()
    };
    let again = |link: &Link| {
        link.at(link.due_at().unwrap());
        link.tick();
        opened(&sockets.take())
    };
    for (how, held_for, quickly) in [(Ended::Dropped, HELD_US, true), (Ended::Closed { code: 1012 }, HELD_US, true), (Ended::Dropped, HELD_US - 1, false)] {
        link.frame(id, &welcome(1, vec![2]));
        link.at(link.now() + held_for);
        link.ended(id, how.clone());
        if quickly {
            assert!((QUICK_RETRY_US.0..=QUICK_RETRY_US.1).contains(&wait()), "{how:?}: {} ms", wait() / 1000);
            // The network is not back yet. The usual first wait follows, not a doubled one.
            id = again(&link);
            link.ended(id, Ended::Dropped);
        }
        assert!((RETRY_US.0..=RETRY_US.1).contains(&wait()), "{how:?} after {held_for}: {} ms", wait() / 1000);
        id = again(&link);
    }
}

#[test]
fn a_busy_group_leaves_each_device_its_own_part_of_the_retry_window() {
    // Member numbers can have gaps and come in any order.
    let players: Vec<u16> = (0..20).map(|i| 13 + 191 * i).collect();
    for (i, &me) in players.iter().enumerate() {
        let others: Vec<_> = players.iter().rev().copied().filter(|n| *n != me).collect();
        let (link, sockets) = link();
        let room = room();
        link.join(&room, RoomKind::Group);
        let id = opened(&sockets.take());
        link.frame(id, &welcome(me, others));
        link.at(HELD_US);
        link.ended(id, Ended::Dropped);
        let width = (RETRY_US.1 - RETRY_US.0) / players.len() as i64;
        let start = RETRY_US.0 + width * i as i64;
        let delay = link.due_at().unwrap() - link.now();
        assert!((start..start + width).contains(&delay), "device {i} reconnected after {delay} us");
    }
}

#[test]
fn starting_a_busy_group_uses_the_recent_device_order_even_without_member_numbers() {
    let ids: Vec<_> = (0..20).map(|i| format!("device-{i:02}")).collect();
    for (i, me) in ids.iter().enumerate() {
        let (link, sockets) = link();
        let room = room();
        let mut others: Vec<_> = ids.iter().rev().filter(|id| *id != me).map(|id| crate::Seen {
            device: id.clone(), name: "Player".into(), kind: Default::default(), last_ms: UNIX / 1000, online: false, own_name: String::new(), chosen_name: None }).collect();
        others.push(crate::Seen { device: "a-retired".into(), name: "Player".into(), kind: Default::default(), last_ms: 0, online: false, own_name: String::new(), chosen_name: None });
        link.restore_group(&room, me, &others, false);
        assert!(sockets.take().is_empty());
        let width = (RETRY_US.1 - QUICK_RETRY_US.0) / ids.len() as i64;
        let start = QUICK_RETRY_US.0 + width * i as i64;
        let delay = link.due_at().unwrap() - link.now();
        assert!((start..start + width).contains(&delay), "device {i} scheduled after {delay} us");
    }
}

#[test]
fn a_large_group_spreads_automatic_reconnects_but_an_action_connects_now() {
    for (kind, size, range) in [
        (RoomKind::Group, 15, QUICK_RETRY_US),
        (RoomKind::Group, 16, RETRY_US),
        (RoomKind::Group, 20, RETRY_US),
        (RoomKind::Jam, 20, QUICK_RETRY_US),
    ] {
        let (link, sockets) = link();
        let room = room();
        link.join(&room, kind);
        let id = opened(&sockets.take());
        link.frame(id, &welcome(1, (2..=size).collect()));
        link.at(HELD_US);
        link.ended(id, Ended::Closed { code: 1012 });
        let Some(RoomState::Waiting { until, refused: None }) = link.room(&room) else { panic!("waiting") };
        assert!((range.0..=range.1).contains(&(until - link.now())), "{kind:?} of {size}");
        link.check_route(Some(1));
        let next = opened(&sockets.take());
        assert_ne!(id, next, "the press reopened the socket without waiting");
        link.ended(next, Ended::Dropped);
        let wait = link.due_at().unwrap() - link.now();
        assert!((RETRY_US.0..=RETRY_US.1).contains(&wait), "the first real failure starts the usual backoff");
    }
}

#[test]
fn a_refusal_is_a_state_with_the_time_to_try_again() {
    let room = room();
    let wait = |code: u16| {
        let (link, _) = link();
        link.join(&room, RoomKind::Group);
        link.ended(0, Ended::Closed { code });
        let heard = link.heard();
        (link.room(&room), heard)
    };
    let (state, heard) = wait(4006);
    let Some(RoomState::Waiting { until, refused: Some(Refusal::DailyWall) }) = state else { panic!("{state:?}") };
    // The tests' clock starts at 22:13:20 UTC: midnight is 6,400 s later.
    assert!((6_400 * S..=6_400 * S + WALL_SPREAD_US).contains(&until), "after midnight UTC: {} s", until / S);
    assert_eq!(heard, [Heard::Refused { room: room.clone(), asked: room::Asked::Join, reason: Refusal::DailyWall }]);
    let Some(RoomState::Waiting { until, refused: Some(Refusal::Limit) }) = wait(4005).0 else { panic!("too many rooms") };
    assert!(until >= ROOMS_WAIT_US, "a minute at least");
    assert!(matches!(wait(4003).0, Some(RoomState::Waiting { refused: Some(Refusal::Limit), .. })), "a full room");
    assert_eq!(wait(4001).0, Some(RoomState::Stopped(Refusal::Version)), "not tried again");
    assert_eq!(wait(4002).0, Some(RoomState::Stopped(Refusal::Invalid)));
    let (state, heard) = wait(4004);
    assert_eq!((state, heard), (None, vec![Heard::Closed { room: room.clone() }]), "a meeting room's end");
    let (link, _) = link();
    link.join(&room, RoomKind::Group);
    link.ended(0, Ended::Status { status: 503, body: "<h1>Service unavailable</h1>".into() });
    assert!(matches!(link.room(&room), Some(RoomState::Waiting { refused: Some(Refusal::Unavailable), .. })), "the server could not run");
    assert_eq!(link.due_at().map(|d| d <= RETRY_US.1), Some(true));
}

#[test]
fn cloudflares_daily_limit_page_waits_for_midnight_like_the_servers_own_wall() {
    let (link, _) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    link.ended(0, Ended::Status { status: 429, body: "<title>Worker exceeded resource limits | Cloudflare</title><span>Error 1027</span>".into() });
    let Some(RoomState::Waiting { until, refused: Some(Refusal::DailyWall) }) = link.room(&room) else { panic!("{:?}", link.room(&room)) };
    assert!((6_400 * S..=6_400 * S + WALL_SPREAD_US).contains(&until), "after midnight UTC: {} s", until / S);
    assert_eq!(link.heard(), [Heard::Refused { room: room.clone(), asked: room::Asked::Join, reason: Refusal::DailyWall }]);
}

#[test]
fn a_frame_this_version_cannot_read_stops_the_room() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    link.frame(0, &welcome(1, vec![2]));
    link.heard();
    sockets.take();
    link.frame(0, &[0x99]);
    assert_eq!(link.heard(), [Heard::Left { room: room.clone(), member: Member(2) }, Heard::Refused { room: room.clone(), asked: room::Asked::Join, reason: Refusal::Invalid }]);
    assert_eq!((sockets.take(), link.room(&room), link.due_at()), (vec![Asked::Close(0)], Some(RoomState::Stopped(Refusal::Invalid)), None));
}

#[test]
fn a_keep_alive_goes_out_after_fifty_seconds_without_traffic() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    assert_eq!(link.ping_at(), None, "nothing to keep up before the welcome");
    link.at(S);
    link.frame(0, &welcome(1, vec![]));
    sockets.take();
    assert_eq!(link.ping_at(), Some(S + PING_AFTER_US));
    link.at(30 * S);
    link.send(&room, To::Everyone, b"x".to_vec());
    assert_eq!(link.ping_at(), Some(30 * S + PING_AFTER_US), "traffic puts it off");
    link.at(79 * S);
    link.keep_alive();
    assert_eq!(sockets.take().len(), 1, "the frame sent before, only");
    link.at(80 * S);
    link.keep_alive();
    assert_eq!(sockets.take(), [Asked::Ping(0)]);
    assert_eq!(link.ping_at(), Some(80 * S + PONG_WAIT_US));
    link.pong(0);
    assert_eq!(link.ping_at(), Some(130 * S));
    link.leave_all();
    assert_eq!(link.ping_at(), None);
}

#[test]
fn stale_frames_and_impossible_clock_samples_do_not_change_the_connection() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    link.frame(0, &welcome(1, vec![]));
    link.heard();
    link.ask_time(&room);
    link.frame(0, &Down::Time { t1: UNIX, t2: i64::MIN, t3: i64::MAX }.encode());
    assert!(link.heard().is_empty());
    link.ended(0, Ended::Dropped);
    let retry = link.due_at();
    link.frame(0, &welcome(2, vec![]));
    assert_eq!(link.due_at(), retry);
    assert!(link.heard().is_empty());
    assert_eq!(opened(&sockets.take()), 0);
}

#[test]
fn a_socket_that_never_welcomes_us_is_replaced() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    let id = opened(&sockets.take());
    link.at(15_000_000);
    link.tick();
    assert_eq!(sockets.take(), [Asked::Close(id)]);
    link.frame(id, &welcome(4, vec![]));
    assert!(link.heard().is_empty());
    link.at(link.due_at().unwrap());
    link.tick();
    let next = opened(&sockets.take());
    assert_ne!(id, next);
    link.frame(next, &welcome(5, vec![]));
    assert_eq!(link.room(&room), Some(RoomState::Open));
    assert_eq!(link.due_at(), None);
}

#[test]
fn reconnect_does_not_dispatch_commands_from_a_previous_session() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    link.frame(0, &welcome(1, vec![2]));
    link.ended(0, Ended::Dropped);
    link.send(&room, To::Member(Member(2)), b"old".to_vec());
    link.at(link.due_at().unwrap());
    link.tick();
    let next = opened(&sockets.take());
    link.send(&room, To::Member(Member(2)), b"also old".to_vec());
    link.frame(next, &welcome(1, vec![2]));
    assert!(sockets.take().is_empty(), "a member number can now mean a different device");
}

#[test]
fn a_v2_welcome_stops_the_connection_before_queued_messages_leave() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    sockets.take();
    link.send(&room, To::Everyone, b"queued".to_vec());
    let mut wrong = welcome(1, vec![]);
    wrong[1] = 2;
    link.frame(0, &wrong);
    assert_eq!(sockets.take(), [Asked::Close(0)]);
    assert_eq!(link.room(&room), Some(RoomState::Stopped(Refusal::Invalid)));
    assert_eq!(link.due_at(), None);
}

#[test]
fn outgoing_traffic_cannot_hide_a_dead_route_and_a_late_pong_cannot_revive_it() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    link.frame(0, &welcome(1, vec![2]));
    link.heard();
    for time in [40, 80, 100] {
        link.at(time * S);
        link.send(&room, To::Everyone, vec![1]);
        link.keep_alive();
    }
    assert_eq!(sockets.take().last(), Some(&Asked::Ping(0)));
    link.at(100 * S + PONG_WAIT_US);
    link.keep_alive();
    assert_eq!(sockets.take(), [Asked::Close(0)]);
    assert_eq!(link.heard(), [Heard::Left { room: room.clone(), member: Member(2) }]);
    link.at(link.due_at().unwrap());
    link.tick();
    let new = opened(&sockets.take());
    link.frame(new, &welcome(1, vec![]));
    link.at(link.ping_at().unwrap());
    link.keep_alive();
    let due = link.ping_at();
    link.pong(0);
    assert_eq!(link.ping_at(), due);
    link.pong(new);
    assert!(link.ping_at() > due);
}

#[test]
fn only_the_matching_answer_can_replace_a_command_probe() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    link.frame(0, &welcome(1, vec![2]));
    sockets.take();
    link.check_route(Some(1));
    link.at(20_000);
    link.answered(1);
    assert_eq!(link.urgent_at(), None);
    assert!(sockets.take().is_empty(), "a round trip needs no other probe");

    link.check_route(Some(2));
    link.at(60_000);
    link.check_route(Some(3));
    link.answered(2);
    link.frame(0, &Down::Joined(3).encode());
    link.at(120_000);
    link.check_urgent();
    assert_eq!(sockets.take(), [Asked::Ping(0)], "neither an older answer nor incoming traffic checks the last press");
    assert_eq!(link.urgent_at(), Some(20_000 + PROBE_MIN_US), "the first deadline holds");
    link.answered(3);
    assert!(link.urgent_at().is_some(), "a late answer leaves the outstanding ping alone");
    link.pong(0);
    assert_eq!(link.urgent_at(), None);

    link.check_route(Some(4));
    link.network_back();
    link.answered(4);
    assert_eq!(sockets.take(), [Asked::Ping(0)], "a change of network always checks the socket now");
    link.pong(0);
    link.check_route(Some(5));
    link.at(10 * S);
    link.check_urgent();
    assert_eq!(sockets.take(), [Asked::Ping(0)], "after a suspended timer, send a ping before closing anything");
    link.pong(0);
    assert_eq!(link.urgent_at(), None);
}

#[test]
fn bursts_of_edits_share_one_probe_and_cannot_extend_its_deadline() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    link.frame(0, &welcome(1, vec![]));
    sockets.take();
    link.probe(&room);
    link.at(PROBE_MIN_US / 2);
    link.probe(&room);
    assert_eq!(sockets.take(), [Asked::Ping(0)]);
    assert_eq!(link.ping_at(), Some(PROBE_MIN_US));
    link.at(PROBE_MIN_US);
    link.keep_alive();
    assert_eq!(sockets.take(), [Asked::Close(0)]);
    link.probe(&room);
    assert!(sockets.take().is_empty());
}

#[test]
fn edit_probes_adapt_to_slow_routes_and_only_the_first_retry_is_fast() {
    let (link, sockets) = link();
    let room = room();
    link.join(&room, RoomKind::Group);
    link.at(S);
    link.frame(0, &welcome(1, vec![]));
    sockets.take();
    link.probe(&room);
    assert_eq!(link.ping_at(), Some(3 * S));
    link.at(2 * S);
    link.keep_alive();
    assert_eq!(sockets.take(), [Asked::Ping(0)]);
    link.pong(0);
    link.probe(&room);
    assert_eq!(link.ping_at(), Some(6 * S));
    link.at(6 * S);
    link.keep_alive();
    assert_eq!(sockets.take(), [Asked::Ping(0), Asked::Close(0)]);
    let retry = link.due_at().unwrap();
    assert!((25_000..125_000).contains(&(retry - 6 * S)));
    link.at(retry);
    link.tick();
    link.ended(opened(&sockets.take()), Ended::Dropped);
    assert!(link.due_at().unwrap() >= retry + S);
}

#[test]
fn a_private_server_stops_a_group_without_its_key_and_lets_a_jam_s_guest_wait_for_the_host() {
    let sockets = Arc::new(Recorded::default());
    let link = Link::new("https://sync.example".into(), Some("in".into()), sockets.clone(), Arc::new(AtomicU64::new(0)), 0, UNIX);
    let refused = Ended::Closed { code: Code::AuthRequired.number() };
    for (kind, stops) in [(RoomKind::Group, true), (RoomKind::Meeting, true), (RoomKind::Jam, false)] {
        let room = RoomName::random();
        link.join(&room, kind);
        let asked = sockets.take();
        assert!(matches!(&asked[..], [Asked::Open(_, url)] if url.ends_with("&auth=in")), "{asked:?}");
        link.ended(opened(&asked), refused.clone());
        match link.room(&room) {
            Some(RoomState::Stopped(Refusal::AuthKey)) => assert!(stops),
            Some(RoomState::Waiting { until, refused: None }) => assert!(!stops && until <= 10 * S),
            other => panic!("{kind:?}: {other:?}"),
        }
        assert_eq!(link.heard().len(), usize::from(stops), "a guest is told nothing: the host may come");
        link.leave(&room);
        sockets.take();
    }
}
