use std::time::Duration;

use super::*;
use crate::hub::{Hub, HubLink};
use crate::profile::tests::{browser, navidrome, phone, youtube};
use crate::room::Relay;
use crate::session::SyncEvent;
use crate::testing::{pair, settle, shown, Device, Meeting, SERVER};

const NOW: i64 = 1_700_000_000_000;

fn start(link: &HubLink, name: &str) -> Joining {
    Joining::start(Some(link), SERVER.into(), name.into(), &browser(), None, Duration::ZERO, NOW)
}

/// A meeting of MacBook, the new device, and Pixel, which took its code.
fn meeting<'a>(mac: &'a HubLink, pixel: &'a HubLink) -> Meeting<'a> {
    let mut joining = start(mac, "MacBook");
    let link = shown(mac, &mut joining);
    let admitting = Admitting::read(&link, "Pixel".into(), None).unwrap();
    admitting.check(pixel);
    Meeting { joining, new: mac, admitting, old: pixel }
}

/// Runs `m` to both questions: the words each screen shows.
fn asked(m: &mut Meeting, servers: &[SavedServer]) -> (Vec<String>, Confirmation) {
    let (joins, admits) = m.run(None, servers);
    let [JoinStep::Confirm { name, words }] = &joins[..] else { panic!("one question on the new device") };
    assert_eq!(name, "Pixel", "Join Pixel's devices?");
    let [AdmitStep::Confirm(c)] = &admits[..] else { panic!("one question on the device with the profiles: {admits:?}") };
    (words.clone(), c.clone())
}

fn join_steps(link: &HubLink, joining: &mut Joining, now: Duration) -> Vec<JoinStep> {
    link.heard().into_iter().filter_map(|h| joining.heard(link, h, now)).collect()
}

#[test]
fn the_first_pairing_makes_the_group_and_the_new_device_gets_its_key() {
    let hub = Hub::new(NOW);
    let mut pixel = Device::new(&hub, "Pixel", phone(), vec![navidrome("a", "https://music.example"), youtube("y")]);
    let mut mac = Device::new(&hub, "MacBook", phone(), vec![]);
    let confirm = pair(&mut pixel, &mut mac, NOW);
    assert_eq!((confirm.name.as_str(), confirm.profiles, confirm.leaves, confirm.asks_keep_copy), ("MacBook", 2, None, true));
    let (p, m) = (pixel.session(), mac.session.as_ref().unwrap());
    assert_eq!(p.key(), m.key(), "one key");
    assert_eq!(m.server(), SERVER, "the code carried the server");
    assert!(m.keeps_copy(), "the answer the first pairing carried");
    settle(&mut [&mut pixel, &mut mac], NOW);
    assert_eq!(mac.names(), ["Home", "YT"]);
    assert!(pixel.take_events().is_empty(), "no news: the Pixel let it in");
    assert_eq!(pixel.session().devices().iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["MacBook"], "listed from the key on");
}

#[test]
fn both_screens_show_the_same_words_and_each_pairing_others() {
    let hub = Hub::new(NOW);
    let (mac, pixel) = (hub.link(), hub.link());
    let mut m = meeting(&mac, &pixel);
    let (words, c) = asked(&mut m, &[youtube("y"), navidrome("a", "https://m")]);
    assert_eq!(c.words, words);
    assert_eq!(words.len(), 3);
    assert_eq!(c.profiles, 2, "a browser gets both profiles even when it can only play one");
    let (mac2, pixel2) = (hub.link(), hub.link());
    let (again, _) = asked(&mut meeting(&mac2, &pixel2), &[]);
    assert_ne!(again, words, "new keys, new words");
}

#[test]
fn the_key_goes_only_once_both_users_said_yes() {
    let hub = Hub::new(NOW);
    let (mac, pixel) = (hub.link(), hub.link());
    let mut m = meeting(&mac, &pixel);
    asked(&mut m, &[]);
    assert_eq!(m.admitting.admit_first(&pixel, false, Settings::new(), &[], &phone(), NOW).err(), Some(PairingRefused::Gone), "the new device's user has not said yes");
    assert!(m.joining.accept(&mac));
    assert!(!m.joining.accept(&mac), "once");
    assert_eq!(m.run(None, &[]).1, [AdmitStep::Accepted]);
    assert!(m.admitting.admit_first(&pixel, false, Settings::new(), &[], &phone(), NOW).is_ok());
    assert!(matches!(&join_steps(&mac, &mut m.joining, Duration::ZERO)[..], [JoinStep::Paired(_)]));
}

#[test]
fn a_device_that_saw_the_code_cannot_pull_the_new_device_in_without_its_yes() {
    let hub = Hub::new(NOW);
    let (mac, eve) = (hub.link(), hub.link());
    let mut joining = start(&mac, "MacBook");
    let link = shown(&mac, &mut joining);
    // Eve takes the photographed code and plays the device with the profiles to the end.
    let admitting = Admitting::read(&link, "Pixel".into(), None).unwrap();
    admitting.check(&eve);
    let mut m = Meeting { joining, new: &mac, admitting, old: &eve };
    m.run(None, &[]);
    let meeting = Code::parse(&link).unwrap().meeting;
    let group = Group { names: Default::default(),
        departed: Default::default(),
        seed: GroupKey::new(),
        pins: Default::default(),
        key: GroupKey::new(),
        server: SERVER.into(),
        device: "eve".into(),
        name: "Pixel".into(),
        seen: Vec::new(),
        keep: KeepCopy { on: false, stamp: Default::default(), replaces: None },
        unpaired_by: None,
    };
    let welcome =
        rmp_serde::to_vec_named(&Welcome { names: Default::default(), pins: Default::default(), v: VERSION, device: "d".into(), key: group.key.text(), server: SERVER.into(), keep: group.keep.clone(), seen: Vec::new(), profiles: Changes::default(), destination: None, auth: None })
            .unwrap();
    let shake = m.admitting.shake.as_ref().unwrap();
    let sealed = shake.lock.seal(&welcome, &shake.info("welcome"), Some(&m.admitting.lock)).unwrap();
    eve.send(&meeting, To::Everyone, Meet::Welcome(&sealed).bytes());
    assert!(matches!(&join_steps(&mac, &mut m.joining, Duration::ZERO)[..], [JoinStep::Refused(PairingRefused::Tampered)]), "no yes, no group");
}

#[test]
fn a_reveal_of_another_key_than_the_one_committed_to_is_refused() {
    let hub = Hub::new(NOW);
    let (mac, pixel) = (hub.link(), hub.link());
    let mut joining = start(&mac, "MacBook");
    let link = shown(&mac, &mut joining);
    let code = Code::parse(&link).unwrap();
    pixel.join(&code.meeting, RoomKind::Meeting);
    pixel.send(&code.meeting, To::Everyone, Meet::Commit(&commitment(&code.meeting, Lock::new().key(), "Pixel")).bytes());
    assert!(join_steps(&mac, &mut joining, Duration::ZERO).is_empty());
    let heard = pixel.heard();
    let Some(Meet::Nonce(nonce)) = heard.iter().find_map(|h| match h {
        Heard::Message { payload, .. } => Meet::read(payload),
        _ => None,
    }) else { panic!("a nonce") };
    let nonce = nonce.try_into().unwrap();
    let swapped = rmp_serde::to_vec(&Revealed { merge: false, key: Lock::new().key().text(), name: "Pixel".into() }).unwrap();
    let sealed = code.lock.seal(&swapped, &reveal_info(&code.meeting, &code.lock, &nonce), None).unwrap();
    pixel.send(&code.meeting, To::Everyone, Meet::Reveal(&sealed).bytes());
    assert!(matches!(&join_steps(&mac, &mut joining, Duration::ZERO)[..], [JoinStep::Refused(PairingRefused::Tampered)]));
}

#[test]
fn a_code_dies_after_five_minutes() {
    let hub = Hub::new(NOW);
    let (mac, pixel) = (hub.link(), hub.link());
    let mut joining = start(&mac, "MacBook");
    let link = shown(&mac, &mut joining);
    hub.advance(CODE_MS);
    assert!(matches!(&join_steps(&mac, &mut joining, Duration::from_millis(CODE_MS as u64))[..], [JoinStep::Refused(PairingRefused::Expired)]));
    let mut admitting = Admitting::read(&link, "Pixel".into(), None).unwrap();
    admitting.check(&pixel);
    let steps: Vec<_> = pixel.heard().into_iter().filter_map(|h| admitting.heard(&pixel, h, None, &[])).collect();
    assert_eq!(steps, [AdmitStep::Refused(PairingRefused::Expired)], "by the server's clock");
}

#[test]
fn a_key_arriving_after_five_minutes_by_this_device_s_clock_is_refused() {
    let hub = Hub::new(NOW);
    let (mac, pixel) = (hub.link(), hub.link());
    let mut m = meeting(&mac, &pixel);
    asked(&mut m, &[]);
    m.joining.accept(&mac);
    m.run(None, &[]);
    m.admitting.admit_first(&pixel, false, Settings::new(), &[], &phone(), NOW).expect("sent");
    let late = Duration::from_millis(CODE_MS as u64 + 1);
    assert!(matches!(&join_steps(&mac, &mut m.joining, late)[..], [JoinStep::Refused(PairingRefused::Expired)]));
}

#[test]
fn legacy_pairing_codes_meet_on_the_current_relay() {
    let mac = Hub::new(NOW).link();
    let old = "https://sync.norifm.com";
    let mut joining = Joining::start(Some(&mac), old.into(), "MacBook".into(), &browser(), None, Duration::ZERO, NOW);
    let link = shown(&mac, &mut joining);
    let current = b64(crate::NORI_SERVER.as_bytes());
    assert!(link.contains(&format!("&s={current}&")));
    let legacy = link.replace(&current, &b64(old.as_bytes()));
    let admitting = Admitting::read(&legacy, "Pixel".into(), None).unwrap();
    assert_eq!(admitting.server(), crate::NORI_SERVER);
    assert_eq!(admitting.group_server(&Settings::new()), crate::NORI_SERVER);

    // An established group on an older device will admit the scanner only if its
    // reply repeats the address in the code exactly, even with a trailing slash.
    let mut group = Code::parse(&legacy).unwrap();
    group.server.push('/');
    group.group = Some((1, "tag".into()));
    let scanner = Admitting::scan(&group.link(), "Pixel".into(), None, &phone(), Duration::ZERO).unwrap();
    assert_eq!(scanner.server(), crate::NORI_SERVER);
    let reply = scanner.request.unwrap().link.unwrap();
    assert_eq!(Code::parse(&reply).unwrap().server, group.server);
}

#[test]
fn an_older_devices_welcome_keeps_the_group_on_the_current_relay() {
    let hub = Hub::new(NOW);
    let (mac, pixel) = (hub.link(), hub.link());
    let mut m = meeting(&mac, &pixel);
    asked(&mut m, &[]);
    assert!(m.joining.accept(&mac));
    assert_eq!(m.run(None, &[]).1, [AdmitStep::Accepted]);
    let (kept, _) = alone(GroupKey::new(), "https://sync.norifm.com".into(), "Pixel".into(), true, &Settings::new(), Profiles::Listed(&[]), &phone(), NOW).unwrap();
    m.admitting.send(&pixel, &kept, phone().kind, NOW).unwrap();
    let steps = join_steps(&mac, &mut m.joining, Duration::ZERO);
    let [JoinStep::Paired(welcome)] = &steps[..] else { panic!("a welcome") };
    assert_eq!(welcome.group.server, crate::NORI_SERVER);
    assert_eq!(welcome.group.key, kept.group.key);
}

#[test]
fn codes_that_are_wrong_or_from_a_newer_nori_are_refused() {
    let hub = Hub::new(NOW);
    let mac = hub.link();
    let mut joining = start(&mac, "MacBook");
    let link = shown(&mac, &mut joining);
    let read = |text: &str| Admitting::read(text, "Pixel".into(), None).err();
    assert_eq!(read(&format!("  {link}\n")), None, "pasted with spaces");
    assert!(crate::is_pairing_code(link.clone()) && !crate::is_pairing_code("nori://jam?s=x&k=y".into()));
    let cut = |k: &str| link.split('&').filter(|kv| !kv.starts_with(&format!("{k}="))).collect::<Vec<_>>().join("&");
    for (text, why) in [
        (String::new(), "empty"),
        ("https://example.com".into(), "a web page"),
        ("nori://jam?s=x&k=y".into(), "a jam invite"),
        (link.replace("v=3", "v=x"), "no version"),
        (cut("r"), "no meeting"),
        (cut("l"), "no lock"),
        (link.replace("&l=", "&l=AA"), "a lock cut wrong"),
        (cut("e"), "no expiry"),
        (link.replace("&p=s", "&p=q"), "an unknown kind of device"),
        (format!("{link}&g=1"), "a group without its tag"),
        (link.replace(&format!("s={}", b64(SERVER.as_bytes())), &format!("s={}", b64(b"ftp://x"))), "a server that is no web address"),
    ] {
        assert_eq!(read(&text), Some(PairingRefused::NotACode), "{why}");
    }
    // Links pairing refuses still open the pairing screen, which says why (#464).
    let newer = link.replace("v=3", "v=4");
    for old in ["v=1", "v=2"] {
        assert_eq!(read(&link.replace("v=3", old)), Some(PairingRefused::Older));
    }
    let older = format!("nori://pair#k={}&d=desk&a=10.0.0.2%3A41234&n=Desk", "ab".repeat(32));
    for (text, why) in [(newer, PairingRefused::Newer), (older, PairingRefused::Older), (cut("e"), PairingRefused::NotACode)] {
        assert_eq!(read(&text), Some(why.clone()));
        assert!(crate::is_pairing_code(text), "{why:?}");
    }
}

#[test]
fn garbage_in_the_meeting_is_refused_and_the_device_waits_on() {
    let hub = Hub::new(NOW);
    let (mac, pixel) = (hub.link(), hub.link());
    let mut joining = start(&mac, "MacBook");
    let link = shown(&mac, &mut joining);
    let meeting = Code::parse(&link).unwrap().meeting;
    pixel.join(&meeting, RoomKind::Meeting);
    let mut trailing = Meet::Commit(&[255; 32]).bytes();
    trailing.push(0);
    for bad in [b"nonsense".to_vec(), Meet::Commit(&[255; 31]).bytes(), Meet::Commit(&[255; 33]).bytes(), trailing] {
        pixel.send(&meeting, To::Everyone, bad);
        assert!(matches!(&join_steps(&mac, &mut joining, Duration::ZERO)[..], [JoinStep::Refused(PairingRefused::Tampered)]));
    }
    pixel.leave(&meeting);
    pixel.heard();
    mac.heard();
    let admitting = Admitting::read(&link, "Pixel".into(), None).unwrap();
    admitting.check(&pixel);
    let mut m = Meeting { joining, new: &mac, admitting, old: &pixel };
    asked(&mut m, &[]);
}

#[test]
fn a_replayed_key_is_refused() {
    let hub = Hub::new(NOW);
    let (mac, pixel, spy) = (hub.link(), hub.link(), hub.link());
    let mut m = meeting(&mac, &pixel);
    asked(&mut m, &[]);
    m.joining.accept(&mac);
    m.run(None, &[]);
    m.admitting.admit_first(&pixel, false, Settings::new(), &[], &phone(), NOW).expect("sent");
    let Some(Heard::Message { payload, room, .. }) = mac.heard().into_iter().find(|h| matches!(h, Heard::Message { .. })) else { panic!("the key") };
    let from = crate::room::Member(1);
    let welcome = Heard::Message { room, from, alone: true, payload: payload.clone() };
    assert!(matches!(m.joining.heard(&mac, welcome.clone(), Duration::ZERO), Some(JoinStep::Paired(_))));
    assert!(matches!(m.joining.heard(&mac, welcome, Duration::ZERO), Some(JoinStep::Refused(PairingRefused::Spent))));
    // Sent into another device's meeting, it opens for no one.
    let mut other = start(&spy, "Spy");
    shown(&spy, &mut other);
    let elsewhere = Heard::Message { room: other.meeting.clone(), from, alone: true, payload };
    assert!(matches!(other.heard(&spy, elsewhere, Duration::ZERO), Some(JoinStep::Refused(PairingRefused::Tampered))));
}

#[test]
fn a_device_already_in_the_group_is_told_so() {
    let hub = Hub::new(NOW);
    let mut pixel = Device::new(&hub, "Pixel", phone(), vec![]);
    let mut mac = Device::new(&hub, "MacBook", phone(), vec![]);
    pair(&mut pixel, &mut mac, NOW);
    settle(&mut [&mut pixel, &mut mac], NOW);
    let mut joining = Joining::start(Some(&mac.link), SERVER.into(), "MacBook".into(), &browser(), mac.session.as_ref(), Duration::ZERO, NOW);
    let link = shown(&mac.link, &mut joining);
    assert_eq!(Admitting::read(&link, "Pixel".into(), pixel.session.as_ref()).err(), Some(PairingRefused::AlreadyPaired));
    let (mut other, mut third) = (Device::new(&hub, "Other", phone(), vec![]), Device::new(&hub, "Third", phone(), vec![]));
    pair(&mut other, &mut third, NOW);
    assert!(Admitting::read(&link, "Other".into(), other.session.as_ref()).is_ok(), "another group's device may take it");
}

#[test]
fn a_device_paired_into_another_group_leaves_its_own_and_says_so() {
    let hub = Hub::new(NOW);
    let mut old_friend = Device::new(&hub, "iPad", phone(), vec![]);
    let mut mac = Device::new(&hub, "MacBook", phone(), vec![navidrome("m", "https://mac.example")]);
    pair(&mut mac, &mut old_friend, NOW);
    settle(&mut [&mut mac, &mut old_friend], NOW);
    old_friend.take_events();
    let mut pixel = Device::new(&hub, "Pixel", phone(), vec![youtube("y")]);
    let confirm = pair(&mut pixel, &mut mac, NOW);
    assert_eq!(confirm.leaves, Some(1), "MacBook stops syncing with its 1 other device");
    settle(&mut [&mut pixel, &mut mac, &mut old_friend], NOW);
    assert_eq!(old_friend.take_events(), [SyncEvent::DeviceLeft { name: "MacBook".into() }]);
    assert!(old_friend.session().devices().is_empty());
    assert_eq!((pixel.names(), mac.names()), (vec!["Home", "YT"], vec!["Home", "YT"]), "the first sync is a union");
    old_friend.servers.clear();
    old_friend.edit(NOW, |_| {});
    settle(&mut [&mut pixel, &mut mac, &mut old_friend], NOW);
    assert_eq!(mac.names(), ["Home", "YT"], "the old group reaches it no more");
}

#[test]
fn deletions_in_another_group_do_not_follow_a_device_back() {
    let hub = Hub::new(NOW);
    let mut mac = Device::new(&hub, "Mac", phone(), vec![youtube("y")]);
    let mut pc = Device::new(&hub, "PC", phone(), vec![]);
    let mut other = Device::new(&hub, "Other", phone(), vec![]);
    let mut phone = Device::new(&hub, "Phone", phone(), vec![]);
    pair(&mut mac, &mut pc, NOW);
    pair(&mut other, &mut phone, NOW);
    settle(&mut [&mut mac, &mut pc, &mut other, &mut phone], NOW);
    pair(&mut other, &mut pc, NOW);
    settle(&mut [&mut mac, &mut pc, &mut other, &mut phone], NOW);
    other.edit(NOW, |list| list.clear());
    settle(&mut [&mut pc, &mut other], NOW);
    assert!(pc.names().is_empty());
    assert_eq!(mac.names(), ["YT"]);
    pair(&mut mac, &mut pc, NOW);
    settle(&mut [&mut mac, &mut pc, &mut other], NOW);
    assert_eq!(mac.names(), ["YT"]);
    assert_eq!(pc.names(), ["YT"]);
}

#[test]
fn a_device_alone_in_its_group_leaves_nobody() {
    let hub = Hub::new(NOW);
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    let mut mac = Device::new(&hub, "MacBook", phone(), vec![navidrome("m", "https://mac.example")]);
    pair(&mut mac, &mut ipad, NOW);
    settle(&mut [&mut mac, &mut ipad], NOW);
    ipad.act(|s, l| s.reset(l, NOW));
    settle(&mut [&mut mac, &mut ipad], NOW + 1);
    let link = hub.link();
    let mut single = Joining::start(Some(&link), SERVER.into(), "MacBook".into(), &phone(), Some(mac.session()), Duration::ZERO, NOW + 1);
    let code = shown(&link, &mut single);
    assert!(code.contains("v=3&") && code.contains("&g=0&"));
    let scan = |text| Admitting::scan(text, "Phone".into(), None, &phone(), Duration::ZERO).unwrap();
    assert!(scan(&code).request.is_some());
    assert!(scan(&code.replace("&m=1", "")).request.is_none(), "old displays only understand ordinary pairing");
    let mut pixel = Device::new(&hub, "Pixel", phone(), vec![youtube("y")]);
    let confirm = pair(&mut pixel, &mut ipad, NOW + 2);
    assert_eq!(confirm.leaves, None, "the iPad's group holds only the iPad");
}

#[test]
fn either_device_leaving_the_meeting_ends_it_on_the_other() {
    let hub = Hub::new(NOW);
    let (mac, pixel) = (hub.link(), hub.link());
    let mut m = meeting(&mac, &pixel);
    asked(&mut m, &[]);
    mac.drop_connection();
    assert_eq!(m.run(None, &[]).1, [AdmitStep::Refused(PairingRefused::Gone)], "the new device left");
    assert_eq!(hub.members(&m.admitting.code.meeting), 0, "and left the meeting");

    let (mac, pixel) = (hub.link(), hub.link());
    let mut m = meeting(&mac, &pixel);
    asked(&mut m, &[]);
    pixel.leave(&m.admitting.code.meeting);
    assert!(matches!(&m.run(None, &[]).0[..], [JoinStep::Refused(PairingRefused::Gone)]), "the device with the profiles said no");
}

#[test]
fn a_used_code_says_so_before_asking_anything() {
    let hub = Hub::new(NOW);
    let (mac, pixel, ipad) = (hub.link(), hub.link(), hub.link());
    let mut m = meeting(&mac, &pixel);
    asked(&mut m, &[]);
    m.joining.accept(&mac);
    m.run(None, &[]);
    m.admitting.admit_first(&pixel, false, Settings::new(), &[], &phone(), NOW).unwrap();
    assert!(matches!(&join_steps(&mac, &mut m.joining, Duration::ZERO)[..], [JoinStep::Paired(_)]));
    let link = m.admitting.code.link();
    let mut again = Admitting::read(&link, "iPad".into(), None).unwrap();
    again.check(&ipad);
    // The welcome, then the server's time.
    let steps: Vec<_> = (0..2).flat_map(|_| ipad.heard()).filter_map(|h| again.heard(&ipad, h, None, &[navidrome("b", "https://n")])).collect();
    assert_eq!(steps, [AdmitStep::Refused(PairingRefused::Gone)], "no confirmation first");
}

#[test]
fn a_server_that_refuses_still_leaves_a_code_for_devices_nearby() {
    let hub = Hub::new(NOW);
    hub.wall(true);
    let mac = hub.link();
    let mut joining = start(&mac, "MacBook");
    let steps = join_steps(&mac, &mut joining, Duration::from_millis(1000));
    let [JoinStep::Code { link, .. }] = &steps[..] else { panic!("a code by this device's clock") };
    assert_eq!(Code::parse(link).unwrap().expires_ms, NOW + 1000 + CODE_MS);
}
