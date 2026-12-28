//! A device that left its group while others were away, or it was: they learn it when they are back.

use super::*;

const KEY: &str = "34567-89ABC-DEFGH-JKMNP-QRSTH";
const MINE: &str = "https://mine.example";
const MIN: Duration = Duration::from_secs(60);

/// "Pixel" and "MacBook" in one group, with a kept copy or without.
fn two(hub: &Hub, copy: bool) -> (Device, Device) {
    let pixel = Device::new(hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    if !copy {
        pixel.syncing.keep_copy(false);
        settle(&[&pixel, &mac]);
        assert!(!mac.syncing.keeps_copy());
    }
    (pixel, mac)
}

fn left(d: &Device, name: &str) -> usize {
    d.told.events.lock().unwrap().iter().filter(|e| **e == SyncEvent::DeviceLeft { name: name.into() }).count()
}

fn away(d: &Device, all: &[&Device]) {
    d.set_sync(false);
    settle(all);
}

fn back(d: &Device, all: &[&Device]) {
    d.set_sync(true);
    settle(all);
}

/// `d`'s clock passes `minutes`, everyone answering in between.
fn pass(d: &Device, all: &[&Device], minutes: u32) {
    for _ in 0..minutes {
        d.tasks.pass(MIN);
        settle(all);
    }
}

/// `old` lets `new` into its group; `new` was in one before, so its names are not the usual ones.
fn let_in(old: &Device, new: &Device) {
    new.syncing.pair_show("MacBook".into());
    settle(&[old, new]);
    let PairingView::Code { link, .. } = new.syncing.pairing() else { panic!("a code: {:?}", new.syncing.pairing()) };
    assert_eq!(old.syncing.pair_take(link, Came::Camera, "Pixel".into()), None);
    settle(&[old, new]);
    old.syncing.pair_confirm(true);
    new.syncing.pair_join();
    settle(&[old, new]);
    old.tasks.pass(S);
    settle(&[old, new]);
    assert_eq!(new.syncing.pairing(), PairingView::Paired);
}

fn told_all(d: &Device) -> bool {
    parting::load(&d.settings).is_empty() && d.syncing.inner().running.as_ref().is_none_or(|r| r.leaving.is_empty())
}

#[test]
fn devices_that_were_away_hear_of_it_with_the_copy_on_or_off() {
    for copy in [true, false] {
        let hub = Hub::new(NOW);
        let (pixel, mac) = two(&hub, copy);
        let ipad = Device::new(&hub, Reach::Computer, vec![]);
        pixel.told.events.lock().unwrap().clear();
        pair(&pixel, &ipad);
        settle(&[&pixel, &mac, &ipad]);
        away(&mac, &[&pixel, &mac, &ipad]);
        away(&ipad, &[&pixel, &mac, &ipad]);
        pixel.syncing.reset();
        settle(&[&pixel, &mac, &ipad]);
        assert!(told_all(&pixel) && pixel.net.open_sockets() == 1, "copy {copy}");
        for d in [&mac, &ipad] {
            back(d, &[&pixel, &mac, &ipad]);
            assert_eq!((d.syncing.devices().len(), left(d, "Pixel")), (1, 1), "copy {copy}");
            assert_eq!((d.names(), d.net.open_sockets()), (vec!["Home".to_string()], 1), "the profiles stay");
        }
        for d in [&mac, &ipad] {
            away(d, &[&pixel, &mac, &ipad]);
            back(d, &[&pixel, &mac, &ipad]);
            assert_eq!(left(d, "Pixel"), 1, "told once");
        }
    }
}

/// The server refuses while the device leaves, and the app closes; the other device stays connected.
#[test]
fn a_device_that_left_out_of_reach_tells_the_group_after_a_restart() {
    for copy in [true, false] {
        let hub = Hub::new(NOW);
        let (pixel, mac) = two(&hub, copy);
        hub.wall(true);
        pixel.syncing.reset();
        settle(&[&pixel, &mac]);
        assert_eq!((mac.syncing.devices().len(), told_all(&pixel)), (1, false), "nothing said so yet");
        pixel.syncing.shutdown();
        hub.wall(false);
        pixel.settings.writer.flush();
        pixel.syncing.settings_changed();
        settle(&[&pixel, &mac]);
        assert_eq!((mac.syncing.devices().len(), left(&mac, "Pixel"), told_all(&pixel)), (0, 1, true), "copy {copy}");
    }
}

#[test]
fn a_device_that_lets_go_of_its_auth_key_still_tells_the_private_server() {
    for copy in [true, false] {
        let hub = Hub::new(NOW);
        hub.private(KEY);
        let make = |name: &str, servers| {
            let d = Device::new(&hub, Reach::Computer, servers);
            d.settings.put(StoredPrefs { sync_server: Some(MINE.into()), ..d.settings.current().unwrap() });
            d.syncing.settings_changed();
            assert!(d.syncing.set_auth_key(KEY.into(), name.into()));
            settle(&[&d]);
            d
        };
        let pixel = make("Pixel", vec![navidrome("a", "https://music.example")]);
        let mac = make("MacBook", vec![]);
        settle(&[&pixel, &mac]);
        if !copy {
            pixel.syncing.keep_copy(false);
            settle(&[&pixel, &mac]);
        }
        away(&mac, &[&pixel, &mac]);
        // Out of reach at first: the key is long gone when it tells.
        hub.wall(true);
        pixel.syncing.reset();
        settle(&[&pixel, &mac]);
        assert!(!pixel.paired() && pixel.syncing.auth_key().is_empty() && !told_all(&pixel));
        assert_eq!(pixel.syncing.state(), SyncState::Idle);
        hub.wall(false);
        pass(&pixel, &[&pixel, &mac], 12);
        assert!(told_all(&pixel) && pixel.net.open_sockets() == 0, "and then nothing runs");
        assert!(pixel.syncing.inner().running.is_none() && !pixel.paired());
        back(&mac, &[&pixel, &mac]);
        assert_eq!((mac.syncing.devices().len(), left(&mac, "Pixel")), (0, 1), "copy {copy}");
    }
}

#[test]
fn a_device_that_joins_a_group_on_another_server_tells_the_one_it_left() {
    for copy in [true, false] {
        let (hub, other) = (Hub::new(NOW), Hub::new(NOW));
        let (pixel, mac) = two(&hub, copy);
        let desk = Device::new(&hub, Reach::Computer, vec![]);
        for d in [&pixel, &desk] {
            d.net.elsewhere("mine.example", &other);
        }
        for d in [&pixel, &desk] {
            assert!(d.syncing.use_server(MINE.into()));
        }
        // The destination must already have a group. An unpaired desk joins the Pixel.
        let partner = Device::new(&other, Reach::Computer, vec![]);
        partner.syncing.use_server(MINE.into());
        pair(&desk, &partner);
        partner.syncing.reset();
        settle(&[&desk, &partner]);
        away(&mac, &[&pixel, &mac]);
        hub.wall(true);
        let_in(&desk, &pixel);
        assert_eq!(pixel.syncing.server_in_use().own.as_deref(), Some(MINE));
        hub.wall(false);
        pass(&pixel, &[&pixel, &mac, &desk], 12);
        assert!(told_all(&pixel) && pixel.net.open_sockets() == 1);
        back(&mac, &[&pixel, &mac, &desk]);
        assert_eq!((mac.syncing.devices().len(), left(&mac, "Pixel")), (0, 1), "copy {copy}");
        assert_eq!(pixel.syncing.devices().len(), 1, "it is in its new group");
    }
}

#[test]
fn a_device_back_in_the_group_before_it_told_is_there_under_its_new_id_only() {
    let hub = Hub::new(NOW);
    let (pixel, mac) = two(&hub, true);
    hub.wall(true);
    pixel.syncing.reset();
    settle(&[&pixel, &mac]);
    hub.wall(false);
    let_in(&mac, &pixel);
    pass(&pixel, &[&pixel, &mac], 12);
    assert!(told_all(&pixel));
    for d in [&pixel, &mac] {
        let others = d.syncing.devices();
        assert!(others.len() == 1 && others[0].online);
    }
}

/// The group got a new key while the device was away. It leaves, and is let in again under a new id before
/// it reached the server at all.
#[test]
fn a_new_key_and_a_new_pairing_do_not_leave_the_old_entry_behind() {
    let hub = Hub::new(NOW);
    let (pixel, mac) = two(&hub, true);
    let ipad = Device::new(&hub, Reach::Computer, vec![]);
    pixel.told.events.lock().unwrap().clear();
    pair(&pixel, &ipad);
    let all = [&pixel, &mac, &ipad];
    settle(&all);
    let old = |name: &str| mac.syncing.devices().into_iter().find(|d| d.name == name).unwrap().device;
    let pixels = old("Pixel");
    away(&pixel, &all);
    let lost = mac.syncing.devices().into_iter().find(|d| d.device != pixels).unwrap().device;
    assert!(mac.syncing.remove_device(lost));
    settle(&all);
    hub.wall(true);
    back(&pixel, &all);
    pixel.syncing.reset();
    settle(&all);
    hub.wall(false);
    let_in(&mac, &pixel);
    pass(&pixel, &all, 12);
    assert!(told_all(&pixel));
    let others = mac.syncing.devices();
    assert!(others.len() == 1 && others[0].online && others[0].device != pixels, "{others:?}");
    assert_eq!(pixel.syncing.devices().len(), 1);
}

/// A group whose first copy never went up, or whose copy ran out.
#[test]
fn a_group_whose_copy_is_missing_hears_of_it_and_saves_it_in_the_next_one() {
    let hub = Hub::new(NOW);
    let (pixel, mac) = two(&hub, true);
    let ipad = Device::new(&hub, Reach::Computer, vec![]);
    pixel.told.events.lock().unwrap().clear();
    pair(&pixel, &ipad);
    let all = [&pixel, &mac, &ipad];
    settle(&all);
    away(&mac, &all);
    away(&ipad, &all);
    hub.forget_copies();
    pixel.syncing.reset();
    settle(&all);
    assert!(told_all(&pixel));
    for d in [&mac, &ipad] {
        back(d, &all);
        assert_eq!((d.syncing.devices().len(), left(d, "Pixel")), (1, 1));
        away(d, &all);
    }
    let kept = crate::group::Kept::load(&mac.settings).unwrap().group;
    let copied = crate::session::read_copy(&kept.key, &hub.copy(&kept.key.room()).unwrap(), NOW).unwrap();
    assert_eq!((copied.departed.len(), copied.seen.len()), (1, 2));
}

#[test]
fn a_server_gone_for_good_is_tried_ever_less_and_then_no_more() {
    let hub = Hub::new(NOW);
    let (pixel, mac) = two(&hub, true);
    hub.wall(true);
    pixel.syncing.reset();
    settle(&[&pixel, &mac]);
    pixel.set_sync(false);
    pixel.set_sync(true);
    settle(&[&pixel, &mac]);
    let tried = || pixel.syncing.inner().running.as_ref().map_or(0, |r| r.leaving.iter().map(|l| l.failures).sum::<u32>());
    pass(&pixel, &[&pixel, &mac], 24 * 60);
    assert!((4..=9).contains(&tried()), "{} tries in a day", tried());
    let mut old = parting::load(&pixel.settings);
    assert_eq!(old.len(), 1);
    parting::drop_old(&pixel.settings, nori_time::unix_ms() + 57 * 24 * 60 * 60 * 1000);
    old.clear();
    assert_eq!(parting::load(&pixel.settings), old);
}

#[test]
fn a_phone_in_the_background_waits_with_it_until_it_is_opened() {
    let hub = Hub::new(NOW);
    let phone = Device::new(&hub, Reach::Phone, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    phone.syncing.foreground(true);
    pair(&phone, &mac);
    let all = [&phone, &mac];
    away(&mac, &all);
    // Wake at midnight UTC so the new group's daily-limit retry is a full day away.
    phone.syncing.foreground(false);
    let now = Syncing::unix_ms(&phone.syncing.inner(), phone.tasks.now_us());
    let day = 24 * 60 * 60 * 1000;
    phone.tasks.pass(Duration::from_millis((day - now % day) as u64));
    phone.syncing.foreground(true);
    settle(&all);
    hub.wall(true);
    phone.syncing.reset();
    settle(&all);
    phone.syncing.playing(true);
    phone.syncing.foreground(false);
    pass(&phone, &all, 20);
    // Its own group waits out the server's day; telling the one it left would come within minutes.
    assert!(phone.tasks.waits().iter().all(|w| *w > 60 * MIN), "nor while it plays with the screen off: {:?}", phone.tasks.waits());
    phone.syncing.playing(false);
    pass(&phone, &all, 20);
    let opened = phone.net.opened.load(Ordering::Relaxed);
    assert!(phone.tasks.waits().is_empty(), "no timer wakes it: {:?}", phone.tasks.waits());
    hub.wall(false);
    pass(&phone, &all, 60);
    assert_eq!(phone.net.opened.load(Ordering::Relaxed), opened);
    phone.syncing.foreground(true);
    settle(&all);
    assert!(told_all(&phone));
    back(&mac, &all);
    assert!(mac.syncing.devices().is_empty());
}

#[test]
fn the_note_is_read_only_without_a_copy_and_with_a_device_missing() {
    for copy in [true, false] {
        let hub = Hub::new(NOW);
        let (pixel, mac) = two(&hub, copy);
        let opens = || {
            let before = mac.net.opened.load(Ordering::Relaxed);
            away(&mac, &[&pixel, &mac]);
            back(&mac, &[&pixel, &mac]);
            mac.net.opened.load(Ordering::Relaxed) - before
        };
        assert_eq!(opens(), 1, "everyone is there");
        away(&pixel, &[&pixel, &mac]);
        assert_eq!((opens(), mac.net.open_sockets()), (if copy { 1 } else { 2 }, 1));
        assert_eq!(mac.syncing.devices().len(), 1, "away, not gone");
    }
}

/// As many devices are in the room as this one knows, but one of them joined while it was away.
#[test]
fn a_new_device_in_the_room_does_not_hide_one_that_left() {
    let hub = Hub::new(NOW);
    let (pixel, mac) = two(&hub, false);
    let ipad = Device::new(&hub, Reach::Computer, vec![]);
    let all = [&pixel, &mac, &ipad];
    away(&mac, &all);
    pixel.told.events.lock().unwrap().clear();
    pair(&pixel, &ipad);
    away(&ipad, &all);
    pixel.syncing.reset();
    settle(&all);
    // Both at once: neither has read the note when they meet.
    ipad.set_sync(true);
    mac.set_sync(true);
    settle(&all);
    for d in [&mac, &ipad] {
        assert_eq!((d.syncing.devices().len(), left(d, "Pixel")), (1, 1), "{:?}", d.syncing.devices());
    }
}

/// The copy that said so is turned off, or saved anew by a device that has not read the note.
#[test]
fn a_departure_outlives_the_copy_that_recorded_it() {
    for renewed in [false, true] {
        let hub = Hub::new(NOW);
        let (pixel, mac) = two(&hub, true);
        let ipad = Device::new(&hub, Reach::Computer, vec![]);
        pixel.told.events.lock().unwrap().clear();
        pair(&pixel, &ipad);
        let all = [&pixel, &mac, &ipad];
        settle(&all);
        let group = crate::group::Kept::load(&mac.settings).unwrap().group;
        let old_copy = hub.copy(&group.key.room()).unwrap();
        away(&ipad, &all);
        if renewed {
            away(&mac, &all);
        }
        pixel.syncing.reset();
        settle(&all);
        if renewed {
            // As an older nori saves it, which knows of no note.
            let mut copy: serde_json::Value = serde_json::from_slice(&group.key.open(crate::keys::Sealed::Copy, &old_copy).unwrap()).unwrap();
            copy.as_object_mut().unwrap().remove("noted");
            hub.forget_copy(&group.key.room());
            let link = hub.link();
            link.join(&group.key.room(), RoomKind::Group);
            link.swap_copy(&group.key.room(), group.key.copy_secret(), crate::room::Replaces::Nothing, group.key.seal(crate::keys::Sealed::Copy, &serde_json::to_vec(&copy).unwrap()));
            link.drop_connection();
        } else {
            mac.syncing.keep_copy(false);
            settle(&all);
            away(&mac, &all);
        }
        back(&ipad, &all);
        assert_eq!((ipad.syncing.devices().len(), left(&ipad, "Pixel")), (1, 1), "renewed {renewed}");
    }
}

/// nori ended after storing that it left, before it stored that it did.
#[test]
fn a_device_still_in_its_group_never_says_it_left() {
    let hub = Hub::new(NOW);
    let (pixel, mac) = two(&hub, true);
    let group = crate::group::Kept::load(&pixel.settings).unwrap().group;
    away(&pixel, &[&pixel, &mac]);
    parting::remember(&pixel.settings, Parting::new(&group, None, nori_time::unix_ms()));
    back(&pixel, &[&pixel, &mac]);
    assert!(told_all(&pixel));
    assert!(mac.syncing.devices()[0].online && left(&mac, "Pixel") == 0);
}

#[test]
fn sync_turned_on_during_a_jam_takes_up_what_is_left_to_say() {
    struct Jam;
    impl JamRoom for Jam {
        fn heard(&self, _: JamHeard) {}
    }
    let hub = Hub::new(NOW);
    let (pixel, mac) = two(&hub, true);
    let all = [&pixel, &mac];
    away(&mac, &all);
    hub.wall(true);
    pixel.syncing.reset();
    settle(&all);
    away(&pixel, &all);
    hub.wall(false);
    pixel.syncing.jam_open(crate::NORI_SERVER.into(), RoomName::random(), false, Arc::new(Jam));
    settle(&all);
    assert!(!parting::load(&pixel.settings).is_empty(), "sync is off");
    back(&pixel, &all);
    assert!(told_all(&pixel));
    back(&mac, &all);
    assert!(mac.syncing.devices().is_empty());
}

#[test]
fn a_device_that_left_the_same_group_twice_out_of_reach_tells_of_both() {
    for copy in [true, false] {
        let hub = Hub::new(NOW);
        let (pixel, mac) = two(&hub, copy);
        let ipad = Device::new(&hub, Reach::Computer, vec![]);
        pixel.told.events.lock().unwrap().clear();
        pair(&pixel, &ipad);
        let all = [&pixel, &mac, &ipad];
        settle(&all);
        away(&ipad, &all);
        hub.wall(true);
        pixel.syncing.reset();
        settle(&all);
        hub.wall(false);
        let_in(&mac, &pixel);
        hub.wall(true);
        pixel.syncing.reset();
        settle(&all);
        hub.wall(false);
        assert_eq!(parting::load(&pixel.settings).len(), 2);
        pass(&pixel, &all, 12);
        assert!(told_all(&pixel));
        away(&mac, &all);
        back(&ipad, &all);
        assert_eq!(ipad.syncing.devices().len(), 1, "copy {copy}: {:?}", ipad.syncing.devices());
        back(&mac, &all);
        assert_eq!(mac.syncing.devices().len(), 1);
    }
}

/// Turned on again out of reach, the copy settles: no device takes back what another saved in it.
#[test]
fn a_copy_turned_on_again_is_saved_with_the_note_read_and_then_left_alone() {
    let hub = Hub::new(NOW);
    let (pixel, mac) = two(&hub, false);
    let all = [&pixel, &mac];
    mac.syncing.keep_copy(true);
    settle(&all);
    let group = crate::group::Kept::load(&mac.settings).unwrap().group;
    let copy = || hub.copy(&group.key.room()).unwrap();
    for d in [&mac, &pixel, &mac, &pixel] {
        away(d, &all);
        back(d, &all);
    }
    let plain: serde_json::Value = serde_json::from_slice(&group.key.open(crate::keys::Sealed::Copy, &copy()).unwrap()).unwrap();
    assert_eq!(plain["noted"], true);
    let settled = copy();
    for d in [&mac, &pixel] {
        away(d, &all);
        back(d, &all);
    }
    assert_eq!(copy(), settled, "not saved again");
}

#[test]
fn moving_alone_retries_removing_the_old_servers_copy_after_restart() {
    let (hub, other) = (Hub::new(NOW), Hub::new(NOW));
    let (pixel, mac) = two(&hub, true);
    pixel.syncing.reset();
    settle(&[&pixel, &mac]);
    let old = home::group_room(&pixel);
    assert!(hub.copy(&old).is_some());
    pixel.net.elsewhere("other.example", &other);
    hub.wall(true);
    assert!(pixel.syncing.use_server("https://other.example".into()));
    settle(&[&pixel]);
    let new = home::group_room(&pixel);
    assert!(other.copy(&new).is_some());
    pixel.syncing.shutdown();
    pixel.settings.writer.flush();
    hub.wall(false);
    pixel.syncing.settings_changed();
    settle(&[&pixel]);
    assert!(hub.copy(&old).is_none());
    assert!(other.copy(&new).is_some() && told_all(&pixel));
}
