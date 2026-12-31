//! A private sync server: devices that find their group with its auth key alone.

use super::*;

const KEY: &str = "34567-89ABC-DEFGH-JKMNP-QRSTH";
const MINE: &str = "https://mine.example";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Another auth key than [`KEY`].
fn other_key() -> String {
    "23456789ABCDEFGHJKMNPQRSTUVWXYZ".chars().map(|last| format!("ZZZZZ-ZZZZZ-ZZZZZ-ZZZZZ-ZZZZ{last}")).find(|k| AuthKey::parse(k).is_some()).expect("one of them checks")
}

fn private() -> Hub {
    let hub = Hub::new(NOW);
    hub.private(KEY);
    hub
}

fn device(hub: &Hub, servers: Vec<SavedServer>) -> Device {
    let d = Device::new(hub, Reach::Computer, servers);
    use_server(&d, MINE);
    d
}

fn use_server(d: &Device, server: &str) {
    d.settings.put(StoredPrefs { sync_server: Some(server.into()), ..d.settings.current().unwrap() });
    d.syncing.settings_changed();
}

/// The user types `key` on `d`, called `name`.
fn give(d: &Device, key: &str, name: &str) {
    assert!(d.syncing.set_auth_key(key.into(), name.into()));
}

fn others(d: &Device) -> Vec<(String, bool)> {
    let mut others: Vec<_> = d.syncing.devices().into_iter().map(|d| (d.name, d.online)).collect();
    others.sort();
    others
}

fn on(name: &str) -> (String, bool) {
    (name.into(), true)
}

fn off(name: &str) -> (String, bool) {
    (name.into(), false)
}

pub(super) fn group_room(d: &Device) -> RoomName {
    d.syncing.inner().running.as_ref().unwrap().paired.as_ref().unwrap().session.room()
}

#[test]
fn the_auth_key_alone_brings_a_new_device_in_with_no_other_on() {
    let hub = private();
    let pixel = device(&hub, vec![navidrome("a", "https://music.example")]);
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel]);
    assert_eq!((pixel.syncing.state(), pixel.paired(), others(&pixel)), (SyncState::Connected, true, vec![]), "the first device starts the group");
    assert_eq!(pixel.net.open_sockets(), 1, "and leaves the home room");
    pixel.syncing.shutdown();

    let mac = device(&hub, vec![]);
    // As it may be typed: lower case, spaces for dashes.
    give(&mac, &KEY.to_lowercase().replace('-', " "), "MacBook");
    settle(&[&mac]);
    assert_eq!((mac.syncing.state(), mac.names()), (SyncState::Connected, vec!["Home".to_string()]));
    assert_eq!((others(&mac), mac.net.open_sockets()), (vec![off("Pixel")], 1));
    assert_eq!(mac.syncing.pairing(), PairingView::Idle, "nothing to confirm");

    pixel.syncing.settings_changed();
    settle(&[&pixel, &mac]);
    assert_eq!((others(&pixel), others(&mac)), (vec![on("MacBook")], vec![on("Pixel")]));
    mac.rename("Casa");
    settle(&[&pixel, &mac]);
    mac.tasks.pass(S);
    settle(&[&pixel, &mac]);
    assert_eq!(pixel.names(), ["Casa"]);
}

#[test]
fn a_profile_both_devices_have_is_one_after_the_key_joined_them() {
    let hub = private();
    let pixel = device(&hub, vec![navidrome("a", "https://music.example")]);
    let mac = device(&hub, vec![navidrome("b", "https://music.example"), navidrome("c", "https://other.example")]);
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel]);
    give(&mac, KEY, "MacBook");
    settle(&[&pixel, &mac]);
    assert_eq!((pixel.names().len(), mac.names().len()), (2, 2), "{:?} {:?}", pixel.names(), mac.names());
}

#[test]
fn two_devices_given_the_key_at_once_come_to_one_group() {
    let hub = private();
    let (pixel, mac) = (device(&hub, vec![navidrome("a", "https://music.example")]), device(&hub, vec![]));
    give(&pixel, KEY, "Pixel");
    give(&mac, KEY, "MacBook");
    settle(&[&pixel, &mac]);
    assert_eq!(group_room(&pixel), group_room(&mac));
    assert_eq!((others(&pixel), mac.names()), (vec![on("MacBook")], vec!["Home".to_string()]));
}

#[test]
fn a_wrong_key_says_so_and_a_mistyped_one_is_not_taken() {
    let hub = private();
    let pixel = device(&hub, vec![]);
    assert!(!pixel.syncing.set_auth_key(KEY[..20].into(), "Pixel".into()), "cut short");
    assert!(!pixel.syncing.set_auth_key(KEY.replace('3', "4"), "Pixel".into()), "mistyped");
    settle(&[&pixel]);
    assert_eq!((pixel.syncing.auth_key().as_str(), pixel.syncing.state(), pixel.net.opened.load(Ordering::Relaxed)), ("", SyncState::Idle, 0));

    give(&pixel, &other_key(), "Pixel");
    settle(&[&pixel]);
    assert_eq!(pixel.syncing.state(), SyncState::Stopped { refused: Refusal::AuthKey });
    assert!(!pixel.paired());
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel]);
    assert_eq!((pixel.syncing.auth_key().as_str(), pixel.syncing.state()), (KEY, SyncState::Connected));
}

#[test]
fn without_the_key_a_private_server_refuses_a_code_and_says_why() {
    let hub = private();
    let mac = device(&hub, vec![]);
    mac.syncing.pair_show("MacBook".into());
    settle(&[&mac]);
    assert_eq!(mac.syncing.pairing(), PairingView::Refused { reason: PairingRefused::Server { reason: Refusal::AuthKey } });
}

#[test]
fn a_new_device_s_code_follows_the_server_and_its_key_until_the_key_brings_it_in() {
    let (public, mine) = (Hub::new(NOW), private());
    let device = |servers| {
        let d = Device::new(&public, Reach::Computer, servers);
        d.net.elsewhere("mine.example", &mine);
        d
    };
    let code = |d: &Device| match d.syncing.pairing() {
        PairingView::Code { link, .. } => link,
        other => panic!("a code: {other:?}"),
    };
    let pixel = device(vec![navidrome("a", "https://music.example")]);
    pixel.syncing.pair_show("Pixel".into());
    settle(&[&pixel]);
    let on_noris = code(&pixel);
    use_server(&pixel, MINE);
    settle(&[&pixel]);
    assert_eq!(pixel.syncing.pairing(), PairingView::Refused { reason: PairingRefused::Server { reason: Refusal::AuthKey } }, "it moved there, with no key");
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel]);
    assert_ne!(code(&pixel), on_noris, "the first device has its group, and a code for another's");
    assert_eq!((pixel.paired(), pixel.syncing.state()), (true, SyncState::Connected));

    let mac = device(vec![]);
    mac.syncing.pair_show("MacBook".into());
    settle(&[&pixel, &mac]);
    use_server(&mac, MINE);
    give(&mac, KEY, "MacBook");
    settle(&[&pixel, &mac]);
    assert_eq!((mac.syncing.pairing(), mac.names()), (PairingView::Paired, vec!["Home".to_string()]));
}

#[test]
fn an_unpaired_device_lets_go_of_the_key_and_a_new_one_finds_the_group_s_new_key() {
    let hub = private();
    let pixel = device(&hub, vec![navidrome("a", "https://music.example")]);
    let mac = device(&hub, vec![]);
    let tv = device(&hub, vec![]);
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel]);
    give(&mac, KEY, "MacBook");
    settle(&[&pixel, &mac]);
    give(&tv, KEY, "TV");
    settle(&[&pixel, &mac, &tv]);
    let before = group_room(&pixel);
    let id = pixel.syncing.devices().into_iter().find(|d| d.name == "MacBook").unwrap().device;
    assert!(pixel.syncing.remove_device(id));
    settle(&[&pixel, &mac, &tv]);
    assert!(group_room(&pixel) != before && group_room(&pixel) == group_room(&tv));
    assert_eq!((mac.paired(), mac.syncing.auth_key().as_str(), mac.syncing.state(), mac.net.open_sockets()), (false, "", SyncState::Idle, 0));
    assert_eq!(mac.syncing.unpaired_by().as_deref(), Some("Pixel"));
    // It stays out after a restart too.
    mac.syncing.settings_changed();
    mac.syncing.foreground(true);
    settle(&[&mac]);
    assert_eq!(mac.net.open_sockets(), 0);

    pixel.syncing.shutdown();
    tv.syncing.shutdown();
    let tablet = device(&hub, vec![]);
    give(&tablet, KEY, "Tablet");
    settle(&[&tablet]);
    assert_eq!((tablet.names(), others(&tablet)), (vec!["Home".to_string()], vec![off("Pixel"), off("TV")]));
}

/// A lost device: the server gets another key, then the devices that stay, and one of them unpairs it.
#[test]
fn another_key_on_the_server_keeps_the_group_together_and_a_lost_device_out() {
    let hub = private();
    let (pixel, mac, lost) = (device(&hub, vec![navidrome("a", "https://music.example")]), device(&hub, vec![]), device(&hub, vec![]));
    for (d, name) in [(&pixel, "Pixel"), (&mac, "MacBook"), (&lost, "Lost")] {
        give(d, KEY, name);
        settle(&[&pixel, &mac, &lost]);
    }
    let id = pixel.syncing.devices().into_iter().find(|d| d.name == "Lost").unwrap().device;
    hub.private(&other_key());
    for d in [&pixel, &mac, &lost] {
        d.net.drop_all();
    }
    for _ in 0..10 {
        settle(&[&pixel, &mac, &lost]);
        [&pixel, &mac, &lost].iter().for_each(|d| d.tasks.pass(S));
    }
    assert_eq!(lost.syncing.state(), SyncState::Stopped { refused: Refusal::AuthKey });
    let opened = pixel.net.opened.load(Ordering::Relaxed);
    give(&pixel, &other_key(), "Pixel");
    settle(&[&pixel]);
    give(&mac, &other_key(), "MacBook");
    settle(&[&pixel, &mac]);
    assert_eq!((others(&pixel), others(&mac)), (vec![off("Lost"), on("MacBook")], vec![off("Lost"), on("Pixel")]));
    assert_eq!(pixel.net.opened.load(Ordering::Relaxed) - opened, 2, "the group's room and one look in the new key's home room");

    assert!(pixel.syncing.remove_device(id));
    settle(&[&pixel, &mac, &lost]);
    assert_eq!((others(&pixel), others(&mac)), (vec![on("MacBook")], vec![on("Pixel")]));
    let tablet = device(&hub, vec![]);
    give(&tablet, &other_key(), "Tablet");
    settle(&[&pixel, &mac, &tablet]);
    assert_eq!((tablet.names(), group_room(&tablet) == group_room(&pixel)), (vec!["Home".to_string()], true), "the new key's home room names the group's new key");
    assert_eq!(lost.syncing.state(), SyncState::Stopped { refused: Refusal::AuthKey });
}

#[test]
fn a_device_the_group_went_on_without_comes_back_by_itself() {
    let hub = private();
    let pixel = device(&hub, vec![navidrome("a", "https://music.example")]);
    let mac = device(&hub, vec![]);
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel]);
    give(&mac, KEY, "MacBook");
    settle(&[&pixel, &mac]);
    // With no kept copy, nobody hears of a device that joined while they were off.
    pixel.syncing.keep_copy(false);
    settle(&[&pixel, &mac]);
    pixel.syncing.shutdown();
    mac.syncing.shutdown();
    let tv = device(&hub, vec![]);
    give(&tv, KEY, "TV");
    settle(&[&tv]);
    assert!(tv.paired());
    tv.syncing.shutdown();
    settle(&[&tv]);
    for d in [&pixel, &mac] {
        d.syncing.settings_changed();
    }
    settle(&[&pixel, &mac]);
    assert_eq!(others(&pixel), [on("MacBook")]);
    let id = pixel.syncing.devices()[0].device.clone();
    assert!(pixel.syncing.remove_device(id));
    settle(&[&pixel, &mac]);
    tv.syncing.settings_changed();
    settle(&[&pixel, &tv]);
    assert_eq!((others(&pixel), group_room(&pixel) == group_room(&tv)), (vec![on("TV")], true));
    assert!(!tv.told.events.lock().unwrap().iter().any(|e| matches!(e, SyncEvent::Unpaired { .. })), "nobody unpaired it");
    assert_eq!(tv.syncing.unpaired_by(), None);
}

#[test]
fn a_group_moves_to_the_private_server_its_devices_get_the_key_of() {
    let (public, mine) = (Hub::new(NOW), private());
    let on_public = |servers| {
        let d = Device::new(&public, Reach::Computer, servers);
        d.net.elsewhere("mine.example", &mine);
        d
    };
    let (pixel, mac) = (on_public(vec![navidrome("a", "https://music.example")]), on_public(vec![]));
    pair(&pixel, &mac);
    let room = group_room(&pixel);
    for d in [&pixel, &mac] {
        use_server(d, MINE);
    }
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel, &mac]);
    assert_eq!((public.members(&room), mine.members(&room)), (1, 1), "one after the other");
    give(&mac, KEY, "MacBook");
    settle(&[&pixel, &mac]);
    assert_eq!((public.members(&room), mine.members(&room)), (0, 2));
    assert_eq!((others(&pixel), pixel.syncing.group_origin().as_deref()), (vec![on("MacBook")], Some(MINE)));
    assert!(mine.copy(&room).is_some(), "with its kept copy");
    assert_eq!((pixel.names(), mac.names()), (vec!["Home".to_string()], vec!["Home".to_string()]));
}

#[test]
fn a_code_brings_the_key_and_the_new_device_stays_in_the_group_it_was_let_into() {
    let (public, mine) = (Hub::new(NOW), private());
    let on_both = |servers| {
        let d = Device::new(&public, Reach::Computer, servers);
        d.net.elsewhere("mine.example", &mine);
        d
    };
    let (pixel, mac) = (on_both(vec![navidrome("a", "https://music.example")]), on_both(vec![]));
    use_server(&pixel, MINE);
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel]);
    // The new device waits on nori's server and names no other.
    pair(&pixel, &mac);
    assert_eq!((others(&pixel), others(&mac)), (vec![on("MacBook")], vec![on("Pixel")]));
    assert_eq!(mine.members(&group_room(&pixel)), 2, "both on the private server");
    assert_eq!(mac.syncing.auth_key(), KEY, "as its server now, with the key");

    // Another group's code: the device leaves its own for it, and does not go back by the key.
    let tv = on_both(vec![]);
    let friend = on_both(vec![navidrome("f", "https://friend.example")]);
    pair(&friend, &tv);
    auth::hold(&friend.settings, MINE, AuthKey::parse(KEY).as_ref(), "Pixel");
    friend.told.events.lock().unwrap().clear();
    pair(&friend, &mac);
    settle(&[&pixel, &mac, &friend, &tv]);
    mac.syncing.settings_changed();
    settle(&[&pixel, &mac, &friend, &tv]);
    assert_eq!((others(&mac), others(&pixel)), (vec![on("MacBook"), on("Pixel")], vec![]), "the friend's phone and TV");
}

#[test]
fn a_guest_without_the_key_joins_a_jam_there_and_nobody_starts_one() {
    #[derive(Default)]
    struct Heard(Mutex<Vec<JamHeard>>);
    impl JamRoom for Heard {
        fn heard(&self, heard: JamHeard) {
            self.0.lock().unwrap().push(heard);
        }
    }
    let entered = |jam: &Heard| jam.0.lock().unwrap().iter().any(|h| matches!(h, JamHeard::Entered { .. }));
    let hub = private();
    let (host, guest) = (device(&hub, vec![]), Device::new(&hub, Reach::Computer, vec![]));
    give(&host, KEY, "Pixel");
    settle(&[&host]);
    let room = RoomName::random();
    let (hosts, joins) = (Arc::new(Heard::default()), Arc::new(Heard::default()));
    guest.syncing.jam_open(MINE.into(), room.clone(), false, joins.clone());
    settle(&[&host, &guest]);
    assert!(!entered(&joins), "no jam there yet");
    host.syncing.jam_open(MINE.into(), room.clone(), true, hosts.clone());
    settle(&[&host, &guest]);
    assert!(entered(&hosts));
    for _ in 0..60 {
        guest.tasks.pass(S);
        settle(&[&host, &guest]);
    }
    assert!(entered(&joins), "tried again with the host in");
}

#[test]
fn a_device_looks_in_the_home_room_again_after_a_week_and_never_from_a_pocket() {
    let hub = private();
    let pixel = Device::new(&hub, Reach::Phone, vec![navidrome("a", "https://music.example")]);
    use_server(&pixel, MINE);
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel]);
    assert_eq!(pixel.net.opened.load(Ordering::Relaxed), 0, "in the background it waits");
    pixel.syncing.foreground(true);
    settle(&[&pixel]);
    assert_eq!(pixel.syncing.state(), SyncState::Connected);
    let opened = || pixel.net.opened.swap(0, Ordering::Relaxed);
    assert_eq!(opened(), 2, "the home room, then the group's");
    for (away, sockets) in [(DAY, 1), (8 * DAY, 2), (DAY, 1)] {
        pixel.syncing.foreground(false);
        pixel.tasks.pass(Duration::from_secs(20 * 60));
        settle(&[&pixel]);
        assert_eq!((pixel.syncing.state(), pixel.net.open_sockets()), (SyncState::Resting, 0));
        pixel.tasks.pass(away);
        pixel.syncing.foreground(true);
        settle(&[&pixel]);
        assert_eq!((opened(), pixel.net.open_sockets()), (sockets, 1), "after {away:?}");
    }
}

#[test]
fn reset_pairing_lets_go_of_the_key_and_the_group() {
    let hub = private();
    let (pixel, mac) = (device(&hub, vec![navidrome("a", "https://music.example")]), device(&hub, vec![]));
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel]);
    give(&mac, KEY, "MacBook");
    settle(&[&pixel, &mac]);
    mac.syncing.reset();
    settle(&[&pixel, &mac]);
    assert_eq!((mac.paired(), mac.syncing.auth_key().as_str(), mac.syncing.state(), mac.names()), (false, "", SyncState::Idle, vec!["Home".to_string()]));
    assert_eq!((others(&pixel), mac.syncing.unpaired_by()), (vec![], None));
    // Given the key again it is back.
    give(&mac, KEY, "MacBook");
    settle(&[&pixel, &mac]);
    assert_eq!((others(&pixel), pixel.names()), (vec![on("MacBook")], vec!["Home".to_string()]));
}

#[test]
fn a_legacy_home_pointer_is_upgraded_once_without_changing_the_group() {
    let hub = private();
    let key = AuthKey::parse(KEY).unwrap();
    let group = crate::keys::GroupKey::new();
    let old = hub.link();
    old.join(&key.home(), RoomKind::Group);
    let pointer = format!(r#"{{"v":1,"key":"{}"}}"#, group.text());
    old.swap_copy(&key.home(), key.home_secret(), crate::room::Replaces::Nothing, key.home_seal().seal(crate::keys::Sealed::Home, pointer.as_bytes()));
    old.leave(&key.home());
    let phone = device(&hub, vec![]);
    give(&phone, KEY, "Phone");
    settle(&[&phone]);
    assert_eq!(group_room(&phone), group.room());
    let upgraded = hub.copy(&key.home()).unwrap();
    let plain = key.home_seal().open(crate::keys::Sealed::Home, &upgraded).unwrap();
    assert_eq!(crate::packed::decode::<(u32, String)>(&plain), Some((1, group.text())));
    let desk = device(&hub, vec![]);
    give(&desk, KEY, "Desktop");
    settle(&[&phone, &desk]);
    assert_eq!(group_room(&desk), group.room());
    assert_eq!(hub.copy(&key.home()), Some(upgraded));
}

#[test]
fn what_only_a_newer_nori_reads_is_said_once_and_asked_for_seldom() {
    let hub = private();
    let key = AuthKey::parse(KEY).unwrap();
    let newer = hub.link();
    newer.join(&key.home(), RoomKind::Group);
    newer.swap_copy(&key.home(), key.home_secret(), crate::room::Replaces::Nothing, key.home_seal().seal(crate::keys::Sealed::Home, br#"{"v":2,"key":"elsewhere"}"#));
    let pixel = device(&hub, vec![navidrome("a", "https://music.example")]);
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel]);
    for _ in 0..3 {
        pixel.tasks.pass(Duration::from_secs(60 * 60 + 1));
        settle(&[&pixel]);
    }
    assert_eq!(*pixel.told.events.lock().unwrap(), [SyncEvent::UpdateThis]);
    assert_eq!((pixel.paired(), pixel.net.opened.load(Ordering::Relaxed)), (false, 4));
}

#[test]
fn a_server_and_its_key_are_typed_together() {
    let hub = private();
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let typed = |address: &str, key: &str| {
        let t = pixel.syncing.use_own_server(address.into(), key.into(), "Pixel".into());
        (t.address, t.key)
    };
    assert_eq!(typed("", KEY), (false, true), "a server with no address is none");
    assert_eq!((typed("my server", KEY), pixel.syncing.server_in_use().own), ((false, true), None));
    assert_eq!(typed("mine.example", "34567"), (true, false), "a key cut short stays to be corrected");
    assert_eq!((pixel.syncing.server_in_use().own.as_deref(), pixel.syncing.auth_key().as_str()), (Some(MINE), ""));
    assert_eq!((typed(MINE, KEY), pixel.syncing.auth_key().as_str()), ((true, true), KEY));
    assert!(pixel.syncing.use_server(String::new()));
    assert_eq!((typed(MINE, ""), pixel.syncing.auth_key().as_str()), ((true, true), KEY), "back on it, its key is still held");
    assert_eq!((typed(MINE, ""), pixel.syncing.auth_key().as_str()), ((true, true), ""), "emptied, it is let go");
}

#[test]
fn an_idle_computer_renews_the_home_room_without_reconnecting() {
    let hub = private();
    let mac = device(&hub, vec![]);
    give(&mac, KEY, "MacBook");
    settle(&[&mac]);
    let opened = || mac.net.opened.load(Ordering::Relaxed);
    assert_eq!(opened(), 2);
    for visits in [1, 2] {
        // Age the home visit without skipping replies to the regular pings.
        mac.syncing.inner().running.as_mut().unwrap().unix_offset += (8 * DAY).as_micros() as i64;
        mac.tasks.pass(51 * S);
        settle(&[&mac]);
        assert_eq!(opened(), 2 + visits);
        assert_eq!(mac.net.open_sockets(), 1);
    }
}

#[test]
fn the_key_field_follows_the_group_even_with_another_server_for_codes() {
    let (other, mine) = (Hub::new(NOW), private());
    let pixel = device(&mine, vec![]);
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel]);
    let mac = Device::new(&other, Reach::Computer, vec![]);
    mac.net.elsewhere("mine.example", &mine);
    pixel.net.elsewhere("other.example", &other);
    use_server(&mac, "https://other.example");
    pair(&pixel, &mac);
    assert_eq!(mac.syncing.server_in_use(), ServerInUse { own: Some(MINE.into()), fixed: true });
    assert_eq!(mac.syncing.auth_key(), KEY);
    give(&mac, "", "MacBook");
    settle(&[&pixel, &mac]);
    assert!(auth::key(&mac.settings, MINE).is_none());
    give(&mac, KEY, "MacBook");
    settle(&[&pixel, &mac]);
    assert_eq!(mac.syncing.auth_key(), KEY);
    assert_eq!(mac.syncing.state(), SyncState::Connected);
    assert!(auth::key(&mac.settings, "https://other.example").is_none());
    assert!(mac.syncing.use_own_server(MINE.into(), String::new(), "MacBook".into()).key);
    assert_eq!(mac.syncing.auth_key(), "");
    assert_eq!(mac.syncing.pairing_server(), "https://other.example");
}

#[test]
fn a_delayed_cleanup_preserves_a_private_copy_another_device_has_joined() {
    let (mine, other) = (private(), Hub::new(NOW));
    let pixel = device(&mine, vec![navidrome("a", "https://music.example")]);
    pixel.net.elsewhere("other.example", &other);
    give(&pixel, KEY, "Pixel");
    settle(&[&pixel]);
    let room = group_room(&pixel);
    mine.wall(true);
    assert!(pixel.syncing.use_server("https://other.example".into()));
    settle(&[&pixel]);
    pixel.syncing.shutdown();
    pixel.settings.writer.flush();
    mine.wall(false);
    let mac = device(&mine, vec![]);
    give(&mac, KEY, "MacBook");
    settle(&[&mac]);
    assert_eq!(group_room(&mac), room);
    assert_eq!(mac.names(), ["Home"]);
    mac.syncing.shutdown();
    let joined = mine.copy(&room).unwrap();
    pixel.syncing.settings_changed();
    settle(&[&pixel]);
    assert_eq!(mine.copy(&room), Some(joined));
    assert!(parting::load(&pixel.settings).is_empty());
}
