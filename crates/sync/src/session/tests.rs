use nori_settings::settings::ProfileIcon;

use super::*;
use crate::hub::Hub;
use crate::profile::tests::{browser, navidrome, phone, youtube, PLUGIN};
use crate::testing::{pair, settle, Device};

const NOW: i64 = 1_700_000_000_000;

/// A group of two: the phone with its profiles, and the Mac paired into it.
fn two(hub: &Hub) -> (Device, Device) {
    let mut pixel = Device::new(hub, "Pixel", phone(), vec![navidrome("a", "https://music.example")]);
    let mut mac = Device::new(hub, "MacBook", phone(), vec![]);
    pair(&mut pixel, &mut mac, NOW);
    settle(&mut [&mut pixel, &mut mac], NOW);
    assert!(pixel.take_events().is_empty(), "the device that let it in told its user when it sent the key");
    (pixel, mac)
}

fn saved_copy(hub: &Hub, key: &GroupKey) -> Copy {
    let plain = key.open(Sealed::Copy, &hub.copy(&key.room()).unwrap()).unwrap();
    crate::packed::decode(&plain).expect("a named MessagePack copy")
}

/// Only live profiles count. Old names can also occur in the copy's other fields.
fn assert_copy(hub: &Hub, device: &Device, expected: &[(&str, &str)]) {
    let copy = saved_copy(hub, device.session().key());
    let mut profiles: Vec<_> = copy.changes.profiles.iter().map(|p| {
        (p.profile.name.as_str(), p.profile.url.as_str())
    }).collect();
    profiles.sort_unstable();
    assert_eq!(profiles, expected);
}

#[test]
fn a_change_on_one_device_reaches_the_others_while_they_run() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    pair(&mut mac, &mut ipad, NOW);
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW);
    assert_eq!(ipad.names(), ["Home"]);
    pixel.edit(NOW + 1, |s| s[0].name = "Music".into());
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW + 1);
    assert_eq!((mac.names(), ipad.names()), (vec!["Music"], vec!["Music"]));
    ipad.edit(NOW + 2, |s| s.clear());
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW + 2);
    assert!(pixel.servers.is_empty() && mac.servers.is_empty(), "removed on every paired device");
}

#[test]
fn every_device_says_who_it_is_and_the_list_keeps_when_each_was_seen() {
    let hub = Hub::new(NOW);
    let (mut pixel, mac) = two(&hub);
    let seen = pixel.session().devices();
    assert_eq!(seen.iter().map(|s| (s.name.as_str(), s.online)).collect::<Vec<_>>(), [("MacBook", true)]);
    mac.link.drop_connection();
    settle(&mut [&mut pixel], NOW + 60_000);
    let seen = pixel.session().devices();
    assert_eq!((seen[0].last_ms, seen[0].online), (NOW + 60_000, false));
}

#[test]
fn a_device_that_reaches_the_room_after_the_new_one_said_hello_still_hears_it_is_new() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    pixel.link.drop_connection();
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    pair(&mut mac, &mut ipad, NOW + 1);
    settle(&mut [&mut mac, &mut ipad], NOW + 1);
    assert!(mac.take_events().is_empty(), "the Mac let it in: its user heard when the key went");
    assert!(mac.session().devices().iter().any(|d| d.name == "iPad"));
    pixel.act(|s, link| s.connect(link));
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW + 2);
    assert_eq!(pixel.take_events(), [SyncEvent::NewDevice { name: "iPad".into() }]);
    // Told once: the iPad's hellos after a drop are not news to anyone.
    for d in [&pixel, &mac] {
        d.link.drop_connection();
    }
    pixel.act(|s, link| s.connect(link));
    mac.act(|s, link| s.connect(link));
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW + 3);
    assert_eq!((pixel.take_events(), mac.take_events(), ipad.take_events()), (vec![], vec![], vec![]));
}

#[test]
fn a_device_that_cannot_play_a_profile_gets_its_sign_in_too() {
    let hub = Hub::new(NOW);
    let copies = crate::profile::Here { copied: vec!["subsonic".into(), PLUGIN.into()], ..phone() };
    let mut pixel = Device::new(&hub, "Pixel", copies.clone(), vec![navidrome("a", "https://m.example"), youtube("y")]);
    let (mut web, mut mac) = (Device::new(&hub, "Browser", browser(), vec![]), Device::new(&hub, "MacBook", copies, vec![]));
    let confirmation = pair(&mut pixel, &mut web, NOW);
    assert_eq!(confirmation.profiles, 2, "the permission prompt includes the plugin sign-in");
    // Let the first join finish reading the copy before the next meeting takes over the inbox.
    settle(&mut [&mut pixel, &mut web], NOW);
    pair(&mut pixel, &mut mac, NOW);
    settle(&mut [&mut pixel, &mut web, &mut mac], NOW);
    let key = |d: &Device, name: &str| d.servers.iter().find(|s| s.name == name).map(|s| (s.password.clone(), s.api_key.clone())).unwrap();
    assert_eq!(key(&web, "YT").1, "cookie", "paired devices are trusted alike");
    assert_eq!(key(&web, "Home").0, "pw");
    assert_eq!(key(&mac, "YT").1, "cookie");
    // The late browser misses the update and has only the old sign-in from its welcome.
    let mut late = Device::new(&hub, "Late browser", browser(), vec![]);
    pair(&mut mac, &mut late, NOW);
    settle(&mut [&mut pixel, &mut web, &mut mac, &mut late], NOW);
    assert_eq!(key(&late, "YT").1, "cookie");
    late.link.drop_connection();
    pixel.edit(NOW + 1, |s| s[1].api_key = "new cookie".into());
    settle(&mut [&mut pixel, &mut web, &mut mac], NOW + 1);
    assert_eq!((key(&web, "YT").1.as_str(), key(&mac, "YT").1.as_str()), ("new cookie", "new cookie"));
    mac.link.drop_connection();
    pixel.link.drop_connection();
    web.link.drop_connection();
    let saved = read_copy(pixel.session().key(), &hub.copy(&pixel.session().room()).unwrap(), NOW + 2).unwrap();
    let plugin = saved.profiles.profiles.iter().find(|p| p.profile.name == "YT").unwrap();
    assert_eq!(plugin.profile.api_key.as_deref(), Some("new cookie"), "the kept copy has the latest sign-in");
    late.act(|s, l| s.connect(l));
    settle(&mut [&mut late], NOW + 2);
    assert_eq!(key(&late, "YT").1, "new cookie");
}

#[test]
fn a_conflict_names_both_devices_and_use_the_other_takes_the_set_aside_change() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    mac.link.drop_connection();
    pixel.link.drop_connection();
    pixel.edit(NOW + 1, |s| s[0].name = "Pixel's".into());
    mac.edit(NOW + 1, |s| s[0].name = "Mac's".into());
    // Resolve the tie from the two offline versions before either has heard the other.
    let pixel_first = pixel.session().kept.book.state().profiles[0].stamp > mac.session().kept.book.state().profiles[0].stamp;
    let (kept, other, name, theirs) = if pixel_first {
        ("Pixel", "MacBook", "Pixel's", "Mac's")
    } else {
        ("MacBook", "Pixel", "Mac's", "Pixel's")
    };
    for d in [&mut pixel, &mut mac] {
        d.act(|s, l| s.connect(l));
    }
    settle(&mut [&mut pixel, &mut mac], NOW + 2);
    let id = pixel.session().sync_id(&pixel.servers[0].id).unwrap().to_string();
    let conflict = SyncEvent::Conflict { id: id.clone(), profile: name.into(), kept: kept.into(), other: other.into() };
    for d in [&mut pixel, &mut mac] {
        assert_eq!(d.names(), [name]);
        assert_eq!(d.take_events(), std::slice::from_ref(&conflict));
    }
    let servers = mac.servers.clone();
    let out = mac.act(|s, l| s.use_other(l, &id, &servers, &phone()));
    mac.servers = out.servers.unwrap();
    settle(&mut [&mut pixel, &mut mac], NOW + 3);
    assert_eq!((pixel.names(), mac.names()), (vec![theirs], vec![theirs]));
    assert_eq!((pixel.take_events(), mac.take_events()), (vec![], vec![]));
}

#[test]
fn a_device_back_online_reads_the_copy_and_merges_before_it_saves() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    mac.link.drop_connection();
    pixel.link.drop_connection();
    // Offline apart, each adds a profile; the Mac saves its copy first.
    mac.edit(NOW + 1, |s| s.push(youtube("y")));
    pixel.edit(NOW + 1, |s| s.push(navidrome("w", "https://work.example")));
    mac.act(|s, l| s.connect(l));
    settle(&mut [&mut mac], NOW + 2);
    mac.link.drop_connection();
    pixel.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel], NOW + 3);
    assert_eq!(pixel.names(), ["Home", "Home", "YT"], "the Mac's profile came from the copy");
    assert_copy(&hub, &pixel, &[("Home", "https://music.example"), ("Home", "https://work.example"), ("YT", "")]);
}

#[test]
fn a_save_over_a_copy_another_device_replaced_reads_it_and_merges_first() {
    let hub = Hub::new(NOW);
    let (mut pixel, _mac) = two(&hub);
    let room = pixel.session().room();
    let (key, older) = (pixel.session().key().clone(), hub.copy(&room).unwrap());
    pixel.edit(NOW + 1, |s| s.push(youtube("y")));
    // Another device saves its older copy over the one the Pixel saved.
    let other = hub.link();
    other.join(&room, RoomKind::Group);
    other.swap_copy(&room, key.copy_secret(), Replaces::Copy(sha256(&hub.copy(&room).unwrap())), older);
    pixel.edit(NOW + 2, |s| s[0].name = "Music".into());
    settle(&mut [&mut pixel], NOW + 2);
    assert_copy(&hub, &pixel, &[("Music", "https://music.example"), ("YT", "")]);
}

#[test]
fn a_copy_too_large_to_keep_is_not_saved_and_says_so_once() {
    let hub = Hub::new(NOW);
    let (mut pixel, _mac) = two(&hub);
    let room = pixel.session().room();
    let before = hub.copy(&room);
    let noise: String = (0..COPY_BYTES).map(|i| char::from(b'a' + (i * 7 % 26) as u8)).collect();
    pixel.edit(NOW + 1, |s| s[0].name = noise.clone());
    pixel.edit(NOW + 2, |s| s[0].legacy_auth = true);
    assert_eq!(hub.copy(&room), before);
    assert_eq!(pixel.take_events(), [SyncEvent::CopyTooLarge]);
    pixel.edit(NOW + 3, |s| s[0].name = "Home".into());
    assert_ne!(hub.copy(&room), before, "small again, it saves");
}

#[test]
fn a_copy_without_its_pictures_is_saved_once() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let room = pixel.session().room();
    let png = [b"\x89PNG\r\n\x1a\n", &[7; 60_000][..]].concat();
    let names: Vec<String> = (0..14).map(|i| format!("p{i}.png")).collect();
    names.iter().for_each(|name| pixel.session().kept.book.pictures.hand(name.clone(), png.clone()));
    pixel.edit(NOW + 1, |s| s.extend(names.iter().enumerate().map(|(i, name)| SavedServer { icon: ProfileIcon::Picture, own_picture: Some(name.clone()), ..navidrome(&format!("p{i}"), &format!("https://music{i}.example")) })));
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    assert!(pixel.take_events().is_empty(), "the profiles are kept");
    assert!(names.iter().all(|name| mac.session().picture(name).as_ref() == Some(&png)), "the pictures went to the device beside it");
    let copy = hub.copy(&room).expect("kept");
    assert!(copy.len() < COPY_BYTES / 4);
    mac.link.drop_connection();
    mac.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel, &mut mac], NOW + 2);
    assert_eq!(hub.copy(&room), Some(copy), "read, it is not saved again for what it leaves out");
}

#[test]
fn the_kept_copy_lets_a_device_catch_up_alone() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    mac.link.drop_connection();
    pixel.edit(NOW + 1, |s| s.push(youtube("y")));
    settle(&mut [&mut pixel], NOW + 1);
    pixel.link.drop_connection();
    mac.act(|s, l| s.connect(l));
    settle(&mut [&mut mac], NOW + 2);
    assert_eq!(mac.names(), ["Home", "YT"]);
}

#[test]
fn a_reader_finishes_a_profile_save_if_its_writer_disconnects() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let room = pixel.session().room();
    let before = hub.copy(&room).unwrap();
    // The change went out live. The sender still needed to read the old
    // copy before it could replace it and dropped before the reply.
    pixel.act(|s, _| s.on_server = OnServer::Unknown);
    pixel.edit(NOW + 1, |s| s[0].name = "Studio".into());
    pixel.link.drop_connection();
    assert_eq!(hub.copy(&room), Some(before));
    settle(&mut [&mut mac], NOW + 2);
    assert_eq!(mac.names(), ["Studio"]);
    assert_copy(&hub, &mac, &[("Studio", "https://music.example")]);
}

#[test]
fn a_reader_recovers_the_first_of_two_overlapping_profile_saves() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    pair(&mut mac, &mut ipad, NOW);
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW);
    let room = pixel.session().room();
    let before = hub.copy(&room).unwrap();
    // Both changes arrive before either writer has read the copy. Only
    // the first writer drops out. The other hasn't heard its edit yet.
    pixel.act(|s, _| s.on_server = OnServer::Unknown);
    ipad.act(|s, _| s.on_server = OnServer::Unknown);
    pixel.edit(NOW + 1, |s| s[0].name = "Studio".into());
    ipad.edit(NOW + 1, |s| s.push(youtube("y")));
    pixel.link.drop_connection();
    assert_eq!(hub.copy(&room), Some(before));
    settle(&mut [&mut mac], NOW + 2);
    assert_eq!(mac.names(), ["Studio", "YT"]);
    assert_copy(&hub, &mac, &[("Studio", "https://music.example"), ("YT", "")]);
    settle(&mut [&mut mac, &mut ipad], NOW + 3);
    assert_eq!(ipad.names(), mac.names());
}

#[test]
fn a_refused_read_on_a_change_of_writer_does_not_block_the_next_save() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let room = pixel.session().room();
    pixel.edit(NOW + 1, |s| s[0].name = "Studio".into());
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    let studio = hub.copy(&room).unwrap();
    hub.wall(true);
    mac.edit(NOW + 2, |s| s[0].name = "Kitchen".into());
    settle(&mut [&mut mac], NOW + 2);
    assert_eq!(hub.copy(&room), Some(studio));
    hub.wall(false);
    mac.edit(NOW + 3, |s| s[0].name = "Office".into());
    settle(&mut [&mut pixel, &mut mac], NOW + 3);
    assert_eq!(pixel.names(), ["Office"]);
    assert_copy(&hub, &mac, &[("Office", "https://music.example")]);
}

#[test]
fn an_older_copy_never_overwrites_newer_state() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let room = pixel.session().room();
    let old_copy = hub.copy(&room).unwrap();
    // Offline, the Mac renames the profile; the copy on the server is older.
    mac.link.drop_connection();
    pixel.link.drop_connection();
    mac.edit(NOW + 5, |s| s[0].name = "Renamed offline".into());
    mac.act(|s, l| s.connect(l));
    settle(&mut [&mut mac], NOW + 6);
    assert_eq!(mac.names(), ["Renamed offline"]);
    assert_ne!(hub.copy(&room), Some(old_copy), "the newer state went back into the copy");
    pixel.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel], NOW + 7);
    assert_eq!(pixel.names(), ["Renamed offline"]);
}

#[test]
fn without_a_kept_copy_a_device_catches_up_only_with_another_running() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let room = pixel.session().room();
    pixel.act(|s, l| s.keep_copy(l, false));
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    assert_eq!(hub.copy(&room), None, "turning it off deletes it");
    assert!(!mac.session().keeps_copy(), "the choice belongs to the group");
    mac.link.drop_connection();
    pixel.edit(NOW + 2, |s| s[0].name = "Music".into());
    pixel.link.drop_connection();
    mac.act(|s, l| s.connect(l));
    settle(&mut [&mut mac], NOW + 3);
    assert_eq!(mac.names(), ["Home"]);
    pixel.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel, &mut mac], NOW + 4);
    assert_eq!(mac.names(), ["Music"]);
    // Turned on again on the Mac, the copy is back.
    mac.act(|s, l| s.keep_copy(l, true));
    settle(&mut [&mut pixel, &mut mac], NOW + 5);
    assert!(hub.copy(&room).is_some() && pixel.session().keeps_copy());
}

#[test]
fn reset_pairing_starts_a_group_of_one_and_says_what_the_others_keep() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let notice = pixel.session().reset_notice();
    assert_eq!(notice, ResetNotice { others: 1 });
    let before = pixel.session().room();
    pixel.act(|s, l| s.reset(l, NOW));
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    assert_ne!(pixel.session().room(), before, "a new key");
    assert_eq!(mac.take_events().last(), Some(&SyncEvent::DeviceLeft { name: "Pixel".into() }));
    assert_eq!(mac.names(), ["Home"], "the other device keeps its data");
    mac.edit(NOW + 2, |s| s[0].name = "Changed".into());
    settle(&mut [&mut pixel, &mut mac], NOW + 2);
    assert_eq!(pixel.names(), ["Home"], "and syncs with this one no more");
}

/// The server still counts a lost connection in the room when the device it was comes back to say it left.
#[test]
fn a_departure_in_the_copy_ends_a_connection_not_yet_noticed_as_lost() {
    let hub = Hub::new(NOW);
    let (pixel, mut mac) = two(&hub);
    let gone = pixel.session().group().device.clone();
    let mut copy = saved_copy(&hub, mac.session().key());
    copy.contacts.insert(gone.clone(), None);
    let blob = mac.session().key().seal(Sealed::Copy, &nori_pack::to_vec_named(&copy).unwrap());
    let room = mac.session().room();
    assert!(mac.session().devices()[0].online);
    let out = mac.act(|s, l| s.heard(l, Heard::Copy { room, blob: Some(blob) }, &[], &phone(), NOW));
    assert_eq!(out.remote, [RemoteHeard::Left { device: gone.clone(), for_good: true }]);
    assert!(mac.session().devices().is_empty() && mac.session().members.is_empty());
    pixel.link.drop_connection();
    settle(&mut [&mut mac], NOW + 1);
    assert!(mac.session().contacts()[&gone].is_none(), "its next save keeps it gone");
}

#[test]
fn sync_off_asks_and_its_answer_reaches_the_others() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    assert!(pixel.session().synced("a"));
    pixel.act(|s, l| s.sync_off(l, "a", true, NOW + 1));
    pixel.servers[0].sync_off = true;
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    assert!(mac.servers.is_empty());
    assert_eq!(pixel.names(), ["Home"]);
}

#[test]
fn devices_with_versions_apart_say_which_needs_an_update() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let room = mac.session().room();
    let key = mac.session().key().clone();
    let newer = |said: serde_json::Value| {
        let env = serde_json::json!({ "v": VERSION + 1, "readBy": VERSION + 1, "said": said });
        key.seal(Sealed::Message, &nori_pack::to_vec_named(&env).unwrap())
    };
    let older = Card { own: None, names: Default::default(), plays_on_broadcast: false, contacts: Default::default(), public: None, jam: None, device: "d".into(), name: "Old phone".into(), kind: Default::default(), plays: Plays::Servers, version: 0, open: None, held: None };
    let hello = serde_json::json!({ "v": 0, "readBy": 0, "said": Said::Hello { card: older, answer: true, new: false } });
    let hello = key.seal(Sealed::Message, &nori_pack::to_vec_named(&hello).unwrap());
    mac.link.send(&room, To::Everyone, newer(serde_json::json!({ "t": "future" })));
    mac.link.send(&room, To::Everyone, hello);
    settle(&mut [&mut pixel, &mut mac], NOW);
    assert_eq!(pixel.take_events(), [SyncEvent::UpdateThis, SyncEvent::UpdateOther { name: "Old phone".into() }]);
}

#[test]
fn a_message_a_newer_nori_added_is_passed_over() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let room = mac.session().room();
    let env = serde_json::json!({ "v": 2, "readBy": 1, "said": { "t": "lyricsShared" } });
    let sealed = mac.session().key().seal(Sealed::Message, &nori_pack::to_vec_named(&env).unwrap());
    mac.link.send(&room, To::Everyone, sealed);
    settle(&mut [&mut pixel, &mut mac], NOW);
    assert!(pixel.take_events().is_empty());
}

#[test]
fn a_sign_in_here_is_checked_against_the_account_the_profile_syncs_with() {
    let hub = Hub::new(NOW);
    let mut pixel = Device::new(&hub, "Pixel", phone(), vec![youtube("y")]);
    let mut mac = Device::new(&hub, "MacBook", phone(), vec![]);
    pair(&mut pixel, &mut mac, NOW);
    settle(&mut [&mut pixel, &mut mac], NOW);
    assert_eq!(pixel.act(|s, l| s.signed_in(l, "y", Some("UC1".into()), Some("Ann".into())).0), SignInCheck::Accepted);
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    let local = mac.servers[0].id.clone();
    assert_eq!(mac.act(|s, l| s.signed_in(l, &local, Some("UC9".into()), None).0), SignInCheck::OtherAccount { name: Some("Ann".into()) });
}

#[test]
fn the_group_is_kept_beside_the_profiles_and_a_device_that_never_paired_has_none() {
    let dir = nori_testdir::TempDir::new("sync-kept");
    let store = Settings::new();
    store.open(dir.path().join("nori.db").to_str().unwrap()).unwrap();
    assert!(Session::open(store.clone()).is_none());
    assert!(!crate::paired(&store));
    let hub = Hub::new(NOW);
    let mut pixel = Device { store: store.clone(), ..Device::new(&hub, "Pixel", phone(), vec![navidrome("a", "https://m")]) };
    let mut mac = Device::new(&hub, "MacBook", phone(), vec![]);
    pair(&mut pixel, &mut mac, NOW);
    settle(&mut [&mut pixel, &mut mac], NOW);
    store.writer.flush();
    let reopened = Session::open(store.clone()).expect("kept");
    assert_eq!((reopened.key(), reopened.devices().len()), (pixel.session().key(), 1));
    assert!(reopened.synced("a"));
}

#[test]
fn a_copy_reenabled_offline_is_saved_on_reconnect() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let dir = nori_testdir::TempDir::new("reenable-copy");
    pixel.store.open(dir.path().join("nori.db").to_str().unwrap()).unwrap();
    let room = pixel.session().room();
    pixel.act(|s, l| s.keep_copy(l, false));
    settle(&mut [&mut pixel, &mut mac], NOW);
    pixel.link.drop_connection();
    pixel.act(|s, l| s.keep_copy(l, true));
    pixel.act(|s, l| s.keep_copy(l, false));
    pixel.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel], NOW);
    assert!(hub.copy(&room).is_none());
    pixel.link.drop_connection();
    pixel.act(|s, l| s.keep_copy(l, true));
    pixel.store.writer.flush();
    let before_upload = Session::open(pixel.store.clone()).unwrap();
    pixel.session = Some(Session::open(pixel.store.clone()).unwrap());
    pixel.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    assert!(hub.copy(&room).is_some());
    // Lose the reply to the upload by reopening the state from just before it.
    pixel.link.drop_connection();
    pixel.session = Some(before_upload);
    mac.act(|s, l| s.keep_copy(l, false));
    pixel.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel], NOW + 2);
    assert!(hub.copy(&room).is_none(), "a past retry cannot undo another device's later opt-out");
    // A peer re-enabled against a different marker. Its preference alone cannot undo this one.
    let mut stale = pixel.session().group().keep.clone();
    stale.stamp.n += 1;
    stale.replaces = Some([5; 32]);
    let servers = pixel.servers.clone();
    pixel.act(|s, l| s.take(Changes::default(), stale, Profiles::Listed(&servers), &phone(), NOW + 2, l));
    assert!(!pixel.session().keeps_copy());
    settle(&mut [&mut pixel], NOW + 2);
    pixel.store.writer.flush();
    pixel.session = Some(Session::open(pixel.store.clone()).unwrap());
    assert!(!pixel.session().keeps_copy(), "the observed opt-out survives restarting offline");
    pixel.act(|s, l| s.keep_copy(l, true));
    settle(&mut [&mut pixel], NOW + 3);
    assert!(hub.copy(&room).is_some(), "a fresh choice can replace the observed marker");
}

#[test]
fn offline_toggles_keep_the_last_confirmed_opt_out_until_the_relay_answers() {
    let hub = Hub::new(NOW);
    let (mut pixel, _mac) = two(&hub);
    let room = pixel.session().room();
    let dir = nori_testdir::TempDir::new("offline-toggles");
    pixel.store.open(dir.path().join("nori.db").to_str().unwrap()).unwrap();
    pixel.act(|s, l| s.keep_copy(l, false));
    pixel.link.get_copy(&room);
    settle(&mut [&mut pixel], NOW);
    for _ in 0..2 {
        pixel.link.drop_connection();
        for on in [true, false, true] {
            pixel.act(|s, l| s.keep_copy(l, on));
        }
        pixel.store.writer.flush();
        pixel.session = Some(Session::open(pixel.store.clone()).unwrap());
        pixel.act(|s, l| s.connect(l));
        settle(&mut [&mut pixel], NOW + 1);
        assert!(pixel.session().keeps_copy() && hub.copy(&room).is_some());
        // The next opt-out reaches the relay, but its reply never reaches this device.
        pixel.act(|s, l| s.keep_copy(l, false));
        pixel.link.heard();
    }
    // A reply to an earlier opt-out can arrive in the middle of another toggle.
    pixel.act(|s, l| s.keep_copy(l, true));
    pixel.act(|s, l| s.keep_copy(l, false));
    let first = pixel.link.heard().pop().unwrap();
    pixel.act(|s, l| s.keep_copy(l, true));
    pixel.act(|s, l| s.keep_copy(l, false));
    let servers = pixel.servers.clone();
    pixel.act(|s, l| s.heard(l, first, &servers, &phone(), NOW + 2));
    pixel.act(|s, l| s.keep_copy(l, true));
    settle(&mut [&mut pixel], NOW + 2);
    assert!(pixel.session().keeps_copy() && hub.copy(&room).is_some());
}

#[test]
fn a_delayed_read_cannot_delete_a_newer_reenabled_copy() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let room = pixel.session().room();
    let old = hub.copy(&room).unwrap();
    pixel.act(|s, l| s.keep_copy(l, false));
    settle(&mut [&mut pixel, &mut mac], NOW);
    mac.act(|s, l| s.keep_copy(l, true));
    let fresh = hub.copy(&room).unwrap();
    let servers = pixel.servers.clone();
    pixel.act(|s, l| s.copy(l, Some(old), Profiles::Listed(&servers), &phone(), NOW + 1));
    assert_eq!(hub.copy(&room).as_ref(), Some(&fresh));
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    assert!(pixel.session().keeps_copy());
}

#[test]
fn a_peer_reenables_the_marker_the_relay_has_before_its_upload_arrives() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let room = pixel.session().room();
    mac.act(|s, l| s.keep_copy(l, false));
    settle(&mut [&mut pixel, &mut mac], NOW);
    pixel.act(|s, l| l.get_copy(&s.room()));
    settle(&mut [&mut pixel], NOW);
    // Matching the cache alone is insufficient if the reply is lost.
    let mut pending = mac.session().group().keep.clone();
    pending.stamp.n += 1;
    pending.on = true;
    pending.replaces = pixel.session().kept.observed_off;
    let servers = pixel.servers.clone();
    pixel.act(|s, l| s.take(Changes::default(), pending, Profiles::Listed(&servers), &phone(), NOW, l));
    assert!(!pixel.session().keeps_copy(), "a peer cannot clear the cached marker");
    pixel.link.drop_connection();
    pixel.link.heard(); // Lose the read response with the connection.
    pixel.act(|s, l| s.connect(l));
    // The Mac changed the preference twice while this device still remembered the first opt-out.
    let marker = [5; 32];
    mac.act(|s, l| l.copy_off(&s.room(), s.group().key.copy_secret(), marker, None));
    let mut enabled = mac.session().group().keep.clone();
    enabled.stamp.n += 3;
    enabled.on = true;
    enabled.replaces = Some(marker);
    let servers = pixel.servers.clone();
    pixel.act(|s, l| s.take(Changes::default(), enabled, Profiles::Listed(&servers), &phone(), NOW + 1, l));
    assert!(!pixel.session().keeps_copy(), "wait for the relay to confirm the new marker");
    settle(&mut [&mut pixel], NOW + 1);
    assert!(pixel.session().keeps_copy() && hub.copy(&room).is_some());
}

#[test]
fn a_copy_turned_off_while_the_server_refused_is_deleted_when_it_is_back() {
    let hub = Hub::new(NOW);
    let (mut pixel, _mac) = two(&hub);
    let room = pixel.session().room();
    hub.wall(true);
    pixel.act(|s, l| s.keep_copy(l, false));
    hub.wall(false);
    assert!(hub.copy(&room).is_some());
    pixel.link.drop_connection();
    pixel.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel], NOW + 1);
    assert_eq!(hub.copy(&room), None);
}

#[test]
fn a_profile_on_both_devices_shares_its_identity_from_the_pairing_on() {
    let hub = Hub::new(NOW);
    let mut pixel = Device::new(&hub, "Pixel", phone(), vec![navidrome("a", "https://music.example")]);
    let mut mac = Device::new(&hub, "MacBook", phone(), vec![navidrome("m", "https://music.example/")]);
    pair(&mut pixel, &mut mac, NOW);
    let (p, m) = (pixel.session().sync_id("a").map(str::to_string), mac.session().sync_id("m").map(str::to_string));
    assert!(p.is_some());
    assert_eq!(p, m, "before they meet in the room");
    assert_eq!(mac.servers.len(), 1);
}

#[test]
fn a_device_let_in_gets_the_profiles_as_they_are_now() {
    let hub = Hub::new(NOW);
    let (mut pixel, _mac) = two(&hub);
    // Renamed while sync was off: the session never heard.
    pixel.servers[0].name = "Renamed".into();
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    pair(&mut pixel, &mut ipad, NOW + 1);
    assert_eq!(ipad.names(), ["Renamed"], "before it meets anyone in the room");
}

/// `count` profiles that take more than one message.
fn many(count: usize) -> Vec<SavedServer> {
    let long = "n".repeat(900);
    (0..count).map(|i| SavedServer { name: format!("{long}{i}"), ..navidrome(&format!("p{i}"), &format!("https://music{i}.example")) }).collect()
}

#[test]
fn profiles_too_many_for_one_frame_come_through_sync_after_the_key() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    // No kept copy: what arrives comes from the other device.
    pixel.act(|s, l| s.keep_copy(l, false));
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    pixel.edit(NOW + 2, |s| s.extend(many(80)));
    settle(&mut [&mut pixel, &mut mac], NOW + 2);
    assert_eq!(mac.servers.len(), 81, "the change went in parts");
    mac.link.drop_connection();
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    pair(&mut pixel, &mut ipad, NOW + 3);
    assert!(ipad.servers.is_empty() && ipad.session.is_some(), "the key came without them");
    settle(&mut [&mut pixel, &mut ipad], NOW + 3);
    assert_eq!(ipad.servers.len(), 81, "the whole state went in parts");
}

#[test]
fn a_kept_copy_larger_than_a_message_lets_a_device_catch_up_alone() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let room = pixel.session().room();
    mac.link.drop_connection();
    pixel.edit(NOW + 1, |s| s.extend(many(80)));
    settle(&mut [&mut pixel], NOW + 1);
    pixel.link.drop_connection();
    assert!(hub.copy(&room).is_some_and(|c| c.len() > PAYLOAD_MOST), "the kept copy is larger than a message");
    mac.act(|s, l| s.connect(l));
    settle(&mut [&mut mac], NOW + 2);
    assert_eq!(mac.servers.len(), 81);
}

#[test]
fn a_message_in_parts_missing_one_is_dropped_and_the_next_one_still_arrives() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let long = "n".repeat(70_000);
    // The second message the server is given is lost: the long rename's second part.
    let mut sent = 0;
    hub.lose(move |_| {
        sent += 1;
        sent == 2
    });
    pixel.edit(NOW + 1, |s| s[0].name = long.clone());
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    assert_eq!(mac.names(), ["Home"], "a part was lost: nothing taken");
    pixel.edit(NOW + 2, |s| s[0].name = format!("{long}!"));
    settle(&mut [&mut pixel, &mut mac], NOW + 2);
    assert_eq!(mac.names(), [format!("{long}!")]);
}

#[test]
fn an_older_peer_gets_playback_changes_on_their_own() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let mut music = Open {
        profile: pixel.session().sync_id("a").unwrap().to_string(),
        remote: RemoteCard { id: "player".into(), ..Default::default() },
        playing: false,
    };
    pixel.act(|s, l| s.opened(l, Some(music.clone()), true, true, 0));
    settle(&mut [&mut pixel, &mut mac], NOW);
    pixel.act(|s, l| {
        let card = s.members.values_mut().next().unwrap();
        let mut old = serde_json::to_value(&*card).unwrap();
        old.as_object_mut().unwrap().remove("p").unwrap();
        *card = serde_json::from_value(old).unwrap();
        music.playing = true;
        s.opened(l, Some(music.clone()), true, false, 1);
        assert!(s.playing_at().is_none());
    });
    let [message]: [Heard; 1] = mac.link.heard().try_into().expect("a separate update immediately");
    let out = mac.act(|s, l| s.heard(l, message, &[], &phone(), NOW));
    assert_eq!(out.remote, [RemoteHeard::Opened]);
    assert_eq!(mac.session().members.values().next().unwrap().open, Some(music));
}

#[test]
fn paired_catalog_keeps_the_binary_page_through_sealing_and_defers_at_the_sealed_cost() {
    use nori_remote::wire::{packed::write_page, GroupSaid, HostPage};

    let (mut phone_device, mut desk) = two(&Hub::new(NOW));
    let to = phone_device.session().group().device.clone();
    let profile = phone_device.session().sync_id("a").unwrap().to_string();
    let mut open = Open { profile: profile.clone(), remote: RemoteCard::default(), playing: false };
    desk.act(|s, l| s.opened(l, Some(open.clone()), true, true, 0));
    settle(&mut [&mut phone_device, &mut desk], NOW);
    open.playing = true;
    desk.act(|s, l| s.opened(l, Some(open.clone()), true, false, 1));
    let songs = (0..128).map(|i| nori_model::Song {
        id: format!("track-{i}"), title: "Repeated title".into(), artist: "Artist".into(), ..Default::default()
    }.dressed()).collect();
    let page = HostPage::Songs { songs };
    let reply = || GroupMessage::catalog(42, page.clone()).unwrap();
    let cost = Cell::new((0, 0));
    assert!(desk.session().remote_say(&desk.link, Some(&to), &profile, reply(), |frames, bytes| {
        cost.set((frames, bytes));
        None
    }));
    let [message]: [Heard; 1] = phone_device.link.heard().try_into().unwrap();
    let Heard::Message { from, payload, .. } = &message else { panic!() };
    assert_eq!(cost.get(), (1, payload.len() + 3));
    let plain = desk.session().key().open(Sealed::Message, payload).unwrap();
    let (_, said) = phone_device.session().unpack(*from, &plain).unwrap();
    let raw = write_page(&page).unwrap();
    assert!(plain.len() < raw.len(), "the page was compressed");
    assert!(serde_json::to_value(&said).is_err(), "the frame requires binary data");
    let Said::Remote { message: binary, .. } = &said else { panic!() };
    let body = nori_pack::to_vec_named(binary).unwrap();
    assert!(body.windows(raw.len()).any(|w| w == raw), "one intact binary HostPage");
    let receive = |d: &mut Device, m| d.act(|s, l| s.heard(l, m, &[], &phone(), NOW)).remote;
    let heard = receive(&mut phone_device, message.clone());
    let [RemoteHeard::Opened, RemoteHeard::Said { device, profile: got, message: bytes }] = heard.as_slice() else { panic!() };
    assert_eq!(device, &desk.session().group().device);
    assert_eq!(got, &profile);
    assert_eq!(bytes.read(), Some(GroupSaid::CatalogPage { id: 42, page: Some(Box::new(page.clone())) }));
    assert!(receive(&mut phone_device, message).is_empty(), "replay");

    let wait = GroupSaid::CatalogPage { id: 42, page: Some(Box::new(HostPage::Wait { ms: 500 })) }.message().unwrap();
    assert!(desk.session().remote_say(&desk.link, Some(&to), &profile, reply(), |frames, bytes| {
        assert!(frames == 1 && bytes > 0);
        Some(wait.clone())
    }));
    let [message]: [Heard; 1] = phone_device.link.heard().try_into().unwrap();
    assert_eq!(receive(&mut phone_device, message), [RemoteHeard::Said { device: device.clone(), profile: profile.clone(), message: wait }]);

    assert!(!desk.session().remote_say(&desk.link, None, &profile, reply(), |_, _| None));
    assert!(phone_device.link.heard().is_empty(), "a reply can never be broadcast");
}

#[test]
fn a_control_message_is_for_one_connection_and_runs_once() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    pair(&mut mac, &mut ipad, NOW);
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW);
    let next = nori_remote::wire::GroupSaid::Gone { id: "next".into(), instance: None }.message().unwrap();
    let send = |mac: &Device, to: &Device| {
        assert!(mac.session().remote_say(&mac.link, Some(&to.session().group().device), "a", next.clone(), |_, _| None));
        let [message]: [Heard; 1] = to.link.heard().try_into().expect("one command");
        message
    };
    let receive = |d: &mut Device, message| d.act(|s, l| s.heard(l, message, &[], &phone(), NOW)).remote;
    let message = send(&mac, &pixel);
    let command = RemoteHeard::Said { device: mac.session().group().device.clone(), profile: "a".into(), message: next.clone() };
    assert_eq!(receive(&mut pixel, message.clone()), std::slice::from_ref(&command));
    assert!(receive(&mut pixel, message.clone()).is_empty(), "duplicate");
    assert!(receive(&mut ipad, message).is_empty(), "redirected to another device");
    let late = send(&mac, &pixel);
    pixel.link.drop_connection();
    pixel.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW);
    assert!(receive(&mut pixel, late).is_empty(), "from a previous connection");
    let fresh = send(&mac, &pixel);
    assert_eq!(receive(&mut pixel, fresh), [command]);
}

#[test]
fn an_unreadable_copy_survives_local_edits() {
    let hub = Hub::new(NOW);
    let (mut pixel, _mac) = two(&hub);
    let room = pixel.session().room();
    let before = hub.copy(&room).unwrap();
    let key = pixel.session().key().clone();
    let mut damaged = before.clone();
    damaged[0] ^= 1;
    let mut trailing = key.open(Sealed::Copy, &before).unwrap();
    trailing.push(0);
    let other = hub.link();
    other.join(&room, RoomKind::Group);
    let mut replaces = Replaces::Copy(sha256(&before));
    for (i, bad) in [damaged, key.seal(Sealed::Copy, b"{"), key.seal(Sealed::Copy, &trailing)].into_iter().enumerate() {
        other.swap_copy(&room, key.copy_secret(), replaces, bad.clone());
        pixel.link.get_copy(&room);
        settle(&mut [&mut pixel], NOW);
        assert!(pixel.take_events().contains(&SyncEvent::Refused { reason: Refusal::Invalid }));
        pixel.edit(NOW + 1, |s| s[0].name = format!("Edited {i}"));
        settle(&mut [&mut pixel], NOW + 1);
        assert!(hub.copy(&room).as_ref() == Some(&bad), "preserve an unreadable copy");
        replaces = Replaces::Copy(sha256(&bad));
    }
    other.swap_copy(&room, key.copy_secret(), replaces, before.clone());
    pixel.act(|_, l| l.get_copy(&room));
    settle(&mut [&mut pixel], NOW + 2);
    assert_ne!(hub.copy(&room), Some(before), "a readable copy can be brought up to date again");
    assert_eq!(pixel.names(), ["Edited 2"]);
}

#[test]
fn a_relay_cannot_reintroduce_a_departed_device_with_its_recorded_proof() {
    let hub = Hub::new(NOW);
    let mut pixel = Device::new(&hub, "Pixel", phone(), vec![]);
    let mut mac = Device::new(&hub, "Mac", phone(), vec![]);
    pair(&mut pixel, &mut mac, NOW);
    pixel.run(NOW);
    mac.run(NOW);
    let recorded = pixel.link.heard();
    let member = recorded.iter().find_map(|h| match h {
        Heard::Message { from, .. } => Some(*from),
        _ => None,
    }).expect("the other device's challenge");
    let deliver = |pixel: &mut Device, h| pixel.act(|s, l| s.heard(l, h, &[], &phone(), NOW));
    for h in &recorded {
        deliver(&mut pixel, h.clone());
    }
    assert!(pixel.session().devices()[0].online, "the original proof worked");
    mac.link.drop_connection();
    pixel.run(NOW);
    let room = pixel.session().room();
    deliver(&mut pixel, Heard::Arrived { room, member });
    for h in recorded.into_iter().filter(|h| matches!(h, Heard::Message { .. })) {
        assert!(deliver(&mut pixel, h).remote.is_empty());
    }
    assert!(!pixel.session().devices()[0].online, "a reused member number needs a fresh proof");
}

#[test]
fn the_newest_device_can_remove_the_founder_while_both_other_devices_are_offline() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    pair(&mut mac, &mut ipad, NOW);
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW);
    let dir = nori_testdir::TempDir::new("remove-offline");
    for d in [&mut mac, &mut ipad, &mut pixel] {
        d.store.open(dir.path().join(d.name).to_str().unwrap()).unwrap();
        d.session().save();
    }
    let lost = pixel.session().group().device.clone();
    let old = pixel.session().key().clone();
    pixel.link.drop_connection();
    mac.link.drop_connection();
    settle(&mut [&mut ipad], NOW);
    assert!(ipad.act(|s, l| s.remove_device(l, &lost)));
    assert_eq!(ipad.session().devices().len(), 2, "wait for a committed handoff");
    // Even the sender can lose the acknowledgment and restart.
    ipad.link.drop_connection();
    ipad.link.heard();
    for d in [&mut mac, &mut ipad, &mut pixel] {
        d.store.writer.flush();
        d.session = Session::open(d.store.clone());
        d.act(|s, l| s.connect(l));
    }
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW + 1);
    assert!(hub.copy(&old.room()).is_none());
    assert_ne!(&old, ipad.session().key());
    assert_eq!(mac.session().key(), ipad.session().key());
    assert_ne!(mac.session().key(), pixel.session().key());
    assert!(pixel.session().devices().is_empty());
    let told = pixel.take_events();
    assert_eq!(told.iter().filter(|e| matches!(e, SyncEvent::Unpaired { .. })).collect::<Vec<_>>(), [&SyncEvent::Unpaired { name: "iPad".into() }], "told once it is back, by whom");
    assert!(!mac.take_events().iter().chain(&ipad.take_events()).any(|e| matches!(e, SyncEvent::Unpaired { .. })));
    assert_eq!(mac.session().devices().len(), 1);
    assert_eq!(ipad.session().devices().len(), 1);
    ipad.edit(NOW + 2, |s| s[0].name = "New".into());
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW + 2);
    assert_eq!(mac.names(), ["New"]);
    assert_eq!(pixel.names(), ["Home"]);
    let ipad_id = ipad.session().group().device.clone();
    assert!(mac.act(|s, l| s.remove_device(l, &ipad_id)));
    settle(&mut [&mut mac, &mut ipad], NOW + 3);
    assert!(mac.session().devices().is_empty());
    assert!(ipad.session().devices().is_empty());
    assert_ne!(mac.session().key(), ipad.session().key());
}

#[test]
fn removal_rejects_unknown_targets_and_preserves_unupgraded_survivors() {
    let hub = Hub::new(NOW);
    let (mut pixel, mac) = two(&hub);
    let target = mac.session().group().device.clone();
    pixel.act(|s, l| {
        assert!(!s.remove_device(l, "unknown"));
        assert!(!s.remove_device(l, &s.group().device.clone()));
        s.kept.group.saw("legacy", "Old phone", Default::default(), NOW);
        assert!(!s.remove_device(l, &target));
        assert!(s.remove_device(l, "legacy"));
    });
}

#[test]
fn remove_preserves_a_device_paired_while_the_sender_was_away() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    pixel.link.drop_connection();
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    pair(&mut mac, &mut ipad, NOW);
    settle(&mut [&mut mac, &mut ipad], NOW);
    mac.link.drop_connection();
    ipad.link.drop_connection();
    pixel.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel], NOW + 1);
    assert_eq!(pixel.session().devices().len(), 2);
    let lost = mac.session().group().device.clone();
    assert!(pixel.act(|s, l| s.remove_device(l, &lost)));
    settle(&mut [&mut pixel], NOW + 2);
    ipad.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel, &mut ipad], NOW + 3);
    assert_eq!(ipad.session().key(), pixel.session().key());
    assert_eq!(ipad.session().devices().len(), 1);
    assert!(ipad.session().keeps_copy());
}

#[test]
fn removal_honors_an_opt_out_that_reached_the_relay_first() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let target = mac.session().group().device.clone();
    let old = mac.session().room();
    mac.act(|s, l| s.keep_copy(l, false));
    assert!(pixel.session().keeps_copy(), "the opt-out has not reached this device");
    pixel.act(|s, l| {
        assert!(s.remove_device(l, &target));
        assert!(!s.remove_device(l, &target), "a second tap cannot start another handoff");
    });
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    assert_ne!(old, pixel.session().room());
    assert!(!pixel.session().keeps_copy());
    assert!(hub.copy(&old).is_none());
    assert!(hub.copy(&pixel.session().room()).is_none());
    assert!(pixel.session().devices().is_empty());
}

#[test]
fn legacy_copy_import_preserves_unknown_profile_data_on_the_next_save() {
    let hub = Hub::new(NOW);
    let (mut phone, desk) = two(&hub);
    desk.link.drop_connection();
    let (key, room) = (phone.session().key().clone(), phone.session().room());
    let mut copy = saved_copy(&hub, &key);
    copy.v = 3;
    copy.read_by = 1;
    let profile = &mut copy.changes.profiles[0];
    profile.base.push(profile.stamp.clone());
    profile.stamp.n += 1;
    profile.profile.name = "Imported".into();
    let extra = serde_json::json!({"values": [null, true, u64::MAX, "音楽"]});
    profile.newer.insert("future".into(), extra.clone());
    profile.profile.newer.insert("futureSetting".into(), extra.clone());
    let mut original = serde_json::to_value(&copy).unwrap();
    original["future"] = extra.clone();
    original["changes"]["future"] = extra.clone();
    let old = key.seal(Sealed::Copy, &serde_json::to_vec(&original).unwrap());
    assert_eq!(read_copy(&key, &old, NOW).unwrap().profiles, copy.changes, "joining by key alone");
    let other = hub.link();
    other.join(&room, RoomKind::Group);
    other.swap_copy(&room, key.copy_secret(), Replaces::Copy(sha256(&hub.copy(&room).unwrap())), old);
    phone.link.get_copy(&room);
    settle(&mut [&mut phone], NOW + 1);
    assert_eq!(phone.names(), ["Imported"]);
    let migrated = hub.copy(&room).unwrap();
    let plain = key.open(Sealed::Copy, &migrated).unwrap();
    assert_eq!(crate::packed::decode::<Value>(&plain).unwrap(), original);
    phone.link.get_copy(&room);
    settle(&mut [&mut phone], NOW + 1);
    assert_eq!(hub.copy(&room), Some(migrated), "only rewritten once");
    phone.edit(NOW + 2, |servers| servers[0].name = "Edited".into());
    settle(&mut [&mut phone], NOW + 2);
    let saved = saved_copy(&hub, &key);
    let profile = &saved.changes.profiles[0];
    assert_eq!(profile.name(), "Edited");
    assert_eq!(profile.newer["future"], extra);
    assert_eq!(profile.profile.newer["futureSetting"], extra);
}

#[test]
fn an_old_binary_introduction_only_gets_an_update_notice_and_live_json_is_ignored() {
    let (phone, mut desk) = two(&Hub::new(NOW));
    let s = phone.session();
    let mut card = s.card(&phone.here);
    card.version = 4;
    let hello = Said::Hello { card, answer: false, new: false };
    let old = nori_pack::to_vec_named(&Envelope { v: 4, read_by: 4, live: None, said: &hello }).unwrap();
    let json = serde_json::to_vec(&Envelope { v: 3, read_by: 1, live: None, said: &hello }).unwrap();
    let store = desk.store.clone();
    let mut exchange = |payload| desk.act(|d, link| d.direct(link, vec![payload], &store, &phone.here, NOW));
    let (out, device, answer) = exchange(s.key().seal(Sealed::Message, &json));
    assert!(device.is_none() && out.events.is_empty() && !out.profiles_changed() && answer.is_empty());
    let (out, device, answer) = exchange(s.key().seal(Sealed::Message, &old));
    assert!(device.is_none());
    assert_eq!(out.events, [SyncEvent::UpdateOther { name: "Pixel".into() }]);
    assert!(!out.profiles_changed());
    let check_notice = |answer: Vec<Vec<u8>>| {
        assert_eq!(answer.len(), 1);
        let bytes = s.key().open(Sealed::Message, &answer[0]).unwrap();
        let notice: Envelope<()> = crate::packed::decode(&bytes).unwrap();
        assert_eq!((notice.v, notice.read_by), (VERSION, READ_BY));
        assert!(notice.read_by > 4);
    };
    check_notice(answer);
    assert_eq!(exchange(s.direct_hello(&phone.here)).2.len(), 1);

    // Relay challenges have no device name yet.
    let live = Live { sender: [157; 16], target: None, sequence: 1 };
    let challenge = Envelope { v: 4, read_by: 4, live: Some(live), said: Said::Challenge { nonce: [173; 16] } };
    let payload = s.key().seal(Sealed::Message, &nori_pack::to_vec_named(&challenge).unwrap());
    let relay = Direct::new(None);
    desk.act(|d, _| {
        let peer = *d.peers.keys().next().unwrap();
        d.message(&relay, peer, &payload, Profiles::Stored(&store), &phone.here, NOW);
    });
    check_notice(relay.answer());
}

#[test]
fn introductions_are_binary() {
    let (phone, _) = two(&Hub::new(NOW));
    let s = phone.session();
    let card = s.card(&phone.here);
    let hello = Said::Hello { card: card.clone(), answer: false, new: false };
    let challenge = Said::Challenge { nonce: [157; 16] };
    let proof = Said::Proof { echo: [173; 16], card, new: false };
    for (name, said) in [("challenge", challenge), ("proof", proof), ("LAN hello", hello)] {
        let live = || match said {
            Said::Hello { .. } => None,
            _ => Some(Live { sender: [157; 16], target: matches!(said, Said::Proof { .. }).then_some([173; 16]), sequence: 42 }),
        };
        let json = serde_json::to_vec(&Envelope { v: 3, read_by: 3, live: live(), said: &said }).unwrap();
        let packed = s.plain(&said, live());
        let sealed = |bytes: &[u8]| s.key().seal(Sealed::Message, bytes).len();
        println!("{name} sealed bytes, JSON {} binary {}", sealed(&json), sealed(&packed));
        assert!(packed.len() < json.len());
        let read: Envelope<Said> = crate::packed::decode(&packed).unwrap();
        assert_eq!(read.said, said);
    }
}

#[test]
fn lan_and_server_copies_hold_the_same_named_profiles_and_markers() {
    let hub = Hub::new(NOW);
    let (mut phone, _desk) = two(&hub);
    phone.edit(NOW + 1, |list| list.push(youtube("y")));
    phone.edit(NOW + 2, |list| { list.remove(0); });
    let s = phone.session();
    let mut changes = s.kept.book.state();
    assert!(!changes.profiles.is_empty() && !changes.removed.is_empty());
    let copy = saved_copy(&hub, s.key());
    assert_eq!((copy.v, copy.read_by), (COPY_VERSION, COPY_VERSION));
    let old = serde_json::to_vec(&copy).unwrap();
    let packed = nori_pack::to_vec_named(&copy).unwrap();
    let sealed = |bytes: &[u8]| s.key().seal(Sealed::Copy, bytes).len();
    println!("copy sealed bytes, JSON {} binary {}", sealed(&old), sealed(&packed));
    assert!(packed.len() < old.len());
    assert_eq!(copy.changes, changes);
    let keep = s.group().keep.clone();
    changes.profiles.sort_by(|a, b| a.id.cmp(&b.id));
    changes.removed.sort_by(|a, b| a.id.cmp(&b.id));
    let held = nori_pack::to_vec_named(&(&changes, &keep)).unwrap();
    println!("digest input bytes, JSON {} binary {}", serde_json::to_vec(&(&changes, &keep)).unwrap().len(), held.len());
    assert_eq!(s.held(), b64(&sha256(&held)[..12]));

    changes.profiles[0].newer.insert("future".into(), serde_json::json!([u64::MAX, "音楽"]));
    let said = Said::Profiles { changes, keep, whole: true, saving: false };
    let read: Envelope<Said> = crate::packed::decode(&s.plain(&said, None)).unwrap();
    assert_eq!((read.v, read.read_by), (VERSION, READ_BY));
    assert_eq!(read.said, said);
}

#[test]
fn live_messages_are_binary_and_preserve_future_profile_fields() {
    let (mut phone, mut desk) = two(&Hub::new(NOW));
    let s = phone.session();
    let mut changes = s.kept.book.state();
    changes.profiles[0].newer.insert("future".into(), serde_json::json!({"values": [null, true, u64::MAX, "音楽"]}));
    let profile = Said::Profiles { changes, keep: s.group().keep.clone(), whole: true, saving: false };
    use nori_remote::wire::{Body, GroupSaid, Op};
    let pause = GroupSaid::Event {
        from: "phone".into(), to: "desktop".into(), at: None,
        body: Body::Command { id: 42, jam: None, op: Box::new(Op::Pause) },
    };
    let command = Said::Remote { playing: None, profile: "a".repeat(22), message: pause.message().unwrap() };
    let live = || Live { sender: [157; 16], target: Some([173; 16]), sequence: 42 };
    let old = |said| serde_json::to_vec(&Envelope { v: 3, read_by: 3, live: Some(live()), said }).unwrap();
    let old_command = serde_json::json!({"t":"remote", "profile":"a".repeat(22), "message":pause});
    for (name, plain, said) in [("profile", old(serde_json::to_value(&profile).unwrap()), profile), ("pause", old(old_command), command)] {
        let packed = compact::encode(&said, &live()).unwrap();
        let body = match &said {
            Said::Remote { profile, playing, message } => nori_pack::to_vec_named(&(profile, playing, message)).unwrap(),
            _ => nori_pack::to_vec_named(&said).unwrap(),
        };
        assert_eq!(&packed[42..], body);
        let size = |bytes: &[u8]| s.key().seal(Sealed::Message, bytes).len();
        println!("{name} sealed bytes, JSON {} binary {}", size(&plain), size(&packed));
        assert!(size(&packed) < size(&plain));
        s.say(&phone.link, To::Everyone, &said);
        let [Heard::Message { from, payload, .. }]: [Heard; 1] = desk.link.heard().try_into().expect("one message") else { panic!("no message") };
        let bytes = s.key().open(Sealed::Message, &payload).unwrap();
        assert_eq!(desk.session().unpack(from, &bytes).unwrap().1, said);
    }
    // The same edit as JSON, authentic in every other way, is not read.
    phone.edit(NOW + 1, |list| list[0].name = "Edited".into());
    let [Heard::Message { from, payload, .. }]: [Heard; 1] = desk.link.heard().try_into().expect("one edit") else { panic!("no edit") };
    let key = phone.session().key().clone();
    let (live, said) = desk.session().unpack(from, &key.open(Sealed::Message, &payload).unwrap()).unwrap();
    let json = key.seal(Sealed::Message, &serde_json::to_vec(&Envelope { v: 3, read_by: 3, live: Some(live), said }).unwrap());
    let names = |desk: &mut Device, payload| {
        let out = desk.session.as_mut().unwrap().heard(&desk.link, Heard::Message { room: phone.session().room(), from, alone: true, payload }, &desk.servers, &desk.here, NOW + 1);
        out.servers.map(|s| s[0].name.clone())
    };
    assert_eq!(names(&mut desk, json), None);
    assert_eq!(names(&mut desk, payload), Some("Edited".into()));
}

/// What two devices that already agree say when one of them comes back to the server (a network change, a
/// server restart): who each is, and nothing of the profiles they both hold.
#[test]
fn a_device_back_with_nothing_new_says_who_it_is_and_not_its_profiles() {
    let hub = Hub::new(NOW);
    let mut pixel = Device::new(&hub, "Pixel", phone(), vec![navidrome("a", "https://music.example"), navidrome("b", "https://work.example"), youtube("c")]);
    let mut mac = Device::new(&hub, "MacBook", phone(), vec![]);
    pair(&mut pixel, &mut mac, NOW);
    settle(&mut [&mut pixel, &mut mac], NOW);
    assert_eq!(mac.names(), ["Home", "Home", "YT"]);
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = sent.clone();
    hub.lose(move |payload| {
        seen.lock().unwrap().push(payload.len());
        false
    });
    mac.link.drop_connection();
    mac.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    let back = std::mem::take(&mut *sent.lock().unwrap());
    let total: usize = back.iter().sum();
    println!("back on the server with nothing new: {} messages, {total} bytes sealed: {back:?}", back.len());
    assert_eq!(mac.names(), ["Home", "Home", "YT"]);
    // A challenge and a proof each way; the profiles both hold stay home.
    assert_eq!(back.len(), 4, "{back:?}");
    assert!(total <= 2_000, "{back:?}");
    // A change made while one was away still goes, whole state or not.
    mac.link.drop_connection();
    pixel.edit(NOW + 2, |s| s[0].name = "Music".into());
    mac.act(|s, l| s.connect(l));
    settle(&mut [&mut pixel, &mut mac], NOW + 3);
    assert_eq!(mac.names(), ["Home", "Music", "YT"]);
}

#[test]
fn a_note_not_answered_before_a_phone_rested_is_read_when_it_is_back() {
    let hub = Hub::new(NOW);
    let (pixel, mut mac) = two(&hub);
    let (key, gone) = (mac.session().key().clone(), pixel.session().group().device.clone());
    pixel.link.drop_connection();
    let other = hub.link();
    other.join(&key.departures_room(), RoomKind::Group);
    let note = serde_json::to_vec(&serde_json::json!({ "left": [gone] })).unwrap();
    other.swap_copy(&key.departures_room(), key.departures_secret(), Replaces::Nothing, key.seal(Sealed::Departures, &note));
    // The copy was saved by a device that had not read it.
    let mut copy = saved_copy(&hub, &key);
    copy.noted = false;
    copy.v = 3;
    copy.read_by = 1;
    let blob = key.seal(Sealed::Copy, &serde_json::to_vec(&copy).unwrap());
    hub.forget_copy(&key.room());
    other.join(&key.room(), RoomKind::Group);
    other.swap_copy(&key.room(), key.copy_secret(), Replaces::Nothing, blob);
    other.drop_connection();
    mac.link.drop_connection();
    mac.link.heard();
    mac.act(|s, l| s.connect(l));
    // The group's room answers, the note's does not.
    while mac.session().notes.is_none() {
        assert!(mac.run(NOW + 1));
    }
    mac.link.drop_connection();
    mac.link.heard();
    assert_eq!(mac.session().devices().len(), 1);
    mac.act(|s, l| s.connect(l));
    settle(&mut [&mut mac], NOW + 2);
    assert!(mac.session().devices().is_empty());
}

/// What `device` lists the others as, by their own names.
fn called(device: &Device) -> Vec<(String, String)> {
    let mut called: Vec<_> = device.session().devices().into_iter().map(|d| (d.own_name, d.name)).collect();
    called.sort();
    called
}

fn rename(on: &mut Device, device: &str, name: &str) {
    let events = on.act(|s, link| s.rename_device(link, device, name)).expect("a device of the group").1;
    on.events.extend(events);
}

fn id(device: &Device) -> String {
    device.session().group().device.clone()
}

#[test]
fn a_device_renamed_on_another_is_called_that_on_every_device_and_by_itself() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    pair(&mut mac, &mut ipad, NOW);
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW);
    let phone_id = id(&pixel);
    rename(&mut mac, &phone_id, "  Living room\nphone ");
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW + 1);
    assert_eq!(pixel.session().my_name(), "Living room phone");
    for d in [&mac, &ipad] {
        assert!(called(d).contains(&("Pixel".into(), "Living room phone".into())), "{:?}", called(d));
    }
    // Left empty, or typed as it was, it goes by its own name again.
    for own in ["", "Pixel"] {
        rename(&mut ipad, &phone_id, "Phone");
        rename(&mut ipad, &phone_id, own);
        settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW + 2);
        assert_eq!(pixel.session().my_name(), "Pixel");
        assert!(called(&mac).contains(&("Pixel".into(), "Pixel".into())));
        assert!(mac.session().devices().iter().all(|d| d.chosen_name.is_none()));
    }
    assert!(mac.act(|s, link| s.rename_device(link, "nobody", "X")).is_none());
}

#[test]
fn a_name_chosen_while_devices_were_away_reaches_them_with_and_without_a_kept_copy() {
    for copy in [true, false] {
        let hub = Hub::new(NOW);
        let (mut pixel, mut mac) = two(&hub);
        if !copy {
            pixel.act(|s, link| s.keep_copy(link, false));
            settle(&mut [&mut pixel, &mut mac], NOW);
        }
        let (phone_id, mac_id) = (id(&pixel), id(&mac));
        mac.link.drop_connection();
        settle(&mut [&mut pixel], NOW + 1);
        rename(&mut pixel, &mac_id, "Desk");
        rename(&mut pixel, &phone_id, "Pocket");
        settle(&mut [&mut pixel], NOW + 1);
        if copy {
            // The phone is gone before the Mac is back: only the copy can tell.
            pixel.link.drop_connection();
        }
        mac.act(|s, link| s.connect(link));
        settle(&mut [&mut pixel, &mut mac], NOW + 2);
        assert_eq!(mac.session().my_name(), "Desk", "copy: {copy}");
        assert_eq!(called(&mac), [("Pixel".to_string(), "Pocket".to_string())], "copy: {copy}");
        let kept = serde_json::to_string(&mac.session().kept).unwrap();
        assert_eq!(serde_json::from_str::<Kept>(&kept).unwrap().group.names.len(), 2, "kept over a restart");
    }
}

#[test]
fn the_newer_of_two_names_wins_and_a_device_that_leaves_takes_its_name_along() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let mac_id = id(&mac);
    mac.link.drop_connection();
    settle(&mut [&mut pixel], NOW + 1);
    rename(&mut mac, &mac_id, "First");
    rename(&mut mac, &mac_id, "Second");
    rename(&mut pixel, &mac_id, "Once");
    mac.act(|s, link| s.connect(link));
    settle(&mut [&mut pixel, &mut mac], NOW + 2);
    assert_eq!((mac.session().my_name(), called(&pixel)[0].1.clone()), ("Second".into(), "Second".into()));
    pixel.take_events();
    mac.act(|s, link| s.reset(link, NOW + 3));
    settle(&mut [&mut pixel, &mut mac], NOW + 3);
    assert_eq!(pixel.take_events(), [SyncEvent::DeviceLeft { name: "Second".into() }]);
    assert!(pixel.session().group().names.is_empty());
    assert_eq!(mac.session().my_name(), "Second", "it keeps the name in the group it starts");
}

#[test]
fn a_new_device_learns_the_names_and_a_renamed_one_keeps_its_name_in_another_group() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let phone_id = id(&pixel);
    rename(&mut pixel, &phone_id, "Pocket");
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    assert_eq!(pair(&mut pixel, &mut ipad, NOW + 2).name, "iPad");
    assert!(called(&ipad).contains(&("Pixel".into(), "Pocket".into())), "from the welcome alone");
    let mut tv = Device::new(&hub, "TV", phone(), vec![]);
    let mut pc = Device::new(&hub, "PC", phone(), vec![]);
    pair(&mut tv, &mut pc, NOW + 3);
    settle(&mut [&mut pixel, &mut mac, &mut ipad, &mut tv, &mut pc], NOW + 3);
    pair(&mut tv, &mut pixel, NOW + 4);
    settle(&mut [&mut pixel, &mut mac, &mut ipad, &mut tv, &mut pc], NOW + 4);
    assert!(called(&pc).contains(&("Pixel".into(), "Pocket".into())), "{:?}", called(&pc));
}

#[test]
fn a_name_taken_back_stays_so_after_another_device_is_removed() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    pair(&mut mac, &mut ipad, NOW);
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW);
    let (phone_id, ipad_id) = (id(&pixel), id(&ipad));
    rename(&mut pixel, &phone_id, "Kitchen");
    settle(&mut [&mut pixel, &mut mac, &mut ipad], NOW + 1);
    mac.link.drop_connection();
    settle(&mut [&mut pixel, &mut ipad], NOW + 2);
    rename(&mut pixel, &phone_id, "");
    settle(&mut [&mut pixel, &mut ipad], NOW + 2);
    assert!(pixel.act(|s, link| s.remove_device(link, &ipad_id)));
    settle(&mut [&mut pixel, &mut ipad], NOW + 3);
    mac.act(|s, link| s.connect(link));
    settle(&mut [&mut pixel, &mut mac], NOW + 4);
    assert_eq!((pixel.session().my_name(), called(&mac)), ("Pixel".into(), vec![("Pixel".into(), "Pixel".into())]));
}

#[test]
fn a_device_new_in_the_kept_copy_is_announced_by_its_chosen_name() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    pixel.link.drop_connection();
    let mut ipad = Device::new(&hub, "iPad", phone(), vec![]);
    pair(&mut mac, &mut ipad, NOW + 1);
    settle(&mut [&mut mac, &mut ipad], NOW + 1);
    let ipad_id = id(&ipad);
    rename(&mut mac, &ipad_id, "Couch");
    settle(&mut [&mut mac, &mut ipad], NOW + 1);
    mac.link.drop_connection();
    ipad.link.drop_connection();
    pixel.act(|s, link| s.connect(link));
    settle(&mut [&mut pixel], NOW + 2);
    assert_eq!(pixel.take_events(), [SyncEvent::NewDevice { name: "Couch".into() }]);
}

/// A nori without chosen names reads a card and a copy that carry them, and shows a renamed device by its
/// new name; what it saves without them is made good by the next device that reads it.
#[test]
fn an_older_nori_still_reads_what_carries_names() {
    let hub = Hub::new(NOW);
    let (mut pixel, mut mac) = two(&hub);
    let phone_id = id(&pixel);
    rename(&mut pixel, &phone_id, "Pocket");
    settle(&mut [&mut pixel, &mut mac], NOW + 1);
    let card = serde_json::to_value(pixel.session().card(&pixel.here)).unwrap();
    assert_eq!((card["name"].as_str(), card["own"].as_str()), (Some("Pocket"), Some("Pixel")));
    let mut old = serde_json::to_value(mac.session().card(&mac.here)).unwrap();
    old.as_object_mut().unwrap().remove("names");
    assert!(serde_json::from_value::<Card>(old).unwrap().names.is_empty());
    let room = pixel.session().room();
    let read = |hub: &Hub| read_copy(pixel.session().key(), &hub.copy(&room).unwrap(), NOW).unwrap().names;
    assert_eq!(read(&hub).len(), 1);
}
