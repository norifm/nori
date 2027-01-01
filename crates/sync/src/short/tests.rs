use std::cell::RefCell;

use super::*;
use crate::hub::{Hub, HubLink, MEETING_JOINS, MEETING_MS};

const LINK: &str = "nori://pair#v=1&s=aHR0cHM6Ly9zeW5jLmV4YW1wbGU&r=room";
const SERVER: &str = "https://sync.example";

/// A server whose every word the test sees and chooses: what each side sends is kept, and the test hands
/// each side what it hears.
#[derive(Default)]
struct Wire {
    sent: RefCell<Vec<(RoomName, To, Vec<u8>)>>,
    joined: RefCell<Vec<RoomName>>,
    left: RefCell<Vec<RoomName>>,
}

impl Wire {
    fn take(&self) -> Vec<Vec<u8>> {
        self.sent.borrow_mut().drain(..).map(|(_, _, payload)| payload).collect()
    }
}

impl Relay for Wire {
    fn join(&self, room: &RoomName, _: RoomKind) {
        self.joined.borrow_mut().push(room.clone());
    }
    fn leave(&self, room: &RoomName) {
        self.left.borrow_mut().push(room.clone());
    }
    fn send(&self, room: &RoomName, to: To, payload: Vec<u8>) {
        self.sent.borrow_mut().push((room.clone(), to, payload));
    }
    fn ask_time(&self, _: &RoomName) {}
    fn swap_copy(&self, _: &RoomName, _: [u8; 32], _: crate::room::Replaces, _: Vec<u8>) {}
    fn get_copy(&self, _: &RoomName) {}
    fn copy_off(&self, _: &RoomName, _: [u8; 32], _: [u8; 32], _: Option<[u8; 32]>) {}
}

fn said(room: &RoomName, from: u32, payload: Vec<u8>) -> Heard {
    Heard::Message { room: room.clone(), from: Member(from), alone: true, payload }
}

/// The showing device, alone in its room with its code on screen.
fn showing(wire: &Wire) -> Showing {
    let s = Showing::start(wire);
    let room = s.room().clone();
    let s = s.heard(wire, Heard::Joined { room, me: Member(1), members: vec![] }, Some(LINK)).unwrap();
    assert!(s.text().is_some(), "shown once alone in its room");
    s
}

/// The typing device for `code`, in the room with the showing device, member 1: its first word sent.
fn seeking(wire: &Wire, code: &ShortCode) -> Seeking {
    let mut s = Seeking::start(wire, code.clone(), SERVER.into());
    let room = code.room();
    assert_eq!(s.heard(wire, Heard::Joined { room, me: Member(2), members: vec![Member(1)] }), None);
    s
}

/// The same public part with another secret: the same room, the wrong code.
fn wrong(code: &ShortCode) -> ShortCode {
    let mut other = code.clone();
    other.0[LENGTH - 1] = if other.0[LENGTH - 1] == b'2' { b'3' } else { b'2' };
    other
}

/// Runs one attempt between a showing device and a typing one that typed `typed`, as members 1 and 2:
/// what the typing device came to, and the showing device after it.
fn attempt(typed: impl FnOnce(&ShortCode) -> ShortCode) -> (Option<Sought>, Option<Showing>, ShortCode) {
    let (a, b) = (Wire::default(), Wire::default());
    let shown = showing(&b);
    let code = shown.code.clone();
    let room = code.room();
    let mut typing = seeking(&a, &typed(&code));
    let mut shown = Some(shown);
    let mut sought = None;
    // The server passes everything on, each way in turn, until neither says more.
    for _ in 0..4 {
        for payload in a.take() {
            shown = shown.and_then(|s| s.heard(&b, said(&room, 2, payload), Some(LINK)));
        }
        for payload in b.take() {
            sought = sought.or(typing.heard(&a, said(&room, 1, payload)));
        }
    }
    // The server tells the showing device that the typing device left.
    if !a.left.borrow().is_empty() {
        shown = shown.and_then(|s| s.heard(&b, Heard::Left { room: room.clone(), member: Member(2) }, Some(LINK)));
    }
    (sought, shown, code)
}

#[test]
fn a_code_reads_with_spaces_dashes_and_either_case_and_never_with_look_alikes() {
    let code = ShortCode::parse("k7m-2qx 9hd").unwrap();
    assert_eq!(code.text(), "K7M-2QX-9HD");
    assert_eq!(ShortCode::parse(" K7M2QX9HD\n"), Some(code));
    for typo in ["K7M-2QX-9H", "K7M-2QX-9HDD", "K7M-2QX-9H0", "K7M-2QX-9HO", "K7M-2QX-9H1", "K7M-2QX-9HI", "K7M-2QX-9HL", "K7M_2QX_9HD", "nori://pair#v=1"] {
        assert_eq!(ShortCode::parse(typo), None, "{typo}");
    }
    for _ in 0..200 {
        let code = ShortCode::random();
        assert_eq!(ShortCode::parse(&code.text()), Some(code));
    }
}

#[test]
fn the_room_comes_from_the_public_part_alone() {
    let code = ShortCode::parse("K7M2QX9HD").unwrap();
    assert_eq!(code.room(), ShortCode::parse("K7M2ZZZZZ").unwrap().room(), "the secret part names nothing");
    assert_ne!(code.room(), ShortCode::parse("K7M3QX9HD").unwrap().room());
    assert!(RoomName::parse(code.room().as_str()).is_some(), "a room's name the server takes");
}

#[test]
fn the_right_code_hands_over_the_link_and_the_code_is_spent() {
    let (sought, shown, code) = attempt(ShortCode::clone);
    assert_eq!(sought, Some(Sought::Link(LINK.into())));
    let next = shown.expect("a new code");
    assert_ne!(next.room, code.room(), "used once: a new room for the next device");
    assert_eq!(next.text(), None, "shown once the new room is joined");
}

#[test]
fn a_wrong_code_learns_nothing_and_the_shown_code_changes() {
    let (sought, shown, code) = attempt(wrong);
    assert_eq!(sought, Some(Sought::Refused(PairingRefused::WrongCode)));
    assert_ne!(shown.expect("a new code").code, code, "one guess per code");
}

#[test]
fn nothing_but_proofs_goes_before_both_proved_the_key() {
    let (a, b) = (Wire::default(), Wire::default());
    let shown = showing(&b);
    let room = shown.room().clone();
    let mut typing = seeking(&a, &wrong(&shown.code));
    let start = a.take().remove(0);
    let shown = shown.heard(&b, said(&room, 2, start), Some(LINK)).unwrap();
    let answer = b.take().remove(0);
    assert!(matches!(Say::read(&answer), Some(Say::Answer { .. })));
    assert_eq!(typing.heard(&a, said(&room, 1, answer)), Some(Sought::Refused(PairingRefused::WrongCode)));
    assert!(a.take().is_empty(), "no proof for a key it does not share");
    // A typing device that sends a proof anyway, made under its own key, gets no link.
    let forged = Say::Proof(&[7; 32]).bytes();
    let next = shown.heard(&b, said(&room, 2, forged), Some(LINK)).unwrap();
    assert!(b.take().is_empty(), "no link");
    assert_ne!(next.room, room);
}

#[test]
fn replayed_messages_of_an_earlier_exchange_open_nothing() {
    // An exchange that succeeded, as the server saw it.
    let (a, b) = (Wire::default(), Wire::default());
    let shown = showing(&b);
    let code = shown.code.clone();
    let room = code.room();
    let mut typing = seeking(&a, &code);
    let start = a.take().remove(0);
    let shown = shown.heard(&b, said(&room, 2, start.clone()), Some(LINK)).unwrap();
    let answer = b.take().remove(0);
    typing.heard(&a, said(&room, 1, answer.clone()));
    let proof = a.take().remove(0);
    shown.heard(&b, said(&room, 2, proof.clone()), Some(LINK));
    // The server keeps a device with the same code in the room and plays the old words to it again: its
    // new SPAKE2 run makes another key, so the old answer proves nothing.
    let again = Wire::default();
    let shown_again = Showing::start(&again).heard(&again, Heard::Joined { room: room.clone(), me: Member(1), members: vec![] }, Some(LINK)).unwrap();
    let shown_again = Showing { code: code.clone(), room: room.clone(), ..shown_again };
    let shown_again = shown_again.heard(&again, said(&room, 2, start), Some(LINK)).unwrap();
    again.take();
    let next = shown_again.heard(&again, said(&room, 2, proof), Some(LINK));
    assert!(again.take().is_empty(), "an old proof gets no link");
    assert_ne!(next.unwrap().code, code);
    // And a typing device hearing the old answer fails before it says anything.
    let replay = Wire::default();
    let mut typing = seeking(&replay, &code);
    replay.take();
    assert_eq!(typing.heard(&replay, said(&room, 1, answer)), Some(Sought::Refused(PairingRefused::WrongCode)));
    assert!(replay.take().is_empty());
}

#[test]
fn a_server_in_the_middle_gets_one_guess_each_way_and_no_link() {
    let (a, b, eve) = (Wire::default(), Wire::default(), Wire::default());
    let shown = showing(&b);
    let code = shown.code.clone();
    let room = code.room();
    let mut typing = seeking(&a, &code);
    let start = a.take().remove(0);
    // The server answers the typing device itself, with a guess at the secret part.
    let guess = wrong(&code);
    let shown_by_eve = Showing { code: guess.clone(), room: room.clone(), state: Shown::Open, rooms: 1 };
    shown_by_eve.heard(&eve, said(&room, 2, start), Some("nori://pair#v=1&eve"));
    let eve_answer = eve.take().remove(0);
    assert_eq!(typing.heard(&a, said(&room, 1, eve_answer)), Some(Sought::Refused(PairingRefused::WrongCode)));
    // And plays the typing device to the showing one, with another guess.
    let mut eve_typing = seeking(&eve, &guess);
    let eve_start = eve.take().remove(0);
    let shown = shown.heard(&b, said(&room, 2, eve_start), Some(LINK)).unwrap();
    let answer = b.take().remove(0);
    assert_eq!(eve_typing.heard(&eve, said(&room, 1, answer)), Some(Sought::Refused(PairingRefused::WrongCode)));
    // Without a proof it leaves: the showing device counts the attempt and shows a new code.
    let next = shown.heard(&b, Heard::Left { room: room.clone(), member: Member(2) }, Some(LINK)).unwrap();
    assert!(b.take().is_empty(), "the link never went");
    assert_ne!(next.code, code);
}

#[test]
fn a_link_changed_on_the_way_is_refused() {
    let (a, b) = (Wire::default(), Wire::default());
    let shown = showing(&b);
    let room = shown.room().clone();
    let mut typing = seeking(&a, &shown.code);
    let shown = shown.heard(&b, said(&room, 2, a.take().remove(0)), Some(LINK)).unwrap();
    typing.heard(&a, said(&room, 1, b.take().remove(0)));
    shown.heard(&b, said(&room, 2, a.take().remove(0)), Some(LINK));
    let payload = b.take().remove(0);
    let Some(Say::Link(sealed)) = Say::read(&payload) else { panic!("the link") };
    let mut bytes = sealed.to_vec();
    *bytes.last_mut().unwrap() ^= 1;
    assert_eq!(typing.heard(&a, said(&room, 1, Say::Link(&bytes).bytes())), Some(Sought::Refused(PairingRefused::Tampered)));
}

#[test]
fn a_code_with_nobody_in_its_room_says_where_it_looked() {
    let wire = Wire::default();
    let code = ShortCode::parse("K7M2QX9HD").unwrap();
    let mut s = Seeking::start(&wire, code.clone(), SERVER.into());
    let nobody = s.heard(&wire, Heard::Joined { room: code.room(), me: Member(1), members: vec![] });
    assert_eq!(nobody, Some(Sought::Refused(PairingRefused::NoDevice { server: SERVER.into() })));
    assert_eq!(*wire.left.borrow(), [code.room()], "it does not stay in the room it opened");
}

#[test]
fn the_showing_device_moves_on_from_a_taken_room_and_gives_up_after_its_last() {
    let wire = Wire::default();
    let mut s = Showing::start(&wire);
    for joined in 1..MOST_ROOMS {
        let room = s.room().clone();
        s = s.heard(&wire, Heard::Joined { room: room.clone(), me: Member(2), members: vec![Member(1)] }, Some(LINK)).expect("another code");
        assert_eq!(wire.joined.borrow().len(), usize::from(joined) + 1);
        assert_ne!(*s.room(), room);
    }
    let room = s.room().clone();
    assert!(s.heard(&wire, Heard::Closed { room }, Some(LINK)).is_none(), "no more short codes: the QR code still pairs");
    assert_eq!(wire.left.borrow().len(), usize::from(MOST_ROOMS));
}

/// The new device's side and a typing device's, each on its own connection to the hub.
fn on_hub(hub: &Hub) -> (HubLink, Showing, ShortCode) {
    let shower = hub.link();
    let s = Showing::start(&shower);
    let heard = shower.heard();
    let mut s = Some(s);
    for h in heard {
        s = s.and_then(|s| s.heard(&shower, h, Some(LINK)));
    }
    let s = s.unwrap();
    let code = s.code.clone();
    (shower, s, code)
}

/// Runs a showing device and typing devices on the hub until none hears more: what each typing device
/// came to.
fn run(shower: &HubLink, mut shown: Option<Showing>, typing: &mut [(&HubLink, &mut Seeking)]) -> (Vec<Option<Sought>>, Option<Showing>) {
    let mut sought: Vec<Option<Sought>> = vec![None; typing.len()];
    loop {
        let mut any = false;
        for h in shower.heard() {
            any = true;
            shown = shown.and_then(|s| s.heard(shower, h, Some(LINK)));
        }
        for (i, (link, seeking)) in typing.iter_mut().enumerate() {
            for h in link.heard() {
                any = true;
                if let Some(s) = seeking.heard(*link, h) {
                    sought[i] = Some(s);
                }
            }
        }
        if !any {
            return (sought, shown);
        }
    }
}

#[test]
fn a_second_device_racing_the_first_is_turned_away() {
    let hub = Hub::new(0);
    let (shower, shown, code) = on_hub(&hub);
    let (first, second) = (hub.link(), hub.link());
    let mut one = Seeking::start(&first, code.clone(), SERVER.into());
    let mut two = Seeking::start(&second, code.clone(), SERVER.into());
    let (sought, _) = run(&shower, Some(shown), &mut [(&first, &mut one), (&second, &mut two)]);
    assert_eq!(sought, [Some(Sought::Link(LINK.into())), Some(Sought::Refused(PairingRefused::Gone))], "a meeting room holds two");
    // After the first, the code is spent: typed again, it finds nobody.
    let third = hub.link();
    let mut three = Seeking::start(&third, code, SERVER.into());
    let (sought, _) = run(&shower, None, &mut [(&third, &mut three)]);
    assert_eq!(sought, [Some(Sought::Refused(PairingRefused::NoDevice { server: SERVER.into() }))]);
}

#[test]
fn a_code_past_its_five_minutes_finds_nobody() {
    let hub = Hub::new(0);
    let (shower, shown, code) = on_hub(&hub);
    hub.advance(MEETING_MS);
    let (_, shown) = run(&shower, Some(shown), &mut []);
    assert!(shown.is_some_and(|s| s.code != code), "the room closed: another code");
    let late = hub.link();
    let mut seeking = Seeking::start(&late, code, SERVER.into());
    let (sought, _) = run(&shower, None, &mut [(&late, &mut seeking)]);
    assert_eq!(sought, [Some(Sought::Refused(PairingRefused::NoDevice { server: SERVER.into() }))], "closed for its hour");
}

#[test]
fn the_server_admits_a_meeting_room_s_joins_only_so_often() {
    let hub = Hub::new(0);
    let room = ShortCode::parse("K7M2QX9HD").unwrap().room();
    for _ in 0..MEETING_JOINS {
        let link = hub.link();
        link.join(&room, RoomKind::Meeting);
        assert!(matches!(link.heard()[..], [Heard::Joined { .. }]));
        link.leave(&room);
    }
    let sprayer = hub.link();
    sprayer.join(&room, RoomKind::Meeting);
    assert_eq!(sprayer.heard(), [Heard::Closed { room }], "used up");
}
