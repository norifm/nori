use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;

use nori_remote::wire::DeviceKind;
use nori_settings::settings::ProfileIcon;
use nori_tasks::Native;
use nori_testdir::TempDir;

use super::*;
use crate::hub::{Hub, HubSockets as Net};
use crate::profile::tests::{navidrome, phone};

mod home;
mod leaving;

const S: Duration = Duration::from_secs(1);
const NOW: i64 = 1_700_000_000_000;
/// How far a device's executor clock is ahead of the device's own.
const EXECUTOR_AHEAD_US: i64 = 1_000 * 3_600_000_000;

/// What the client heard from sync.
#[derive(Default)]
struct Told {
    on_here: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    synced: Mutex<Vec<ProfilesSynced>>,
    events: Mutex<Vec<SyncEvent>>,
    /// `changed` calls since last read.
    changed: AtomicUsize,
    /// Rung on every `changed`, for tests whose answers come from other threads.
    bell: (Mutex<()>, std::sync::Condvar),
    /// What the device is, when it is not a phone.
    kind: Mutex<DeviceKind>,
}

impl Told {
    /// Waits until `what` holds, checked again whenever sync says something changed.
    fn wait_for(&self, what: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + nori_testdir::STUCK;
        let mut rung = self.bell.0.lock().unwrap();
        while !what() {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!left.is_zero(), "it never came");
            rung = self.bell.1.wait_timeout(rung, left).unwrap().0;
        }
    }
}

impl Told {
    /// Waits for the next `changed`, a moment at most: what another thread brought without saying so is
    /// looked at again after it.
    fn wait_a_moment(&self) {
        let rung = self.bell.0.lock().unwrap();
        drop(self.bell.1.wait_timeout(rung, std::time::Duration::from_millis(5)).unwrap());
    }
}

impl SyncClient for Told {
    fn here(&self) -> Here {
        let on_here = self.on_here.lock().unwrap().take();
        if let Some(f) = on_here { f(); }
        Here { kind: *self.kind.lock().unwrap(), ..phone() }
    }
    fn profiles(&self, synced: ProfilesSynced) {
        self.synced.lock().unwrap().push(synced);
    }
    fn event(&self, event: SyncEvent) {
        self.events.lock().unwrap().push(event);
    }
    fn changed(&self) {
        self.changed.fetch_add(1, Ordering::Relaxed);
        let _rung = self.bell.0.lock().unwrap();
        self.bell.1.notify_all();
    }
}

/// A device: its settings, its sync, its own executor and clock, and its sockets.
struct Device {
    syncing: Arc<Syncing>,
    settings: Arc<Settings>,
    tasks: Arc<Native>,
    net: Arc<Net>,
    told: Arc<Told>,
    /// Executors sync made.
    made: Arc<AtomicUsize>,
    _dir: TempDir,
}

impl Device {
    fn new(hub: &Hub, reach: Reach, servers: Vec<SavedServer>) -> Device {
        let dir = TempDir::new("syncing");
        let settings = Settings::new();
        settings.open(&dir.join("nori.db").display().to_string()).unwrap();
        let active_server_id = servers.first().map(|s| s.id.clone()).unwrap_or_default();
        settings.put(StoredPrefs { servers, active_server_id, ..settings.current().unwrap() });
        // An executor's clock of its own, far from the device's: sync reads only the executor's.
        let tasks = Arc::new(Native::simulated("syncing-test", nori_time::device_us() + EXECUTOR_AHEAD_US).unwrap());
        let (net, told, made) = (Net::new(hub, None), Arc::new(Told::default()), Arc::new(AtomicUsize::new(0)));
        let (executor, counted) = (tasks.clone(), made.clone());
        let syncing = Syncing::new(settings.clone(), net.clone(), told.clone(), reach, Box::new(move || {
            counted.fetch_add(1, Ordering::Relaxed);
            executor.clone() as Arc<dyn Tasks>
        }));
        Device { syncing, settings, tasks, net, told, made, _dir: dir }
    }

    fn favorite(&self, server: &str, id: &str) {
        let song = nori_model::Song { id: id.into(), ..Default::default() };
        self.settings.app_db().unwrap().lock().execute(
            "INSERT INTO favorites_here(server, kind, id, packed, sealed_ms) VALUES(?1, 2, ?2, ?3, 0)",
            (server, id, nori_pack::to_vec_named(&song).unwrap()),
        ).unwrap();
    }

    fn names(&self) -> Vec<String> {
        self.settings.current().unwrap().servers.iter().map(|s| s.name.clone()).collect()
    }

    fn rename(&self, name: &str) {
        let mut prefs = self.settings.current().unwrap();
        prefs.servers[0].name = name.into();
        self.settings.put(prefs);
    }

    /// Hold the writer until the test releases it. A timeout makes the release fail.
    fn hold_writes(&self) -> std::sync::mpsc::Sender<()> {
        let (release, wait) = std::sync::mpsc::channel();
        self.settings.writer.run(move || {
            let _ = wait.recv_timeout(nori_testdir::STUCK);
        });
        release
    }

    /// Whether the device's database says it is paired, once the writes sent so far are in it.
    fn paired(&self) -> bool {
        self.settings.writer.flush();
        crate::paired(&self.settings)
    }

    fn set_sync(&self, on: bool) {
        self.settings.put(StoredPrefs { sync: on, ..self.settings.current().unwrap() });
        self.syncing.settings_changed();
    }
}

/// Runs every device until none hears anything more.
fn settle(devices: &[&Device]) {
    for _ in 0..100 {
        devices.iter().for_each(|d| d.tasks.settle());
        if !devices.iter().fold(false, |any, d| d.net.deliver(&d.syncing) | any) {
            return devices.iter().for_each(|d| d.tasks.settle());
        }
    }
    panic!("the devices never went quiet");
}

/// Lets `d`'s clock pass until `what` holds, a second at a time and each only once a timer of `d`'s waits
/// for it: for answers that come on other threads while the clock is the test's. A second passed before
/// such an answer would leave the timer the answer sets waiting for good.
fn pass_until(d: &Device, all: &[&Device], what: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + nori_testdir::STUCK;
    loop {
        settle(all);
        if what() {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "it never came");
        if d.tasks.waits().first().is_some_and(|left| *left <= S) {
            d.tasks.pass(S);
        } else {
            d.told.wait_a_moment();
        }
    }
}

/// Pairs `new` into `old`'s group (making it, keeping a copy, if `old` has none) by the camera.
fn pair(old: &Device, new: &Device) {
    new.syncing.pair_show("MacBook".into());
    settle(&[old, new]);
    let PairingView::Code { link, .. } = new.syncing.pairing() else { panic!("a code: {:?}", new.syncing.pairing()) };
    assert_eq!(old.syncing.pair_take(link, Came::Camera, "Pixel".into()), None);
    settle(&[old, new]);
    if matches!(old.syncing.pairing(), PairingView::Join { .. }) {
        let PairingView::Confirm { confirmation } = new.syncing.pairing() else { panic!("the existing group admits the scanner") };
        assert_eq!(old.syncing.pairing(), PairingView::Join { name: "MacBook".into(), words: confirmation.words });
        old.syncing.pair_join();
        new.syncing.pair_confirm(true);
        settle(&[old, new]);
        assert_eq!((old.syncing.pairing(), new.syncing.pairing()), (PairingView::Paired, PairingView::Sent));
    } else {
        confirm_both(old, new, true);
    }
}

/// Both users say yes, the device with the profiles first, `keep_copy` its answer.
fn confirm_both(old: &Device, new: &Device, keep_copy: bool) {
    let PairingView::Confirm { confirmation } = old.syncing.pairing() else { panic!("something to confirm: {:?}", old.syncing.pairing()) };
    assert_eq!(confirmation.name, "MacBook");
    assert_eq!(new.syncing.pairing(), PairingView::Join { name: "Pixel".into(), words: confirmation.words.clone() }, "the same words on both screens");
    old.syncing.pair_confirm(keep_copy);
    assert_eq!(old.syncing.pairing(), PairingView::Waiting { name: "MacBook".into(), side: PairSide::Take });
    assert!(old.told.events.lock().unwrap().is_empty(), "nothing went yet");
    new.syncing.pair_join();
    assert_eq!(new.syncing.pairing(), PairingView::Waiting { name: "Pixel".into(), side: PairSide::Show });
    settle(&[old, new]);
    old.tasks.pass(S);
    settle(&[old, new]);
    assert_eq!(old.told.events.lock().unwrap().iter().filter(|e| **e == SyncEvent::NewDevice { name: "MacBook".into() }).count(), 1, "told once the key went");
    assert_eq!((old.syncing.pairing(), new.syncing.pairing()), (PairingView::Sent, PairingView::Paired));
}

/// The short code `d` shows beside its QR code.
fn short_code(d: &Device) -> String {
    match d.syncing.pairing() {
        PairingView::Code { short: Some(short), .. } => short,
        other => panic!("a short code: {other:?}"),
    }
}

#[test]
fn two_groups_that_signed_into_the_same_plugin_keep_their_own_logins() {
    use crate::profile::tests::youtube;
    let hub = Hub::new(NOW);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    let stable = Device::new(&hub, Reach::Computer, vec![youtube("stable")]);
    let pc = Device::new(&hub, Reach::Computer, vec![]);
    let nightly = Device::new(&hub, Reach::Computer, vec![youtube("nightly")]);
    let all = [&mac, &stable, &pc, &nightly];
    pair(&stable, &mac);
    pair(&nightly, &pc);
    let ids = all.map(|d| d.settings.current().unwrap().active_server_id);
    for (d, id) in all.iter().zip(&ids) {
        assert_eq!(d.syncing.signed_in(id.clone(), Some("account".into()), Some("Filip".into())), SignInCheck::Accepted);
    }
    settle(&all);
    mac.syncing.pair_show("Mac".into());
    settle(&all);
    let PairingView::Code { link, .. } = mac.syncing.pairing() else { panic!("code") };
    pc.syncing.pair_take(link, Came::Camera, "PC".into());
    settle(&all);
    let PairingView::Merge { words, .. } = pc.syncing.pairing() else { panic!("merge") };
    pc.syncing.pair_merge(words.join(" "));
    mac.syncing.pair_merge(words.join(" "));
    settle(&all);
    for (d, id) in all.iter().zip(&ids) {
        let prefs = d.settings.current().unwrap();
        assert_eq!(prefs.active_server_id, *id);
        assert_eq!(prefs.servers.len(), 1);
        assert_eq!(prefs.servers[0].user, "Filip");
        assert!(!prefs.servers[0].sync_off);
        assert_eq!(d.syncing.devices().len(), 3);
    }
}

#[test]
fn group_handoff_respects_deletions_and_redirects_even_when_one_member_is_away() {
    for edit in ["online deletion", "offline deletion", "manual merge"] {
        let hub = Hub::new(NOW);
        let work = SavedServer { name: "Work".into(), ..navidrome("b", "http://192.168.1.5:4533") };
        let pc = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
        let phone = Device::new(&hub, Reach::Computer, vec![work]);
        let mac = Device::new(&hub, Reach::Computer, vec![]);
        let tablet = Device::new(&hub, Reach::Computer, vec![]);
        let all = [&mac, &tablet, &pc, &phone];
        pair(&pc, &phone);
        pair(&mac, &tablet);
        phone.set_sync(false);
        settle(&all);
        if edit == "manual merge" {
            pc.syncing.merge(pc.syncing.offers().pop().unwrap());
        } else {
            let device = if edit == "online deletion" { &pc } else { &phone };
            device.settings.update(|p| p.servers.retain(|s| s.name != "Work"));
        }
        settle(&all);
        pc.syncing.pair_show("PC".into());
        settle(&all);
        let PairingView::Code { link, .. } = pc.syncing.pairing() else { panic!("code") };
        mac.syncing.pair_take(link, Came::Camera, "Mac".into());
        settle(&all);
        let PairingView::Merge { words, .. } = mac.syncing.pairing() else { panic!("merge") };
        mac.syncing.pair_merge(words.join(" "));
        pc.syncing.pair_merge(words.join(" "));
        settle(&all);
        phone.set_sync(true);
        settle(&all);
        for d in all {
            assert_eq!(d.names(), ["Home"], "{edit}");
            if edit == "manual merge" {
                assert!(!d.settings.current().unwrap().servers[0].alt_url.is_empty());
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Split { Deleted, RedirectDeleted, Hidden, Renamed, OfflineRename, HiddenDisplay }

fn reunite_split(edit: Split, pc_scans: bool) {
    let hub = Hub::new(NOW);
    let mac = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let stable = Device::new(&hub, Reach::Computer, vec![]);
    let pc = Device::new(&hub, Reach::Computer, vec![]);
    let nightly = Device::new(&hub, Reach::Computer, vec![]);
    let all = [&mac, &stable, &pc, &nightly];
    pair(&pc, &mac);
    pc.told.events.lock().unwrap().clear();
    pair(&pc, &stable);
    settle(&all);
    pc.syncing.reset();
    settle(&all);
    pc.told.events.lock().unwrap().clear();
    pair(&pc, &nightly);
    if edit == Split::RedirectDeleted {
        let work = SavedServer { name: "Work".into(), ..navidrome("work", "http://192.168.1.5:4533") };
        pc.settings.update(|p| {
            p.active_server_id = work.id.clone();
            p.servers.push(work);
        });
        settle(&all);
        pc.syncing.merge(MergeOffer { a: "work".into(), b: pc.settings.current().unwrap().servers[0].id.clone() });
        settle(&all);
        assert_eq!(nightly.names(), ["Work"]);
    }
    nightly.settings.put(StoredPrefs { servers: vec![], active_server_id: String::new(), ..nightly.settings.current().unwrap() });
    settle(&all);
    assert!(pc.names().is_empty());
    assert_eq!(mac.names(), ["Home"]);
    stable.set_sync(false);
    settle(&all);
    let tablet = Device::new(&hub, Reach::Computer, vec![]);
    let mut all = all.to_vec();
    if edit == Split::HiddenDisplay {
        pair(&tablet, &mac);
        all.push(&tablet);
        settle(&all);
    }
    if edit == Split::Renamed {
        mac.rename("Renamed");
    } else if edit == Split::OfflineRename {
        stable.rename("Renamed");
    } else if matches!(edit, Split::Hidden | Split::HiddenDisplay) {
        mac.syncing.sync_off("a".into(), false);
        mac.settings.update(|p| p.servers[0].sync_off = true);
        settle(&all);
        mac.syncing.shutdown();
        settle(&all);
        mac.syncing.settings_changed();
        settle(&all);
        if edit == Split::HiddenDisplay {
            tablet.rename("Renamed");
        }
    }
    settle(&all);
    let (reader, display) = if pc_scans { (&pc, &mac) } else { (&mac, &pc) };
    display.syncing.pair_show("Display".into());
    settle(&all);
    let PairingView::Code { link, .. } = display.syncing.pairing() else { panic!("code") };
    reader.syncing.pair_take(link, Came::Camera, "Reader".into());
    settle(&all);
    let PairingView::Merge { words, .. } = reader.syncing.pairing() else { panic!("merge") };
    reader.syncing.pair_merge(words.join(" "));
    display.syncing.pair_merge(words.join(" "));
    settle(&all);
    if edit == Split::Deleted {
        mac.rename("Renamed");
        settle(&all);
    }
    stable.set_sync(true);
    settle(&all);
    for &d in &all {
        let hidden = std::ptr::eq(d, &mac) && matches!(edit, Split::Hidden | Split::HiddenDisplay);
        let expected = if hidden || matches!(edit, Split::Hidden | Split::RedirectDeleted) { "Home" } else { "Renamed" };
        assert_eq!(d.names(), [expected], "PC scanned: {pc_scans}");
        assert_eq!(d.settings.current().unwrap().servers[0].sync_off, hidden, "only the Mac opted out");
        assert!(!d.told.events.lock().unwrap().iter().any(|e| matches!(e, SyncEvent::Conflict { .. })));
        assert_eq!(d.syncing.devices().iter().filter(|d| d.online).count(), all.len() - 1, "PC scanned: {pc_scans}");
    }
}

#[test]
fn reuniting_a_split_group_preserves_the_surviving_profile_in_either_direction() {
    for pc_scans in [true, false] {
        reunite_split(Split::Deleted, pc_scans);
    }
}

#[test]
fn a_redirect_to_a_deleted_profile_cannot_erase_a_survivor_in_either_group() {
    for pc_scans in [true, false] {
        reunite_split(Split::RedirectDeleted, pc_scans);
    }
}

#[test]
fn the_scanner_protects_a_profile_switched_off_only_here() {
    reunite_split(Split::Hidden, false);
}

#[test]
fn a_late_member_cannot_undo_a_rename_made_before_reuniting() {
    reunite_split(Split::Renamed, true);
}

#[test]
fn an_offline_rename_survives_reuniting_with_a_deleted_copy() {
    reunite_split(Split::OfflineRename, true);
}

#[test]
fn a_hidden_display_does_not_make_other_members_rewrite_their_versions() {
    reunite_split(Split::HiddenDisplay, true);
}

#[test]
fn a_missing_member_key_names_the_device_before_the_merge_can_be_approved() {
    let hub = Hub::new(NOW);
    let pc = Device::new(&hub, Reach::Computer, vec![]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    let tablet = Device::new(&hub, Reach::Computer, vec![]);
    let phone = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pc, &phone);
    pair(&mac, &tablet);
    let all = [&mac, &tablet, &pc, &phone];
    pc.syncing.shutdown();
    settle(&all);
    let mut kept = crate::group::Kept::load(&pc.settings).unwrap();
    kept.group.saw("legacy", "Old phone", Default::default(), nori_time::unix_ms());
    kept.save(&pc.settings);
    pc.syncing.settings_changed();
    settle(&all);
    pc.syncing.pair_show("PC".into());
    settle(&all);
    let PairingView::Code { link, .. } = pc.syncing.pairing() else { panic!("code") };
    mac.syncing.pair_take(link, Came::Camera, "Mac".into());
    settle(&all);
    assert_eq!(pc.syncing.pairing(), PairingView::Refused { reason: PairingRefused::MissingKey { name: "Old phone".into() } });
    assert!(matches!(mac.syncing.pairing(), PairingView::Refused { .. }));
    assert_eq!(mac.syncing.devices().len(), 1);
}

#[test]
fn merging_two_groups_requires_both_approvals_and_includes_offline_members() {
    let hub = Hub::new(NOW);
    let pc = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let nightly = Device::new(&hub, Reach::Computer, vec![]);
    let mac = Device::new(&hub, Reach::Computer, vec![SavedServer { name: "Work".into(), ..navidrome("b", "https://work.example") }]);
    let stable = Device::new(&hub, Reach::Computer, vec![]);
    let all = [&mac, &stable, &pc, &nightly];
    pair(&pc, &nightly);
    pair(&mac, &stable);
    nightly.set_sync(false);
    settle(&all);
    let meet = || {
        pc.syncing.pair_show("PC".into());
        settle(&all);
        let PairingView::Code { link, .. } = pc.syncing.pairing() else { panic!("a code") };
        assert_eq!(mac.syncing.pair_take(link, Came::Camera, "Mac".into()), None);
        settle(&all);
        let PairingView::Merge { words, side: PairSide::Take, .. } = mac.syncing.pairing() else { panic!("merge offer") };
        assert!(matches!(pc.syncing.pairing(), PairingView::Merge { words: w, side: PairSide::Show, .. } if w == words));
        words.join(" ")
    };
    let stale = meet();
    mac.syncing.pair_merge(stale.clone());
    pc.syncing.pair_join();
    pc.syncing.pair_cancel();
    settle(&all);
    assert_eq!(mac.names(), ["Work"]);
    assert_eq!(pc.names(), ["Home"]);
    let words = meet();
    pc.syncing.pair_merge(words.clone());
    mac.syncing.pair_merge(stale);
    mac.syncing.pair_confirm(true);
    settle(&all);
    assert_eq!(mac.syncing.devices().len(), 1);
    assert_eq!(pc.names(), ["Home"]);
    mac.syncing.pair_merge(words);
    settle(&[&mac, &stable]);
    assert_eq!(mac.syncing.pairing(), PairingView::Merging { side: PairSide::Take });
    settle(&all);
    assert_eq!(mac.syncing.pairing(), PairingView::Paired);
    assert_eq!(pc.syncing.pairing(), PairingView::Paired);
    assert_eq!(mac.syncing.devices().len(), 3);
    nightly.set_sync(true);
    settle(&all);
    for d in all {
        assert_eq!(d.syncing.devices().iter().filter(|d| d.online).count(), 3);
        assert_eq!(d.names(), mac.names());
        assert_eq!(d.names().len(), 2);
    }
    nightly.rename("After merge");
    settle(&all);
    assert!(all.iter().all(|d| d.names()[0] == "After merge"));
}

#[test]
fn an_unpaired_scanner_joins_the_group_that_showed_the_code() {
    for came in [Came::Camera, Came::Link, Came::Nearby] {
        let hub = Hub::new(NOW);
        let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
        let mac = Device::new(&hub, Reach::Computer, vec![]);
        let new = Device::new(&hub, Reach::Computer, vec![]);
        pair(&pixel, &mac);
        pixel.told.events.lock().unwrap().clear();
        let all = [&pixel, &mac, &new];
        let mdns = with_mdns(&pixel);
        with_mdns(&new);
        if came == Came::Nearby {
            new.set_sync(false);
        }
        pixel.syncing.pair_show("Pixel".into());
        settle(&all);
        let PairingView::Code { link, .. } = pixel.syncing.pairing() else { panic!("a code") };
        let code = match came {
            Came::Nearby => {
                new.syncing.pair_look(true);
                found(&new, NearbyService::Pairing, &mdns.announced().unwrap());
                new.syncing.nearby()[0].link.clone()
            }
            Came::Link => short_code(&pixel),
            Came::Camera => link,
        };
        assert_eq!(new.syncing.pair_take(code, came, "MacBook".into()), None);
        settle(&all);
        let PairingView::Confirm { confirmation } = pixel.syncing.pairing() else { panic!("the existing group must admit the scanner: {:?}", pixel.syncing.pairing()) };
        assert_eq!((confirmation.leaves, confirmation.asks_keep_copy), (None, false));
        assert_eq!(new.syncing.pairing(), PairingView::Join { name: "Pixel".into(), words: confirmation.words });
        new.syncing.pair_join();
        settle(&all);
        assert!(!new.paired());
        pixel.syncing.pair_confirm(false);
        new.tasks.pass(S);
        settle(&all);
        assert_eq!(new.syncing.pairing(), PairingView::Paired);
        assert_eq!(pixel.syncing.pairing(), PairingView::Sent);
        new.set_sync(true);
        settle(&all);
        assert!(all.iter().all(|d| d.syncing.devices().len() == 2 && d.syncing.keeps_copy()));
        mac.rename("Studio");
        settle(&all);
        assert_eq!(new.names(), ["Studio"]);
    }
}

#[test]
fn a_typed_short_code_pairs_as_a_scanned_one_with_the_same_words() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let tv = Device::new(&hub, Reach::Computer, vec![]);
    tv.syncing.pair_show("MacBook".into());
    settle(&[&pixel, &tv]);
    let short = short_code(&tv);
    assert_eq!(short.len(), 11, "three groups of three: {short}");
    // Typed in lower case with spaces instead of dashes.
    let typed = short.to_lowercase().replace('-', " ");
    assert_eq!(pixel.syncing.pair_take(typed, Came::Link, "Pixel".into()), None);
    settle(&[&pixel, &tv]);
    confirm_both(&pixel, &tv, true);
    assert_eq!(pixel.syncing.devices().iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["MacBook"]);
}

#[test]
fn each_device_is_listed_as_what_it_is_also_while_away() {
    let hub = Hub::new(NOW);
    let of = |kind, servers| {
        let d = Device::new(&hub, Reach::Computer, servers);
        *d.told.kind.lock().unwrap() = kind;
        d
    };
    let pixel = of(DeviceKind::Phone, vec![navidrome("a", "https://music.example")]);
    let mac = of(DeviceKind::Desktop, vec![]);
    let tv = of(DeviceKind::Tv, vec![]);
    let chrome = of(DeviceKind::Browser, vec![]);
    let kinds = |d: &Device| {
        let mut kinds: Vec<_> = d.syncing.devices().iter().map(|d| (format!("{:?}", d.kind), d.online)).collect();
        kinds.sort();
        kinds
    };
    let on = |k: &str| (k.to_string(), true);
    pair(&pixel, &mac);
    assert_eq!((kinds(&pixel), kinds(&mac)), (vec![on("Desktop")], vec![on("Phone")]), "both sides of the pairing");
    mac.syncing.shutdown();
    settle(&[&pixel, &mac]);
    assert_eq!(kinds(&pixel), [("Desktop".to_string(), false)], "away, it is still a computer");
    pixel.told.events.lock().unwrap().clear();
    pair(&pixel, &tv);
    assert_eq!(kinds(&tv), [("Desktop".to_string(), false), on("Phone")], "a new device learns of one that is away");
    pixel.told.events.lock().unwrap().clear();
    pair(&pixel, &chrome);
    assert!(kinds(&pixel).contains(&on("Browser")));
}

#[test]
fn a_wrong_short_code_is_refused_and_the_other_screen_shows_a_new_one() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let tv = Device::new(&hub, Reach::Computer, vec![]);
    tv.syncing.pair_show("TV".into());
    settle(&[&pixel, &tv]);
    let short = short_code(&tv);
    let last = short.chars().last().unwrap();
    let typo = format!("{}{}", &short[..short.len() - 1], if last == '2' { '3' } else { '2' });
    pixel.syncing.pair_take(typo, Came::Link, "Pixel".into());
    settle(&[&pixel, &tv]);
    assert_eq!(pixel.syncing.pairing(), PairingView::Refused { reason: PairingRefused::WrongCode });
    let new = short_code(&tv);
    assert_ne!(new, short, "one guess per code");
    // The new code still pairs.
    pixel.syncing.pair_take(new, Came::Link, "Pixel".into());
    settle(&[&pixel, &tv]);
    assert!(matches!(pixel.syncing.pairing(), PairingView::Confirm { .. }), "{:?}", pixel.syncing.pairing());
}

#[test]
fn a_short_code_nobody_shows_says_which_server_it_looked_on() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    pixel.settings.change(|p| StoredPrefs { sync_server: Some("https://sync.example".into()), ..p.clone() });
    assert_eq!(pixel.syncing.pair_take("K7M-2QX-9HD".into(), Came::Link, "Pixel".into()), None);
    settle(&[&pixel]);
    assert_eq!(pixel.syncing.pairing(), PairingView::Refused { reason: PairingRefused::NoDevice { server: "https://sync.example".into() } });
    assert_eq!(pixel.net.open_sockets(), 0, "nothing left open");
}

#[test]
fn a_short_code_needs_sync_on() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    pixel.set_sync(false);
    pixel.syncing.pair_take("K7M-2QX-9HD".into(), Came::Link, "Pixel".into());
    assert_eq!(pixel.syncing.pairing(), PairingView::Refused { reason: PairingRefused::SyncOff });
}

#[test]
fn the_short_code_goes_once_a_device_took_the_code() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let tv = Device::new(&hub, Reach::Computer, vec![]);
    tv.syncing.pair_show("TV".into());
    settle(&[&pixel, &tv]);
    let short = short_code(&tv);
    let PairingView::Code { link, .. } = tv.syncing.pairing() else { panic!("a code") };
    assert_eq!(tv.net.open_sockets(), 2, "the meeting room and the short code's");
    pixel.syncing.pair_take(link, Came::Camera, "Pixel".into());
    settle(&[&pixel, &tv]);
    assert!(matches!(tv.syncing.pairing(), PairingView::Join { .. }));
    assert_eq!(tv.net.open_sockets(), 1, "only the meeting room");
    let late = Device::new(&hub, Reach::Computer, vec![navidrome("b", "https://music.example")]);
    late.syncing.pair_take(short, Came::Link, "Laptop".into());
    settle(&[&late, &tv]);
    assert!(matches!(late.syncing.pairing(), PairingView::Refused { reason: PairingRefused::NoDevice { .. } }), "{:?}", late.syncing.pairing());
}

/// The connection drops right after the welcome, with the answer to the first question still on its way.
#[test]
fn a_code_taken_as_the_connection_drops_still_comes_to_the_question() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    mac.syncing.pair_show("MacBook".into());
    settle(&[&pixel, &mac]);
    let PairingView::Code { link, .. } = mac.syncing.pairing() else { panic!("a code") };
    pixel.syncing.pair_take(link, Came::Camera, "Pixel".into());
    assert!(pixel.net.deliver(&pixel.syncing), "the welcome");
    pixel.net.drop_all();
    settle(&[&pixel, &mac]);
    assert_eq!(pixel.syncing.pairing(), PairingView::Starting);
    pixel.tasks.pass(5 * S);
    settle(&[&pixel, &mac]);
    confirm_both(&pixel, &mac, true);
}

/// The server still lists a device whose screen shows the code after its own connection died.
#[test]
fn a_code_whose_device_never_answers_ends_soon() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    mac.syncing.pair_show("MacBook".into());
    settle(&[&pixel, &mac]);
    let PairingView::Code { link, .. } = mac.syncing.pairing() else { panic!("a code") };
    mac.net.blackhole(true);
    pixel.syncing.pair_take(link, Came::Camera, "Pixel".into());
    settle(&[&pixel, &mac]);
    assert_eq!(pixel.syncing.pairing(), PairingView::Starting);
    pixel.tasks.pass(20 * S);
    settle(&[&pixel]);
    assert_eq!(pixel.syncing.pairing(), PairingView::Refused { reason: PairingRefused::Gone });
    assert_eq!(pixel.net.open_sockets(), 0, "nothing left open");
}

/// A typed code found its device, which then never answers: the server was fine.
#[test]
fn a_typed_code_whose_device_never_answers_does_not_blame_the_server() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let tv = Device::new(&hub, Reach::Computer, vec![]);
    tv.syncing.pair_show("TV".into());
    settle(&[&pixel, &tv]);
    let short = short_code(&tv);
    tv.net.blackhole(true);
    pixel.syncing.pair_take(short, Came::Link, "Pixel".into());
    settle(&[&pixel, &tv]);
    pixel.tasks.pass(15 * S);
    settle(&[&pixel]);
    assert!(matches!(pixel.syncing.pairing(), PairingView::Refused { reason: PairingRefused::NoDevice { .. } }), "{:?}", pixel.syncing.pairing());
}

#[test]
fn a_code_taken_with_no_server_in_reach_says_so_soon() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    mac.syncing.pair_show("MacBook".into());
    settle(&[&pixel, &mac]);
    let PairingView::Code { link, .. } = mac.syncing.pairing() else { panic!("a code") };
    pixel.syncing.pair_take(link, Came::Camera, "Pixel".into());
    for _ in 0..20 {
        pixel.net.drop_all();
        settle(&[&pixel]);
        pixel.tasks.pass(S);
        pixel.tasks.settle();
    }
    assert_eq!(pixel.syncing.pairing(), PairingView::Refused { reason: PairingRefused::Server { reason: Refusal::Unavailable } });
}

#[test]
fn a_scanner_joining_an_existing_group_does_not_wait_on_a_missing_display() {
    for cancel in [true, false] {
        let hub = Hub::new(NOW);
        let display = Device::new(&hub, Reach::Computer, vec![]);
        let peer = Device::new(&hub, Reach::Computer, vec![]);
        let scanner = Device::new(&hub, Reach::Computer, vec![]);
        pair(&display, &peer);
        display.syncing.pair_show("Display".into());
        settle(&[&display]);
        let PairingView::Code { link, .. } = display.syncing.pairing() else { panic!("code") };
        scanner.syncing.pair_take(link, Came::Camera, "Scanner".into());
        settle(&[&scanner]);
        assert_eq!(scanner.syncing.pairing(), PairingView::Starting);
        if cancel {
            display.syncing.pair_cancel();
        } else {
            scanner.tasks.pass(20 * S);
        }
        settle(&[&scanner]);
        assert_eq!(scanner.syncing.pairing(), PairingView::Refused { reason: PairingRefused::Gone });
    }
}

/// Both users may take their time once they are asked.
#[test]
fn the_question_waits_for_its_users() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    mac.syncing.pair_show("MacBook".into());
    settle(&[&pixel, &mac]);
    let PairingView::Code { link, .. } = mac.syncing.pairing() else { panic!("a code") };
    pixel.syncing.pair_take(link, Came::Camera, "Pixel".into());
    settle(&[&pixel, &mac]);
    for d in [&pixel, &mac] {
        d.tasks.pass(45 * S);
    }
    settle(&[&pixel, &mac]);
    confirm_both(&pixel, &mac, true);
}

/// An edit made alone while the server refuses for a moment still reaches the copy, for a device that
/// comes on once this one is off.
#[test]
fn a_kept_copy_the_server_refused_is_saved_once_it_takes_it_again() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    mac.set_sync(false);
    settle(&[&pixel, &mac]);
    // The connection holds all along: joining again would read the copy anyway.
    let opened = pixel.net.opened.load(Ordering::Relaxed);
    let pass = |secs: u32| for _ in 0..secs / 10 {
        pixel.tasks.pass(10 * S);
        settle(&[&pixel]);
    };
    hub.busy(true);
    pixel.rename("Studio");
    settle(&[&pixel]);
    pass(60);
    let refused = SyncEvent::Refused { reason: Refusal::Limit };
    assert_eq!(pixel.told.events.lock().unwrap().iter().filter(|e| **e == refused).count(), 1, "told once, not on every try");
    assert_eq!(pixel.syncing.state(), SyncState::Connected);
    hub.busy(false);
    pass(120);
    assert_eq!(pixel.net.opened.load(Ordering::Relaxed), opened);
    pixel.set_sync(false);
    settle(&[&pixel]);
    mac.set_sync(true);
    settle(&[&mac]);
    assert_eq!(mac.names(), ["Studio"]);
}

#[test]
fn a_pairing_screen_opens_on_the_side_the_device_can_take() {
    let confirm = PairingView::Confirm { confirmation: crate::pairing::Confirmation { name: "Pixel".into(), profiles: 1, leaves: None, words: Vec::new(), asks_keep_copy: false } };
    let code = PairingView::Code { link: "nori://pair#v=1".into(), short: None };
    let join = PairingView::Join { name: "Pixel".into(), words: Vec::new() };
    let waiting = |side| PairingView::Waiting { name: "Pixel".into(), side };
    for (view, paired, profiles, side) in [
        (PairingView::Idle, false, 2, PairSide::Show),
        (PairingView::Idle, true, 2, PairSide::Take),
        (PairingView::Idle, true, 0, PairSide::Show),
        (confirm, false, 1, PairSide::Take),
        (code, true, 3, PairSide::Show),
        (join, true, 3, PairSide::Show),
        (waiting(PairSide::Show), true, 3, PairSide::Show),
        (waiting(PairSide::Take), false, 0, PairSide::Take),
    ] {
        assert_eq!(pair_side(view.clone(), paired, profiles), side, "{view:?} paired {paired} with {profiles}");
    }
}

#[test]
fn paired_devices_use_the_self_hosted_relay_for_invites_unless_they_chose_another() {
    let hub = Hub::new(NOW);
    let phone = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let browser = Device::new(&hub, Reach::Computer, vec![]);
    let relay = "https://listen.example";
    browser.settings.change(|p| StoredPrefs { sync_server: Some(relay.into()), ..p.clone() });
    pair(&phone, &browser);
    assert_eq!(phone.settings.current().unwrap().sync_server.as_deref(), Some(relay));

    let laptop = Device::new(&hub, Reach::Computer, vec![]);
    phone.told.events.lock().unwrap().clear();
    pair(&phone, &laptop);
    assert_eq!(laptop.settings.current().unwrap().sync_server.as_deref(), Some(relay));

    let other = Device::new(&hub, Reach::Computer, vec![]);
    other.settings.change(|p| StoredPrefs { sync_server: Some("https://other.example".into()), ..p.clone() });
    phone.told.events.lock().unwrap().clear();
    pair(&phone, &other);
    assert_eq!(other.settings.current().unwrap().sync_server.as_deref(), Some("https://other.example"));
}

#[test]
fn two_devices_pair_through_the_server_and_their_profiles_sync_both_ways() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    assert_eq!((pixel.syncing.state(), mac.syncing.state()), (SyncState::Connected, SyncState::Connected));
    assert_eq!(mac.names(), ["Home"]);
    assert_eq!(mac.settings.current().unwrap().active_server().map(|s| s.url.as_str()), Some("https://music.example"), "the first profile to come is the one in use");
    assert_eq!(mac.told.synced.lock().unwrap()[..], [ProfilesSynced { removed: vec![], active: ActiveProfile::Switched }]);
    assert_eq!(pixel.told.events.lock().unwrap()[..], [SyncEvent::NewDevice { name: "MacBook".into() }]);
    assert_eq!(pixel.syncing.devices().iter().map(|d| (d.name.as_str(), d.online)).collect::<Vec<_>>(), [("MacBook", true)]);
    mac.rename("Music");
    settle(&[&pixel, &mac]);
    assert_eq!(pixel.names(), ["Music"], "changed on the Mac, through the settings as a form keeps them");
    assert_eq!(pixel.told.synced.lock().unwrap().last(), Some(&ProfilesSynced { removed: vec![], active: ActiveProfile::Edited }));
    pixel.settings.put(StoredPrefs { servers: vec![], active_server_id: String::new(), ..pixel.settings.current().unwrap() });
    settle(&[&pixel, &mac]);
    let id = |d: &Device| d.told.synced.lock().unwrap().last().cloned();
    assert!(mac.names().is_empty(), "removed on every paired device");
    assert!(matches!(id(&mac), Some(ProfilesSynced { removed, active: ActiveProfile::Switched }) if removed.len() == 1));
}

#[test]
fn profile_order_syncs_both_ways_without_moving_private_profiles_or_switching_playback() {
    use nori_settings::settings::{ProfilePlace, ServerKind};
    let hub = Hub::new(NOW);
    let home = navidrome("home", "https://music.example");
    let group = SavedServer { id: "group".into(), name: "Mix".into(), kind: ServerKind::Group, members: vec![home.id.clone()], ..Default::default() };
    let work = SavedServer { name: "Work".into(), ..navidrome("work", "https://work.example") };
    let desk = Device::new(&hub, Reach::Computer, vec![group, work, home]);
    let phone = Device::new(&hub, Reach::Computer, vec![]);
    let both = [&desk, &phone];
    pair(&desk, &phone);
    assert_eq!(phone.names(), ["Mix", "Work", "Home"]);
    let active = phone.settings.current().unwrap().active_server_id;
    phone.settings.update(|p| p.servers.insert(1, SavedServer { id: "private".into(), name: "Private".into(), sync_off: true, ..Default::default() }));
    settle(&both);
    phone.told.synced.lock().unwrap().clear();
    desk.settings.profile_place("work".into(), ProfilePlace::Alone { before: Some("group".into()) }, vec![]).unwrap().unwrap();
    settle(&both);
    assert_eq!(phone.names(), ["Work", "Private", "Mix", "Home"]);
    assert_eq!(phone.settings.current().unwrap().active_server_id, active);
    assert_eq!(phone.told.synced.lock().unwrap().as_slice(), [ProfilesSynced { active: ActiveProfile::Same, removed: vec![] }]);
    phone.set_sync(false);
    let saved = phone.settings.current().unwrap().servers;
    phone.settings.profile_place(saved[2].id.clone(), ProfilePlace::Alone { before: Some(saved[0].id.clone()) }, vec![]).unwrap().unwrap();
    desk.rename("Office");
    settle(&both);
    phone.set_sync(true);
    settle(&both);
    assert_eq!(desk.names(), ["Mix", "Office", "Home"]);
    assert_eq!(phone.names(), ["Mix", "Office", "Private", "Home"]);
}

#[test]
fn merging_two_addresses_of_the_same_server_keeps_both_local_histories() {
    let hub = Hub::new(NOW);
    let phone = Device::new(&hub, Reach::Computer, vec![navidrome("phone", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![navidrome("mac", "http://192.168.1.5:4533")]);
    let db = mac.settings.app_db().unwrap();
    // No library is open here, so make just the columns the merge needs.
    db.lock().execute_batch("CREATE TABLE plays(server TEXT, song_id TEXT); INSERT INTO plays VALUES('mac', 'older')").unwrap();
    pair(&phone, &mac);
    let offer = mac.syncing.offers().pop().unwrap();
    let imported = mac.settings.current().unwrap().servers[1].id.clone();
    assert_eq!(mac.settings.current().unwrap().active_server_id, "mac");
    mac.settings.update(|p| p.active_server_id = imported.clone());
    db.lock().execute("INSERT INTO plays VALUES(?1, 'newer')", [&imported]).unwrap();
    mac.syncing.merge(offer);
    settle(&[&phone, &mac]);
    let prefs = mac.settings.current().unwrap();
    assert_eq!(prefs.active_server_id, "mac");
    assert_eq!(prefs.servers.len(), 1);
    let plays = db.lock().prepare("SELECT song_id FROM plays WHERE server='mac' ORDER BY song_id").unwrap()
        .query_map([], |r| r.get::<_, String>(0)).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(plays, ["newer", "older"]);
    assert!(!mac.told.synced.lock().unwrap().iter().any(|s| s.removed.iter().any(|id| id == "mac")));
}

#[test]
fn resolving_a_conflict_keeps_edits_to_a_second_profile() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://a.example"), navidrome("b", "https://b.example")]);
    let phone = Device::new(&hub, Reach::Computer, vec![]);
    let both = [&desk, &phone];
    pair(&desk, &phone);
    desk.syncing.keep_copy(false);
    settle(&both);
    for d in both { d.set_sync(false); }
    settle(&both);
    desk.rename("Music");
    phone.rename("Records");
    for d in both { d.set_sync(true); }
    settle(&both);
    assert_eq!(desk.names(), phone.names());
    let other = if desk.names()[0] == "Music" { "Records" } else { "Music" };
    let conflict = desk.told.events.lock().unwrap().iter().find_map(|event| match event {
        SyncEvent::Conflict { id, .. } => Some(id.clone()),
        _ => None,
    }).expect("concurrent edits are set aside");
    let mut editing = Some(desk.settings.clone());
    hub.lose(move |_| {
        if let Some(settings) = editing.take() {
            settings.change(|prefs| {
                let mut next = prefs.clone();
                next.servers[1].name = "Studio".into();
                next
            });
        }
        false
    });
    desk.syncing.use_other(conflict);
    settle(&both);
    assert_eq!(desk.names(), [other, "Studio"]);
    assert_eq!(phone.names(), desk.names());
}

#[test]
fn edits_while_sync_is_off_reach_a_peer_without_a_kept_copy() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let phone = Device::new(&hub, Reach::Computer, vec![]);
    pair(&desk, &phone);
    desk.syncing.keep_copy(false);
    settle(&[&desk, &phone]);
    assert!(!phone.syncing.keeps_copy() && phone.paired());
    phone.set_sync(false);
    settle(&[&desk, &phone]);
    phone.rename("Away");
    settle(&[&desk, &phone]);
    assert_eq!(desk.names(), ["Home"]);
    phone.set_sync(true);
    settle(&[&desk, &phone]);
    assert_eq!(desk.names(), ["Away"]);
}

/// The client asks before it saves an address the group does not have, with sync on or off for now, and
/// the answer decides whether it reaches the other device.
#[test]
fn a_profiles_address_is_asked_about_and_goes_where_the_answer_says() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let phone = Device::new(&hub, Reach::Computer, vec![]);
    let saved = |d: &Device| d.settings.current().unwrap().servers[0].clone();
    let moved = |own_address| SavedServer { url: "http://10.0.0.2:4533".into(), own_address, ..saved(&desk) };
    assert!(!desk.syncing.asks_address(moved(false)), "in no group");
    pair(&desk, &phone);
    for on in [true, false] {
        desk.set_sync(on);
        settle(&[&desk, &phone]);
        desk.settings.writer.flush();
        assert!(desk.syncing.asks_address(moved(false)), "sync on: {on}");
        assert!(!desk.syncing.asks_address(SavedServer { password: "new".into(), ..saved(&desk) }), "sync on: {on}");
    }
    desk.set_sync(true);
    for (own, there) in [(true, "https://music.example"), (false, "http://10.0.0.2:4533")] {
        desk.settings.put(StoredPrefs { servers: vec![moved(own)], ..desk.settings.current().unwrap() });
        settle(&[&desk, &phone]);
        assert_eq!((saved(&desk).url.as_str(), saved(&phone).url.as_str()), ("http://10.0.0.2:4533", there), "this device only: {own}");
    }
}

/// Damaged settings lose the profiles while the group beside them still reads: no other device loses
/// its own for that.
#[test]
fn a_device_that_lost_its_settings_gets_its_profiles_back_and_takes_none_from_the_group() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let phone = Device::new(&hub, Reach::Computer, vec![]);
    pair(&desk, &phone);
    settle(&[&desk, &phone]);
    for added_since in [vec![], vec![navidrome("b", "https://other.example")]] {
        phone.set_sync(false);
        phone.settings.change(|p| StoredPrefs { servers: added_since.clone(), ..p.clone() });
        phone.set_sync(true);
        settle(&[&desk, &phone]);
        let mut expected = vec!["https://music.example"];
        expected.extend(added_since.iter().map(|s| s.url.as_str()));
        for d in [&desk, &phone] {
            let prefs = d.settings.current().unwrap();
            let mut urls: Vec<_> = prefs.servers.iter().map(|s| s.url.as_str()).collect();
            urls.sort_unstable();
            assert_eq!(urls, expected);
        }
    }
}

#[test]
fn a_group_sends_only_what_the_copy_and_connected_peers_need() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let phone = Device::new(&hub, Reach::Phone, vec![]);
    let both = [&desk, &phone];
    let count = |get: fn(&Net) -> &AtomicUsize| both.iter().map(|d| get(&d.net).load(Ordering::Relaxed)).sum::<usize>();
    let frames = || count(|net| &net.sent);
    let probes = || count(|net| &net.pings);
    phone.syncing.foreground(true);
    pair(&desk, &phone);
    let paired = (count(|net| &net.opened), frames());
    for (writer, reader, name, expected) in [(&desk, &phone, "Main", 2), (&desk, &phone, "Desk", 2), (&phone, &desk, "Kitchen", 3)] {
        let before = frames();
        writer.rename(name);
        settle(&both);
        assert_eq!(reader.names(), [name]);
        assert_eq!(frames() - before, expected, "one live change and one save, with a read when the writer changes");
    }
    let before = frames();
    desk.rename("First");
    desk.tasks.settle();
    desk.rename("Second");
    settle(&both);
    assert_eq!(phone.names(), ["Second"]);
    assert_eq!(frames() - before, 4, "two live changes share one read and one save while the reply is pending");
    phone.set_sync(false);
    settle(&both);
    let before = frames();
    desk.rename("Just here");
    settle(&both);
    let copy = frames() - before;
    desk.syncing.keep_copy(false);
    settle(&both);
    let before = (frames(), probes());
    desk.rename("Away");
    settle(&both);
    let alone = (frames() - before.0, probes() - before.1);
    phone.set_sync(true);
    settle(&both);
    assert_eq!(phone.names(), ["Away"]);
    assert!(phone.paired());
    phone.set_sync(false);
    settle(&both);
    let before = frames();
    phone.set_sync(true);
    settle(&both);
    let reconnect = frames() - before;
    let before = (frames(), probes());
    for _ in 0..72 {
        for d in both { d.tasks.pass(50 * S); }
        settle(&both);
    }
    let idle = (frames() - before.0, probes() - before.1);
    println!("pair (opens, frames) {paired:?}, solo edit with copy {copy}, without (frames, probes) {alone:?}, unchanged reconnect {reconnect}, idle hour (frames, probes) {idle:?}");
    assert_eq!((copy, alone, idle.0), (1, (0, 0), 0));
}

#[test]
fn a_device_not_paired_or_with_sync_off_opens_nothing() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Phone, vec![navidrome("a", "https://music.example")]);
    pixel.syncing.foreground(true);
    pixel.syncing.playing(true);
    pixel.syncing.woke();
    pixel.syncing.profiles_changed.store(true, Ordering::Relaxed);
    pixel.rename("Music");
    assert_eq!((pixel.made.load(Ordering::Relaxed), pixel.net.opened.load(Ordering::Relaxed), pixel.syncing.state()), (0, 0, SyncState::Idle), "not paired: no executor, no socket");
    pixel.set_sync(false);
    pixel.syncing.pair_take("nori://pair#v=1".into(), Came::Link, "Pixel".into());
    assert_eq!(pixel.syncing.pairing(), PairingView::Refused { reason: PairingRefused::SyncOff }, "a code by link meets on the server");
    assert_eq!(pixel.made.load(Ordering::Relaxed), 0);
    pixel.syncing.pair_show("Pixel".into());
    assert!(matches!(pixel.syncing.pairing(), PairingView::Code { .. }), "a code for devices nearby");
    assert_eq!(pixel.net.opened.load(Ordering::Relaxed), 0, "and no socket");
    pixel.set_sync(true);
    pixel.syncing.pair_cancel();
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    mac.set_sync(false);
    settle(&[&pixel, &mac]);
    assert_eq!((mac.syncing.state(), mac.net.open_sockets()), (SyncState::Idle, 0), "off closes every connection");
    assert!(mac.tasks.waits().is_empty(), "and leaves no timer");
    assert_eq!(Arc::strong_count(&mac.tasks), 2, "and no task: the executor is the test's and its maker's alone");
    assert!(mac.paired(), "and forgets nothing");
    assert!(!pixel.syncing.devices()[0].online);
    mac.set_sync(true);
    settle(&[&pixel, &mac]);
    assert_eq!((mac.syncing.state(), pixel.syncing.devices()[0].online), (SyncState::Connected, true), "on again, it is back in its group");
}

#[test]
fn a_browser_keeps_a_picture_private_until_its_profile_syncs_again_after_reload() {
    use nori_settings::settings::{profile_with_picture, servers_updated};

    fn edit(tab: &Device, change: impl FnOnce(SavedServer) -> SavedServer) {
        tab.settings.profiles_change(|list| {
            let profile = change(list.servers[0].clone());
            Some(servers_updated(list, profile))
        }).unwrap();
    }

    let hub = Hub::new(NOW);
    let home = profile_with_picture(navidrome("a", "https://music.example"), "old.png".into());
    let mut tab = Device::new(&hub, Reach::Computer, vec![home, navidrome("b", "https://other.example")]);
    let desk = Device::new(&hub, Reach::Computer, vec![]);
    tab.syncing.hand_picture("old.png".into(), b"\x89PNG\r\n\x1a\nold".to_vec());
    pair(&tab, &desk);
    tab.syncing.sync_off("a".into(), false);
    edit(&tab, |p| SavedServer { sync_off: true, ..p });
    let png = b"\x89PNG\r\n\x1a\nnew";
    tab.syncing.hand_picture("new.png".into(), png.to_vec());
    edit(&tab, |p| profile_with_picture(p, "new.png".into()));
    settle(&[&tab, &desk]);
    assert_eq!(desk.settings.current().unwrap().servers[0].own_picture.as_deref(), Some("old.png"));

    // A new worker has the database, but only the browser can read the PNG again.
    tab.syncing.shutdown();
    settle(&[&tab, &desk]);
    tab.settings.writer.flush();
    tab.settings = Settings::new();
    tab.settings.open(&tab._dir.join("nori.db").display().to_string()).unwrap();
    tab.net = Net::new(&hub, None);
    let tasks = tab.tasks.clone();
    tab.syncing = Syncing::new(tab.settings.clone(), tab.net.clone(), tab.told.clone(), Reach::Computer, Box::new(move || tasks.clone()));
    assert_eq!(tab.syncing.pictures_unsent(), ["new.png"]);
    tab.syncing.hand_picture("new.png".into(), png.to_vec());
    settle(&[&tab, &desk]);
    assert_eq!(tab.syncing.synced_picture("new.png".into()), None, "the private picture stays out of the sync book");
    assert_eq!(desk.settings.current().unwrap().servers[0].own_picture.as_deref(), Some("old.png"));
    assert_eq!(desk.settings.pictures().read("new.png"), None);

    edit(&tab, |p| SavedServer { sync_off: false, ..p });
    settle(&[&tab, &desk]);
    edit(&tab, |p| SavedServer { name: "Music".into(), ..p });
    settle(&[&tab, &desk]);
    assert_eq!(desk.names(), ["Music", "Home"]);
    assert_eq!(desk.settings.current().unwrap().servers[0].own_picture.as_deref(), Some("new.png"));
    assert_eq!(desk.settings.pictures().read("new.png").as_deref(), Some(png.as_slice()));
    assert!(tab.syncing.pictures_unsent().is_empty());
}

#[test]
fn the_startup_worker_leaves_one_connection_for_the_player() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mut tab = Device::new(&hub, Reach::Computer, vec![]);
    pair(&desk, &tab);
    let restart = |tab: &mut Device, startup: bool| {
        tab.syncing.shutdown();
        settle(&[&desk, tab]);
        tab.net = Net::new(&hub, None);
        let tasks = tab.tasks.clone();
        let jobs = Box::new(move || tasks.clone() as Arc<dyn Tasks>);
        tab.syncing = if startup {
            Syncing::before_player(tab.settings.clone(), tab.net.clone(), tab.told.clone(), jobs)
        } else {
            Syncing::new(tab.settings.clone(), tab.net.clone(), tab.told.clone(), Reach::Computer, jobs)
        };
        settle(&[&desk, tab]);
    };

    // A cached player takes over while the first worker is reading the page.
    restart(&mut tab, true);
    tab.tasks.pass(Duration::from_millis(500));
    settle(&[&desk, &tab]);
    assert_eq!(tab.net.opened.load(Ordering::Relaxed), 0, "the startup worker opened a throwaway connection");
    assert_eq!(tab.syncing.state(), SyncState::Connecting);
    assert_eq!(tab.syncing.devices().len(), 1);
    restart(&mut tab, false);
    assert_eq!(tab.syncing.state(), SyncState::Connected);
    tab.tasks.pass(2 * S);
    settle(&[&desk, &tab]);
    assert_eq!(tab.net.opened.load(Ordering::Relaxed), 1);

    // Data Saver, a slow download or a worker that never starts must still get profile changes.
    restart(&mut tab, true);
    desk.rename("Music");
    settle(&[&desk, &tab]);
    tab.tasks.pass(S);
    settle(&[&desk, &tab]);
    assert_eq!(tab.syncing.state(), SyncState::Connected);
    assert_eq!(tab.names(), ["Music"]);
    assert_eq!(tab.net.opened.load(Ordering::Relaxed), 1);

    restart(&mut tab, true);
    tab.syncing.acted(None);
    settle(&[&desk, &tab]);
    assert_eq!(tab.syncing.state(), SyncState::Connected);
    restart(&mut tab, true);
    tab.set_sync(false);
    tab.tasks.pass(2 * S);
    settle(&[&desk, &tab]);
    assert_eq!((tab.net.opened.load(Ordering::Relaxed), tab.syncing.state()), (0, SyncState::Idle));
}

#[test]
fn switching_sync_back_on_sees_the_pairing_before_the_writer_catches_up() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let laptop = Device::new(&hub, Reach::Computer, vec![]);
    let both = [&desk, &laptop];
    let release = laptop.hold_writes();
    pair(&desk, &laptop);
    assert_eq!(laptop.syncing.state(), SyncState::Connected);
    laptop.set_sync(false);
    settle(&both);
    laptop.set_sync(true);
    settle(&both);
    assert_eq!(laptop.syncing.state(), SyncState::Connected);
    assert!(crate::paired(&laptop.settings));
    desk.rename("Music");
    settle(&both);
    assert_eq!(laptop.names(), ["Music"]);
    release.send(()).unwrap();
    assert!(laptop.paired());
}

#[test]
fn starting_a_busy_group_staggers_opens_but_a_press_connects_now() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let laptop = Device::new(&hub, Reach::Computer, vec![]);
    let both = [&desk, &laptop];
    pair(&desk, &laptop);
    let start = |others: usize, age_ms: i64| {
        laptop.syncing.shutdown();
        settle(&both);
        let mut kept = crate::group::Kept::load(&laptop.settings).unwrap();
        kept.group.seen.truncate(1);
        for n in 1..others {
            kept.group.saw(&format!("peer{n}"), "Player", Default::default(), nori_time::unix_ms() - age_ms);
        }
        kept.save(&laptop.settings);
        laptop.syncing.settings_changed();
        settle(&both);
    };
    start(14, 0);
    assert_eq!(laptop.syncing.state(), SyncState::Connected);
    start(19, 2 * 86_400_000);
    assert_eq!(laptop.syncing.state(), SyncState::Connected, "old devices do not slow startup");
    start(15, 0);
    assert_eq!(laptop.syncing.state(), SyncState::Connecting);
    assert_eq!(laptop.net.open_sockets(), 0);
    laptop.syncing.acted(Some(1));
    settle(&both);
    assert_eq!(laptop.syncing.state(), SyncState::Connected);
    start(19, 0);
    assert_eq!(laptop.net.open_sockets(), 0);
    desk.rename("Music");
    settle(&both);
    laptop.tasks.pass(5 * S);
    settle(&both);
    assert_eq!(laptop.syncing.state(), SyncState::Connected);
    assert_eq!(laptop.names(), ["Music"]);
    start(19, 0);
    laptop.syncing.shutdown();
    laptop.tasks.pass(6 * S);
    settle(&both);
    assert_eq!(laptop.net.open_sockets(), 0);
}

#[test]
fn quitting_flushes_the_last_edit_and_leaves_the_group_without_turning_sync_off() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let laptop = Device::new(&hub, Reach::Computer, vec![]);
    let both = [&desk, &laptop];
    pair(&desk, &laptop);
    desk.syncing.keep_copy(false);
    settle(&both);

    // Quit before the timer gets a turn to send the last change.
    laptop.settings.watch_profiles(None);
    laptop.rename("Studio");
    laptop.syncing.profiles_changed.store(true, Ordering::Relaxed);
    laptop.syncing.shutdown();
    laptop.syncing.shutdown();
    settle(&both);
    assert_eq!((laptop.syncing.state(), laptop.net.open_sockets()), (SyncState::Idle, 0));
    assert!(laptop.tasks.waits().is_empty());
    assert!(laptop.paired() && laptop.settings.current().unwrap().sync);
    assert!(!desk.syncing.devices()[0].online);
    assert_eq!(desk.names(), ["Studio"]);

    desk.rename("Home again");
    settle(&both);
    assert_eq!(laptop.names(), ["Studio"]);
    laptop.syncing.settings_changed();
    settle(&both);
    assert!(desk.syncing.devices()[0].online);
    assert_eq!(laptop.names(), ["Home again"]);
}

#[test]
fn a_dropped_connection_comes_back_quietly_and_a_refusal_is_a_state() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    mac.net.drop_all();
    settle(&[&pixel, &mac]);
    let SyncState::Offline { .. } = mac.syncing.state() else { panic!("offline: {:?}", mac.syncing.state()) };
    assert!(!pixel.syncing.devices()[0].online);
    assert!(mac.told.events.lock().unwrap().is_empty(), "a drop is no event");
    let told = mac.told.changed.load(Ordering::Relaxed);
    mac.tasks.pass(5 * S);
    settle(&[&pixel, &mac]);
    assert_eq!((mac.syncing.state(), pixel.syncing.devices()[0].online), (SyncState::Connected, true), "back within 5 s");
    assert!(mac.told.changed.load(Ordering::Relaxed) >= told + 2, "the client is told it connects, and that it is connected");
    hub.wall(true);
    mac.net.drop_all();
    settle(&[&pixel, &mac]);
    mac.tasks.pass(5 * S);
    settle(&[&pixel, &mac]);
    let SyncState::Refused { refused: Refusal::DailyWall, retry_ms } = mac.syncing.state() else { panic!("refused: {:?}", mac.syncing.state()) };
    let day = 24 * 60 * 60 * 1000;
    let now = Syncing::unix_ms(&mac.syncing.inner(), mac.tasks.now_us());
    let midnight = (now / day + 1) * day;
    assert!((midnight..=midnight + 30 * 60 * 1000).contains(&retry_ms), "after the next midnight UTC");
    assert_eq!(mac.told.events.lock().unwrap()[..], [SyncEvent::Refused { reason: Refusal::DailyWall }]);
    // The screen reports milliseconds. Cross the displayed time by one millisecond each way.
    let ms = Duration::from_millis(1);
    let until_retry = Duration::from_millis((retry_ms - now) as u64);
    let opened = mac.net.opened.load(Ordering::Relaxed);
    mac.syncing.network_back();
    mac.tasks.pass(until_retry - ms);
    settle(&[&pixel, &mac]);
    assert_eq!(mac.net.opened.load(Ordering::Relaxed), opened, "and does not try again before then");
    mac.tasks.pass(2 * ms);
    settle(&[&pixel, &mac]);
    assert_eq!(mac.net.opened.load(Ordering::Relaxed), opened + 1, "one retry at the time shown");
}

/// A screen hears each change it shows: this device's connection, and another device going and coming back.
#[test]
fn the_client_hears_when_the_state_or_who_is_online_changes() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    let heard = |d: &Device| d.told.changed.swap(0, Ordering::Relaxed) > 0;
    let (_, _) = (heard(&pixel), heard(&mac));
    pixel.syncing.keep_copy(false);
    settle(&[&pixel, &mac]);
    assert!(!mac.syncing.keeps_copy() && heard(&mac), "the open settings screen learns of the opt-out");
    heard(&pixel);
    mac.net.drop_all();
    settle(&[&pixel, &mac]);
    assert_eq!((heard(&mac), heard(&pixel)), (true, true), "the Mac went offline, and left the Pixel's group room");
    mac.tasks.pass(5 * S);
    settle(&[&pixel, &mac]);
    assert_eq!(mac.syncing.state(), SyncState::Connected);
    assert_eq!((heard(&mac), heard(&pixel)), (true, true), "and came back");
    settle(&[&pixel, &mac]);
    assert_eq!((heard(&mac), heard(&pixel)), (false, false), "nothing changed, nothing told");
}

#[test]
fn a_computer_keeps_its_connection_up_on_a_timer_of_its_own() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    assert_eq!(mac.tasks.waits(), [crate::link::PING_AFTER_US as u64].map(Duration::from_micros));
    mac.tasks.pass(50 * S);
    assert_eq!(mac.net.pings.load(Ordering::Relaxed), 1);
    settle(&[&mac, &pixel]);
    mac.tasks.pass(50 * S);
    assert_eq!(mac.net.pings.load(Ordering::Relaxed), 2);
}

#[test]
fn a_phone_playing_with_the_screen_off_or_paused_arms_no_timer_of_its_own() {
    let hub = Hub::new(NOW);
    let mac = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let phone = Device::new(&hub, Reach::Phone, vec![]);
    phone.syncing.foreground(true);
    pair(&mac, &phone);
    assert_eq!(phone.syncing.state(), SyncState::Connected);
    phone.syncing.playing(true);
    phone.syncing.foreground(false);
    settle(&[&mac, &phone]);
    assert!(phone.tasks.waits().is_empty(), "playing with the screen off: {:?}", phone.tasks.waits());
    phone.tasks.pass(10 * 60 * S);
    assert_eq!(phone.net.pings.load(Ordering::Relaxed), 0, "nothing woke the phone");
    phone.syncing.woke();
    phone.syncing.woke();
    assert_eq!(phone.net.pings.load(Ordering::Relaxed), 1, "the audio's wake took the keep-alive along, once");
    phone.tasks.pass(10 * S);
    phone.syncing.woke();
    assert_eq!(phone.net.pings.load(Ordering::Relaxed), 1, "not due again yet");
    assert!(phone.tasks.waits().is_empty());
    phone.syncing.playing(false);
    settle(&[&mac, &phone]);
    assert_eq!(phone.tasks.waits(), [Duration::from_secs(15 * 60)], "paused in the background: only the time it lets go");
    phone.tasks.pass(15 * 60 * S);
    settle(&[&mac, &phone]);
    assert_eq!((phone.syncing.state(), phone.net.open_sockets()), (SyncState::Resting, 0), "let go after 15 minutes");
    assert!(phone.tasks.waits().is_empty() && !mac.syncing.devices()[0].online);
    phone.syncing.foreground(true);
    settle(&[&mac, &phone]);
    assert_eq!((phone.syncing.state(), mac.syncing.devices()[0].online), (SyncState::Connected, true), "opened, it connects again");
    phone.syncing.foreground(false);
    phone.net.drop_all();
    settle(&[&mac, &phone]);
    assert_eq!(phone.syncing.state(), SyncState::Resting, "paused in the background, a dropped connection is let go");
    assert!(phone.tasks.waits().is_empty());
    phone.syncing.playing(true);
    settle(&[&mac, &phone]);
    assert_eq!(phone.syncing.state(), SyncState::Connected, "it plays: connected again");
    phone.syncing.foreground(false);
    settle(&[&mac, &phone]);
    assert!(phone.tasks.waits().is_empty());
    phone.set_sync(false);
    settle(&[&mac, &phone]);
    assert_eq!(Arc::strong_count(&phone.tasks), 2, "sync off with no timer due, its task ends all the same");
}

#[test]
fn what_sync_brings_keeps_the_profile_in_use_unless_it_went() {
    let prefs = |active: &str| StoredPrefs { servers: vec![navidrome("a", "https://a.example"), navidrome("b", "https://b.example")], active_server_id: active.into(), ..StoredPrefs::default() };
    let (after, told) = synced(&prefs("b"), vec![navidrome("a", "https://a.example")], &[]);
    assert_eq!((after.active_server_id.as_str(), told), ("a", ProfilesSynced { removed: vec!["b".into()], active: ActiveProfile::Switched }));
    let (after, told) = synced(&prefs("a"), vec![navidrome("a", "https://a2.example"), navidrome("b", "https://b.example")], &[]);
    assert_eq!((after.active_server_id.as_str(), told.active), ("a", ActiveProfile::Edited));
    let (_, told) = synced(&prefs("a"), vec![navidrome("a", "https://a.example")], &[]);
    assert_eq!(told, ProfilesSynced { removed: vec!["b".into()], active: ActiveProfile::Same });
    let (after, told) = synced(&prefs("a"), vec![], &[]);
    assert_eq!((after.active_server_id.as_str(), told.active), ("", ActiveProfile::Switched), "none left");

    let visiting = StoredPrefs { servers: vec![SavedServer { id: "v".into(), api_key: nori_remote::VISITOR_KEY.into(), ..Default::default() }], active_server_id: "v".into(), ..StoredPrefs::default() };
    assert_eq!(synced(&visiting, visiting.servers.clone(), &[]).1, ProfilesSynced { removed: vec![], active: ActiveProfile::Same });
    let (after, told) = synced(&visiting, [visiting.servers.clone(), prefs("a").servers].concat(), &[]);
    assert_eq!((after.servers.len(), after.active_server_id.as_str(), told), (2, "a", ProfilesSynced { removed: vec!["v".into()], active: ActiveProfile::Switched }), "a visitor's gives way to one that came");

    let mut group = prefs("g");
    group.servers.push(SavedServer { id: "g".into(), kind: nori_settings::settings::ServerKind::Group, members: vec!["a".into()], ..Default::default() });
    let mut servers = group.servers.clone();
    servers[1].password = "unrelated".into();
    assert_eq!(synced(&group, servers.clone(), &[]).1.active, ActiveProfile::Same);
    servers[0].password = "new".into();
    assert_eq!(synced(&group, servers, &[]).1.active, ActiveProfile::Edited, "the open group still uses a's old sign-in");
}

/// What remote control heard in the group room.
#[derive(Default)]
struct RoomLog(Mutex<Vec<String>>);

impl RemoteRoom for RoomLog {
    fn ready(&self, _: String) {
        self.0.lock().unwrap().push("ready".into());
    }
    fn in_room(&self, now: InRoom) {
        self.0.lock().unwrap().push(match now { InRoom::Entered { .. } => "in", InRoom::Renamed => "renamed", InRoom::Left => "out", InRoom::Dropped => "dropped" }.into());
    }
    fn keyed(&self) {}
    fn clock_changed(&self) {}
    fn changed(&self, targets: LanTargets) {
        self.0.lock().unwrap().push(match targets { LanTargets::Everyone => "changed", LanTargets::OutsideRoom => "outside" }.into());
    }
    fn heard(&self, _: String, message: GroupMessage) {
        use nori_remote::wire::{GroupSaid, HostPage};
        let heard = match message.read().unwrap() {
            GroupSaid::Gone { id, .. } => format!("heard {id:?}"),
            GroupSaid::CatalogPage { id, page: Some(page) } => {
                let HostPage::Songs { songs } = *page else { panic!() };
                format!("catalog {id} {}", songs.len())
            }
            _ => panic!("unexpected remote message"),
        };
        self.0.lock().unwrap().push(heard);
    }
    fn left(&self, _: String) {
        self.0.lock().unwrap().push("left".into());
    }
    fn elsewhere(&self) {}
}

impl RoomLog {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

fn remote_word(id: &str) -> GroupMessage {
    nori_remote::wire::GroupSaid::Gone { id: id.into(), instance: None }.message().unwrap()
}

fn attached(d: &Device, local: &str) -> Arc<RoomLog> {
    let heard = Arc::new(RoomLog::default());
    d.syncing.remote_open(local.into(), heard.clone(), RemoteCard { id: d.syncing.device().unwrap_or_default(), name: local.into(), ..Default::default() });
    heard
}

fn local(d: &Device, url: &str) -> String {
    d.settings.current().unwrap().servers.iter().find(|s| s.url == url).unwrap().id.clone()
}

#[test]
fn the_playing_flag_rides_on_a_broadcast_and_still_reaches_other_profiles() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example"), navidrome("b", "https://other.example")]);
    let phone = Device::new(&hub, Reach::Computer, vec![]);
    let tablet = Device::new(&hub, Reach::Computer, vec![]);
    pair(&desk, &phone);
    desk.told.events.lock().unwrap().clear();
    pair(&desk, &tablet);
    let control = attached(&phone, &local(&phone, "https://music.example"));
    let other = local(&tablet, "https://other.example");
    let other_room = attached(&tablet, &other);
    let player: Arc<dyn RemoteRoom> = attached(&desk, "a");
    settle(&[&desk, &phone, &tablet]);
    control.take();
    other_room.take();
    let sent = || desk.net.sent.load(Ordering::Relaxed);
    let playing = || tablet.syncing.remote_elsewhere(&other).into_iter().find(|e| e.remote.id == desk.syncing.device().unwrap()).unwrap().playing;
    assert!(!playing());

    for on in [true, false] {
        let start = sent();
        desk.syncing.remote_playing(&player, on);
        assert!(desk.syncing.remote_say("a", None, remote_word("state")));
        settle(&[&desk, &phone, &tablet]);
        assert_eq!(playing(), on);
        assert!(control.take().iter().any(|m| m.contains("heard")));
        assert!(!other_room.take().iter().any(|m| m.contains("heard")), "the state stays in its own profile");
        desk.tasks.pass(Duration::from_secs(1));
        assert_eq!(sent() - start, 1, "one broadcast covers the state and the profile card");
    }

    // Only the phone sees the state (for example the others use the LAN). The tablet still
    // needs a separate announcement, even if the player sends nothing else.
    let start = sent();
    desk.syncing.remote_playing(&player, true);
    assert!(desk.syncing.remote_say("a", phone.syncing.device(), remote_word("direct")));
    desk.tasks.pass(Duration::from_millis(100));
    settle(&[&desk, &phone, &tablet]);
    assert!(playing());
    assert_eq!(sent() - start, 2);

    let start = sent();
    desk.syncing.remote_playing(&player, false);
    desk.syncing.remote_close(&player);
    desk.tasks.pass(Duration::from_secs(1));
    settle(&[&desk, &phone, &tablet]);
    assert!(!tablet.syncing.remote_elsewhere(&other).iter().any(|e| e.remote.id == desk.syncing.device().unwrap()));
    assert_eq!(sent() - start, 1, "closing cancels a stale play update");
}

#[test]
fn a_device_with_another_profile_open_is_listed_and_opens_this_one_when_asked() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example"), navidrome("b", "https://other.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    let (music, other) = (local(&mac, "https://music.example"), local(&mac, "https://other.example"));
    let _on_pixel = attached(&pixel, "a");
    assert!(pixel.syncing.remote_elsewhere("a").is_empty(), "no remote control open on the Mac");
    mac.settings.put(StoredPrefs { active_server_id: other.clone(), ..mac.settings.current().unwrap() });
    let on_mac = attached(&mac, &other);
    settle(&[&pixel, &mac]);
    let mac_id = mac.syncing.device().unwrap();
    let elsewhere = pixel.syncing.remote_elsewhere("a");
    assert_eq!(elsewhere.iter().map(|e| (e.device.as_str(), e.remote.name.as_str())).collect::<Vec<_>>(), [(mac_id.as_str(), other.as_str())], "the Mac has the profile, another one open");
    assert!(pixel.syncing.remote_elsewhere("b").is_empty(), "with the Mac's profile open here, it is no other");
    mac.told.synced.lock().unwrap().clear();
    assert!(pixel.syncing.remote_switch("a", &mac_id));
    settle(&[&pixel, &mac]);
    assert_eq!(mac.settings.current().unwrap().active_server_id, music, "the profile asked for is the one in use there");
    assert_eq!(mac.told.synced.lock().unwrap()[..], [ProfilesSynced { removed: vec![], active: ActiveProfile::Switched }], "and its client opens it");
    mac.syncing.remote_close(&(on_mac as Arc<dyn RemoteRoom>));
    settle(&[&pixel, &mac]);
    assert!(pixel.syncing.remote_elsewhere("a").is_empty(), "its remote control closed, it is listed no more");
    assert!(!pixel.syncing.remote_switch("a", "nobody"));
}

#[test]
fn clock_replies_keep_the_receive_time_through_delayed_dispatch() {
    use crate::wire::{Down, Welcome};

    let hub = Hub::new(NOW);
    let room = RoomName::parse(&"g".repeat(43)).unwrap();
    let link = Link::new("https://sync.example".into(), None, Net::new(&hub, None), Arc::new(AtomicU64::new(0)), 0, NOW * 1_000);
    link.join(&room, RoomKind::Jam);
    link.frame(0, &Down::Welcome(Welcome { you: 1, max_frame: 65_536, messages_per_minute: 240, bytes_per_minute: 4 << 20, max_members: 20, closes_at: None, members: vec![2] }).encode());
    link.at(1_000_000);
    link.ask_time(&room);
    let t1 = NOW * 1_000 + 1_000_000;
    let offset_us = NOW * 1_000 + 2_000_741;
    let server = 1_020_000 + offset_us;
    link.at(1_040_000);
    link.frame(0, &Down::Time { t1, t2: server, t3: server }.encode());
    // The local queue is busy for 80 ms after the response arrives.
    link.at(1_120_000);
    let heard = link.received().pop().unwrap();
    assert_eq!(jam_heard(heard), Some(JamHeard::Clock { offset_us, rtt_us: 40_000 }));
}

#[test]
fn a_packed_reply_from_another_library_only_reaches_its_open_reader() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example"), navidrome("b", "https://other.example")]);
    let phone = Device::new(&hub, Reach::Computer, vec![]);
    pair(&desk, &phone);
    let _player = attached(&desk, "b");
    let reader = attached(&phone, &local(&phone, "https://music.example"));
    settle(&[&desk, &phone]);
    reader.take();
    let to = phone.syncing.device().unwrap();
    let reply = |id| GroupMessage::catalog(id, nori_remote::wire::HostPage::Songs {
        songs: vec![nori_model::Song::only_id("song".into()); 128],
    }).unwrap();
    assert!(desk.syncing.remote_page("a", to.clone(), reply(5), |_| panic!("unexpected wait")));
    assert!(desk.syncing.remote_say("b", Some(to.clone()), reply(6)));
    assert!(desk.syncing.remote_say("a", Some(to.clone()), reply(7)));
    settle(&[&desk, &phone]);
    assert_eq!(reader.take(), ["catalog 5 128", "catalog 7 128"]);
}

#[test]
fn remote_control_reaches_the_devices_with_the_same_synced_profile_open() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example"), navidrome("b", "https://other.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    let on_pixel = attached(&pixel, "a");
    let on_mac = attached(&mac, &local(&mac, "https://music.example"));
    settle(&[&pixel, &mac]);
    assert_eq!((on_pixel.take(), on_mac.take()), (vec!["in".to_string()], vec!["in".to_string()]), "each is in the room once attached");
    assert!(pixel.syncing.server_clock().is_some(), "the server's clock is known once in the room");
    assert!(pixel.syncing.remote_say("a", None, remote_word("hi")));
    let mac_id = mac.syncing.device().unwrap();
    assert!(mac.syncing.remote_say(&local(&mac, "https://music.example"), Some(pixel.syncing.device().unwrap()), remote_word("back")));
    settle(&[&pixel, &mac]);
    assert_eq!((on_pixel.take(), on_mac.take()), (vec![r#"heard "back""#.to_string()], vec![r#"heard "hi""#.to_string()]));
    let other = attached(&mac, &local(&mac, "https://other.example"));
    assert!(pixel.syncing.remote_say("a", Some(mac_id), remote_word("hi again")));
    settle(&[&pixel, &mac]);
    assert_eq!(other.take(), ["in"], "another profile open there hears nothing of this one's");
    pixel.syncing.reset();
    settle(&[&pixel, &mac]);
    assert_eq!((on_pixel.take(), other.take()), (vec!["out".to_string(), "in".to_string()], vec!["left".to_string()]), "a device that resets its pairing is in a room of its own");
}

#[test]
fn the_group_clock_waits_for_a_second_device() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let phone = Device::new(&hub, Reach::Computer, vec![]);
    pair(&desk, &phone);
    phone.set_sync(false);
    settle(&[&desk, &phone]);
    let sent = desk.net.sent.load(Ordering::Relaxed);
    let _player = attached(&desk, "a");
    settle(&[&desk]);
    assert_eq!(desk.net.sent.load(Ordering::Relaxed), sent, "no one to compare clocks with");
    assert_eq!(desk.syncing.server_clock(), None);
    phone.set_sync(true);
    settle(&[&desk, &phone]);
    assert!(desk.syncing.server_clock().is_some(), "the first peer starts sampling without a timer");
}

#[test]
fn remote_control_leaves_the_room_with_its_connection_and_learns_the_clock_again() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    let on_mac = attached(&mac, &local(&mac, "https://music.example"));
    settle(&[&pixel, &mac]);
    assert_eq!(on_mac.take(), ["in"]);
    mac.net.drop_all();
    settle(&[&pixel, &mac]);
    // A connection that comes back by itself is told apart from a room left.
    assert_eq!((on_mac.take(), mac.syncing.server_clock()), (vec!["left".to_string(), "dropped".to_string()], None));
    mac.tasks.pass(5 * S);
    // Let the Mac rejoin while the phone hasn't yet answered its challenge.
    settle(&[&mac]);
    assert_eq!(on_mac.take(), ["in"]);
    let local = local(&mac, "https://music.example");
    let sent = || mac.net.sent.load(Ordering::Relaxed);
    let at = sent();
    assert!(mac.syncing.remote_say(&local, None, remote_word("initial state")));
    assert_eq!(sent(), at, "no peer can read an early broadcast");
    settle(&[&pixel, &mac]);
    assert_eq!(on_mac.take(), ["ready"]);
    let at = sent();
    assert!(mac.syncing.remote_say(&local, None, remote_word("initial state")));
    assert_eq!(sent(), at + 1, "one readable state");
    assert!(mac.syncing.server_clock().is_some());
    mac.set_sync(false);
    settle(&[&pixel, &mac]);
    assert_eq!(on_mac.take(), ["out"], "sync turned off leaves the room for good");
}

#[test]
fn a_profile_that_does_not_sync_takes_no_part_in_the_group_room() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example"), SavedServer { sync_off: true, ..navidrome("c", "https://mine.example") }]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    let on_pixel = attached(&pixel, "c");
    settle(&[&pixel, &mac]);
    assert!(on_pixel.take().is_empty());
    assert!(!pixel.syncing.remote_say("c", None, remote_word("hi")));
    assert_eq!(pixel.syncing.lan_secret("c"), None);
    attached(&pixel, "a");
    settle(&[&pixel, &mac]);
    assert_eq!(pixel.syncing.lan_secret("a").map(|s| s.len()), Some(64));
    let lone = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let heard = attached(&lone, "a");
    assert!(heard.take().is_empty() && !lone.syncing.remote_say("a", None, remote_word("hi")), "a device never paired");
    assert_eq!((lone.made.load(Ordering::Relaxed), lone.net.opened.load(Ordering::Relaxed)), (0, 0), "and pays nothing");
}

/// What `from` says to `to` directly and back, as through `to`'s LAN door, until neither has more.
fn exchange(from: &Device, to: &Device) {
    let mut said = vec![from.syncing.direct_hello().expect("paired")];
    for side in [to, from].into_iter().cycle().take(24) {
        said = side.syncing.direct_heard(said);
        assert!(nori_remote::lan::pack_frames(&said).unwrap().len() < 1 << 20, "more than a door reads");
        if said.is_empty() {
            return;
        }
    }
    panic!("the exchange never ended");
}

#[test]
fn an_edit_during_a_profile_merge_survives_on_both_devices() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://a.example"), navidrome("b", "https://b.example")]);
    let phone = Device::new(&hub, Reach::Computer, vec![]);
    let both = [&desk, &phone];
    pair(&desk, &phone);
    assert_eq!(phone.names().len(), 2);

    desk.rename("Music");
    settle(&[&desk]);
    // The phone has its own pending rename when the desk's edit reaches it.
    let rename = |settings: &Settings, name: &str| {
        settings.change(|prefs| {
            let mut next = prefs.clone();
            next.servers[1].name = name.into();
            next
        });
    };
    let settings = phone.settings.clone();
    *phone.told.on_here.lock().unwrap() = Some(Box::new(move || rename(&settings, "Office")));
    // Commit one more edit as the phone sends its pending one, before the
    // old implementation wrote the whole list from the earlier snapshot.
    let mut editing = Some(phone.settings.clone());
    hub.lose(move |_| {
        if let Some(settings) = editing.take() {
            rename(&settings, "Studio");
        }
        false
    });
    settle(&both);
    assert_eq!(phone.names(), ["Music", "Studio"]);
    assert_eq!(desk.names(), ["Music", "Studio"]);
    phone.syncing.shutdown();
    desk.syncing.shutdown();
    settle(&both);
    phone.syncing.settings_changed();
    desk.syncing.settings_changed();
    settle(&both);
    assert_eq!(phone.names(), ["Music", "Studio"]);
    assert_eq!(desk.names(), ["Music", "Studio"]);
}

#[test]
fn overlapping_lan_replies_do_not_turn_the_old_name_into_a_new_edit() {
    let hub = Hub::new(NOW);
    let phone = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let desk = Device::new(&hub, Reach::Computer, vec![]);
    pair(&phone, &desk);
    hub.wall(true);
    phone.net.drop_all();
    desk.net.drop_all();
    settle(&[&phone, &desk]);
    let reply = |name| {
        phone.rename(name);
        settle(&[&phone, &desk]);
        phone.syncing.direct_heard(vec![desk.syncing.direct_hello().unwrap()])
    };
    let first = reply("Music");
    let second = reply("Records");
    // While the first request gets the client's capabilities, the next one finishes.
    let reading = desk.syncing.clone();
    *desk.told.on_here.lock().unwrap() = Some(Box::new(move || {
        reading.direct_heard(second);
    }));
    let response = desk.syncing.direct_heard(first);
    phone.syncing.direct_heard(response);
    assert_eq!(phone.names(), ["Records"], "no echo of the old name to the editor");
    assert_eq!(desk.names(), ["Records"]);
    settle(&[&phone, &desk]);
    exchange(&desk, &phone);
    assert_eq!(phone.names(), ["Records"]);
}

#[test]
fn profiles_sync_directly_when_the_server_refuses_both() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    hub.wall(true);
    pixel.net.drop_all();
    mac.net.drop_all();
    settle(&[&pixel, &mac]);
    let on_pixel = attached(&pixel, "a");
    mac.rename("Music");
    settle(&[&pixel, &mac]);
    assert_eq!(pixel.names(), ["Home"], "the server passes nothing on");
    exchange(&mac, &pixel);
    assert_eq!(pixel.names(), ["Music"], "the rename came directly");
    let mut prefs = pixel.settings.current().unwrap();
    prefs.servers.push(navidrome("w", "https://work.example"));
    pixel.settings.put(prefs);
    settle(&[&pixel, &mac]);
    assert!(on_pixel.take().iter().any(|event| event == "changed"), "the remote is told, to say it directly");
    exchange(&pixel, &mac);
    let mut names = mac.names();
    names.sort();
    assert_eq!(names, ["Home", "Music"], "and back: the new profile");
    assert_eq!(mac.told.events.lock().unwrap().iter().filter(|e| matches!(e, SyncEvent::NewDevice { .. })).count(), 0, "meeting directly is no new device");
}

/// A device's mDNS: what it announces and whether it looks, by service.
#[derive(Default)]
struct Mdns {
    announced: Mutex<HashMap<&'static str, crate::nearby::NearbyAnnouncement>>,
    looks: Mutex<Vec<&'static str>>,
}

impl crate::nearby::Nearby for Mdns {
    fn announce(&self, service: NearbyService, what: Option<crate::nearby::NearbyAnnouncement>) {
        let mut announced = self.announced.lock().unwrap();
        match what {
            Some(what) => announced.insert(service.service_type(), what),
            None => announced.remove(service.service_type()),
        };
    }
    fn browse(&self, service: NearbyService, on: bool) {
        let mut looks = self.looks.lock().unwrap();
        looks.retain(|s| *s != service.service_type());
        if on {
            looks.push(service.service_type());
        }
    }
}

impl Mdns {
    fn announced(&self) -> Option<crate::nearby::NearbyAnnouncement> {
        self.announced_as(NearbyService::Pairing)
    }
    fn announced_as(&self, service: NearbyService) -> Option<crate::nearby::NearbyAnnouncement> {
        self.announced.lock().unwrap().get(service.service_type()).cloned()
    }
    fn looks(&self) -> bool {
        self.looks_for(NearbyService::Pairing)
    }
    fn looks_for(&self, service: NearbyService) -> bool {
        self.looks.lock().unwrap().contains(&service.service_type())
    }
}

/// `count` more profiles on `d`, each with a picture as large as they travel, and the pictures' names.
fn add_pictured(d: &Device, count: usize) -> (Vec<String>, Vec<u8>) {
    let png = [b"\x89PNG\r\n\x1a\n", &[7; 60_000][..]].concat();
    let names: Vec<String> = (0..count).map(|i| format!("p{i}.png")).collect();
    let mut prefs = d.settings.current().unwrap();
    for (i, name) in names.iter().enumerate() {
        d.settings.pictures().keep(name, &png);
        prefs.servers.push(SavedServer { icon: ProfileIcon::Picture, own_picture: Some(name.clone()), ..navidrome(&format!("p{i}"), &format!("https://music{i}.example")) });
    }
    d.settings.put(prefs);
    (names, png)
}

#[test]
fn pictures_go_directly_a_few_at_a_time() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    hub.wall(true);
    pixel.net.drop_all();
    mac.net.drop_all();
    settle(&[&pixel, &mac]);
    let (names, png) = add_pictured(&pixel, 9);
    settle(&[&pixel, &mac]);
    mac.told.synced.lock().unwrap().clear();
    exchange(&mac, &pixel);
    assert_eq!(mac.names().len(), 10);
    assert!(names.iter().all(|name| mac.settings.pictures().read(name).as_ref() == Some(&png)), "each is kept where its circle reads it");
    let told = mac.told.synced.lock().unwrap().len();
    assert!(told > 1, "told {told} times: again as the pictures come after their profiles");
}

#[test]
fn a_picture_follows_a_pairing_on_one_network() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    let (names, png) = add_pictured(&pixel, 1);
    let (on_mac, _on_pixel) = (with_mdns(&mac), with_mdns(&pixel));
    mac.syncing.pair_show("MacBook".into());
    settle(&[&pixel, &mac]);
    pixel.syncing.pair_look(true);
    found(&pixel, NearbyService::Pairing, &on_mac.announced().unwrap());
    assert_eq!(pixel.syncing.pair_take(pixel.syncing.nearby()[0].link.clone(), Came::Nearby, "Pixel".into()), None);
    settle(&[&pixel, &mac]);
    confirm_both(&pixel, &mac, false);
    assert_eq!(mac.settings.pictures().read(&names[0]), Some(png));
}

/// The pairing doors of every test's devices, on one network in memory: a door is a port on 127.0.0.1.
#[derive(Default)]
struct Doors {
    open: Mutex<HashMap<u16, Arc<crate::nearby::Answerer>>>,
    ports: AtomicUsize,
}

static DOORS: std::sync::LazyLock<Arc<Doors>> = std::sync::LazyLock::new(Arc::default);

/// An open door, closed when dropped.
struct Opened(u16);

impl Drop for Opened {
    fn drop(&mut self) {
        DOORS.open.lock().unwrap().remove(&self.0);
    }
}

impl crate::nearby::Doors for Doors {
    fn open(&self, answer: crate::nearby::Answerer) -> Option<(u16, Box<dyn Send>)> {
        let port = 1000 + self.ports.fetch_add(1, Ordering::Relaxed) as u16;
        self.open.lock().unwrap().insert(port, Arc::new(answer));
        Some((port, Box::new(Opened(port))))
    }
    fn send(&self, doors: Vec<String>, payloads: Vec<Vec<u8>>, answered: crate::nearby::Answered) {
        let door = doors.iter().filter_map(|d| d.strip_prefix("127.0.0.1:")?.parse().ok()).find_map(|port: u16| self.open.lock().unwrap().get(&port).cloned());
        let fits = |said: &Vec<Vec<u8>>| assert!(nori_remote::lan::pack_frames(said).unwrap().len() < 64 << 10, "more than a pairing door reads");
        fits(&payloads);
        answered(door.map(|answer| answer(payloads)).inspect(fits));
    }
}

fn with_mdns(d: &Device) -> Arc<Mdns> {
    let mdns = Arc::new(Mdns::default());
    d.syncing.nearby_over(mdns.clone(), DOORS.clone());
    mdns
}

/// `d`'s mDNS found what another device announced as `service`, at its loopback address.
fn found(d: &Device, service: NearbyService, what: &crate::nearby::NearbyAnnouncement) {
    d.syncing.nearby_found(service, what.name.clone(), what.txt.clone(), vec!["127.0.0.1".into(), "fe80::1".into()], what.port);
}

#[test]
fn switching_from_show_to_type_does_not_list_this_devices_own_code() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![]);
    let other = Device::new(&hub, Reach::Computer, vec![]);
    let (here, there) = (with_mdns(&desk), with_mdns(&other));
    desk.syncing.pair_look(true);
    for device in [&desk, &other] { device.syncing.pair_show("Desktop".into()); }
    settle(&[&desk, &other]);
    let mine = here.announced().unwrap();
    found(&desk, NearbyService::Pairing, &mine);
    assert!(desk.syncing.nearby().is_empty());
    desk.syncing.pair_cancel();
    // Discovery can finish after the code has been withdrawn.
    found(&desk, NearbyService::Pairing, &mine);
    found(&desk, NearbyService::Pairing, &there.announced().unwrap());
    assert_eq!(desk.syncing.nearby().into_iter().map(|d| d.service).collect::<Vec<_>>(), [there.announced().unwrap().name]);
}

#[test]
fn a_pairing_screen_lists_every_waiting_device_by_name_and_pairs_it() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    let stranger = Device::new(&hub, Reach::Computer, vec![SavedServer { password: "other".into(), user: "else".into(), ..navidrome("s", "https://elsewhere.example") }]);
    let (on_pixel, on_mac, on_stranger) = (with_mdns(&pixel), with_mdns(&mac), with_mdns(&stranger));
    assert!(on_mac.announced().is_none() && !on_pixel.looks(), "nothing outside a pairing screen");

    mac.syncing.pair_show("MacBook".into());
    settle(&[&pixel, &mac]);
    let PairingView::Code { link, .. } = mac.syncing.pairing() else { panic!("a code") };
    let waiting = on_mac.announced().expect("announced while the code shows");
    assert!(waiting.txt.iter().all(|t| !t.value.contains("me") || link.contains(&t.value)), "the code only");
    for d in [&pixel, &stranger] {
        d.told.changed.swap(0, Ordering::Relaxed);
    }
    for (d, mdns) in [(&pixel, &on_pixel), (&stranger, &on_stranger)] {
        found(d, NearbyService::Pairing, &waiting);
        assert!(d.syncing.nearby().is_empty(), "nothing listed outside a pairing screen");
        d.syncing.pair_look(true);
        assert!(mdns.looks());
        found(d, NearbyService::Pairing, &waiting);
        assert!(d.told.changed.swap(0, Ordering::Relaxed) > 0, "the screen hears its list changed");
    }
    assert_eq!(stranger.syncing.nearby().iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["MacBook"], "listed with no account in common");
    let listed = pixel.syncing.nearby();
    assert_eq!(listed.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["MacBook"]);
    assert_eq!(pixel.syncing.pair_take(listed[0].link.clone(), Came::Nearby, "Pixel".into()), None);
    settle(&[&pixel, &mac]);
    confirm_both(&pixel, &mac, false);
    assert_eq!((pixel.syncing.pairing(), mac.syncing.pairing()), (PairingView::Sent, PairingView::Paired));
    assert!(on_mac.announced().is_none(), "withdrawn once paired");
    pixel.syncing.pair_look(false);
    assert!(!on_pixel.looks() && pixel.syncing.nearby().is_empty());
    pixel.told.changed.swap(0, Ordering::Relaxed);
    pixel.syncing.nearby_lost(NearbyService::Pairing, waiting.name.clone());
    assert_eq!(pixel.told.changed.load(Ordering::Relaxed), 0, "losing what was not listed changes nothing");
}

/// A first pairing's group is written on the settings' background thread. The client may say its
/// settings changed before that write: the device is paired all the same, and sync stays up.
#[test]
fn a_settings_change_right_after_a_first_pairing_keeps_sync_running() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    let release = mac.hold_writes();
    pair(&pixel, &mac);
    settle(&[&pixel, &mac]);
    // A second handle sees only committed rows. The live handle also sees its queued pairing.
    let disk = Settings::new();
    disk.open(&mac._dir.join("nori.db").display().to_string()).unwrap();
    assert!(!crate::paired(&disk), "the group is not written yet");
    assert!(crate::paired(&mac.settings));
    mac.syncing.settings_changed();
    settle(&[&pixel, &mac]);
    assert_eq!(mac.syncing.state(), SyncState::Connected);
    assert_eq!(pixel.syncing.devices().iter().map(|d| (d.name.as_str(), d.online)).collect::<Vec<_>>(), [("MacBook", true)]);
    release.send(()).unwrap();
    assert!(mac.paired(), "written once the thread is free");
    assert!(crate::paired(&disk));
}

#[test]
fn two_devices_with_sync_off_pair_on_one_network() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pixel.set_sync(false);
    mac.set_sync(false);
    let on_mac = with_mdns(&mac);
    with_mdns(&pixel);
    mac.syncing.pair_show("MacBook".into());
    let waiting = on_mac.announced().expect("a code for devices nearby, at once");
    pixel.syncing.pair_look(true);
    found(&pixel, NearbyService::Pairing, &waiting);
    assert_eq!(pixel.syncing.pair_take(pixel.syncing.nearby()[0].link.clone(), Came::Nearby, "Pixel".into()), None);
    settle(&[&pixel, &mac]);
    confirm_both(&pixel, &mac, false);
    assert_eq!((pixel.syncing.pairing(), mac.syncing.pairing()), (PairingView::Sent, PairingView::Paired));
    assert_eq!(pixel.net.opened.load(Ordering::Relaxed) + mac.net.opened.load(Ordering::Relaxed), 0, "nothing reached the server");
    assert!(pixel.paired() && mac.paired());
    assert_eq!((pixel.syncing.state(), mac.syncing.state()), (SyncState::Idle, SyncState::Idle), "sync stays off");
    pixel.set_sync(true);
    mac.set_sync(true);
    settle(&[&pixel, &mac]);
    assert_eq!(mac.names(), ["Home"], "one group: once sync is on, its profiles sync");
    assert_eq!(pixel.syncing.devices().iter().map(|d| (d.name.as_str(), d.online)).collect::<Vec<_>>(), [("MacBook", true)]);
}

#[test]
fn a_device_nearby_pairs_through_its_door_while_the_server_refuses() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    hub.wall(true);
    let on_mac = with_mdns(&mac);
    with_mdns(&pixel);
    mac.syncing.pair_show("MacBook".into());
    settle(&[&pixel, &mac]);
    let waiting = on_mac.announced().expect("a code for devices nearby, though the server refuses");
    pixel.syncing.pair_look(true);
    found(&pixel, NearbyService::Pairing, &waiting);
    assert_eq!(pixel.syncing.pair_take(pixel.syncing.nearby()[0].link.clone(), Came::Nearby, "Pixel".into()), None);
    settle(&[&pixel, &mac]);
    confirm_both(&pixel, &mac, false);
    assert_eq!((pixel.syncing.pairing(), mac.syncing.pairing()), (PairingView::Sent, PairingView::Paired));
    assert_eq!(mac.names(), ["Home"], "the profiles came with the key");
    attached(&pixel, "a");
    attached(&mac, &local(&mac, "https://music.example"));
    settle(&[&pixel, &mac]);
    let secret = pixel.syncing.lan_secret("a");
    assert!(secret.is_some());
    assert_eq!(mac.syncing.lan_secret(&local(&mac, "https://music.example")), secret, "they know each other on the network at once");
    hub.wall(false);
    pixel.tasks.pass(25 * 3600 * S);
    mac.tasks.pass(25 * 3600 * S);
    settle(&[&pixel, &mac]);
    assert_eq!(mac.names(), ["Home"], "one group, once the server takes them");
}

#[test]
fn a_nearby_device_whose_door_is_gone_ends_the_pairing() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    let on_mac = with_mdns(&mac);
    with_mdns(&pixel);
    pixel.set_sync(false);
    mac.syncing.pair_show("MacBook".into());
    settle(&[&pixel, &mac]);
    let waiting = on_mac.announced().unwrap();
    pixel.syncing.pair_look(true);
    found(&pixel, NearbyService::Pairing, &waiting);
    pixel.syncing.pair_take(pixel.syncing.nearby()[0].link.clone(), Came::Nearby, "Pixel".into());
    settle(&[&pixel, &mac]);
    assert!(matches!(pixel.syncing.pairing(), PairingView::Confirm { .. }), "met through the door");
    mac.syncing.pair_cancel();
    assert!(on_mac.announced().is_none(), "the code and its door go together");
    pixel.syncing.pair_confirm(false);
    pixel.tasks.pass(S);
    settle(&[&pixel, &mac]);
    assert_eq!(pixel.syncing.pairing(), PairingView::Refused { reason: PairingRefused::Gone });
}

/// Two devices with sync off pair through the new device's pairing door on this machine's loopback: real
/// sockets, each answer on a thread of the door's.
#[test]
fn two_devices_pair_through_a_real_pairing_door() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pixel.set_sync(false);
    mac.set_sync(false);
    let (on_pixel, on_mac) = (Arc::new(Mdns::default()), Arc::new(Mdns::default()));
    pixel.syncing.nearby_over(on_pixel, Arc::new(crate::nearby::LanDoors));
    mac.syncing.nearby_over(on_mac.clone(), Arc::new(crate::nearby::LanDoors));
    mac.syncing.pair_show("MacBook".into());
    let waiting = on_mac.announced().expect("announced with its door");
    assert_ne!(waiting.port, 0, "a door listens");
    pixel.syncing.pair_look(true);
    found(&pixel, NearbyService::Pairing, &waiting);
    pixel.syncing.pair_take(pixel.syncing.nearby()[0].link.clone(), Came::Nearby, "Pixel".into());
    pixel.told.wait_for(|| matches!(pixel.syncing.pairing(), PairingView::Confirm { .. }));
    settle(&[&pixel, &mac]);
    mac.told.wait_for(|| matches!(mac.syncing.pairing(), PairingView::Join { .. }));
    let PairingView::Confirm { confirmation } = pixel.syncing.pairing() else { unreachable!() };
    assert_eq!(mac.syncing.pairing(), PairingView::Join { name: "Pixel".into(), words: confirmation.words }, "the same words on both");
    pixel.syncing.pair_confirm(false);
    mac.syncing.pair_join();
    // The Pixel asks the door again a second after each answer, until one says the Mac agreed.
    pass_until(&pixel, &[&pixel, &mac], || pixel.syncing.pairing() == PairingView::Sent);
    mac.told.wait_for(|| mac.syncing.pairing() == PairingView::Paired);
    assert!(pixel.paired() && mac.paired());
    assert!(on_mac.announced().is_none(), "withdrawn once paired");
    assert_eq!(pixel.net.opened.load(Ordering::Relaxed) + mac.net.opened.load(Ordering::Relaxed), 0, "nothing reached the server");
}

#[test]
fn a_jam_shown_nearby_is_listed_while_join_a_jam_is_open() {
    let hub = Hub::new(NOW);
    let host = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let guest = Device::new(&hub, Reach::Computer, vec![]);
    let (on_host, on_guest) = (with_mdns(&host), with_mdns(&guest));
    let link = nori_remote::app_invite("https://sync.example", "k3y", "h0st");
    assert!(on_host.announced_as(NearbyService::Jam).is_none() && !on_guest.looks_for(NearbyService::Jam), "nothing until asked");
    host.syncing.jam_nearby(Some(("Pixel".into(), link.clone())));
    let shown = on_host.announced_as(NearbyService::Jam).expect("announced while the jam is shown");
    assert!(on_host.announced().is_none(), "no pairing announced with it");

    found(&guest, NearbyService::Jam, &shown);
    assert!(guest.syncing.nearby_jams().is_empty(), "nothing listed outside Join a Jam");
    guest.syncing.jam_look(true);
    assert!(on_guest.looks_for(NearbyService::Jam) && !on_guest.looks());
    guest.told.changed.swap(0, Ordering::Relaxed);
    found(&guest, NearbyService::Jam, &shown);
    assert!(guest.told.changed.swap(0, Ordering::Relaxed) > 0, "Join a Jam hears its list changed");
    assert_eq!(guest.syncing.nearby_jams(), [NearbyJam { service: shown.name.clone(), host: "Pixel".into(), link }]);
    guest.syncing.nearby_lost(NearbyService::Jam, shown.name.clone());
    assert!(guest.syncing.nearby_jams().is_empty());
    found(&guest, NearbyService::Jam, &shown);
    guest.syncing.jam_look(false);
    assert!(!on_guest.looks_for(NearbyService::Jam) && guest.syncing.nearby_jams().is_empty(), "closed, it forgets them");

    host.syncing.jam_nearby(None);
    assert!(on_host.announced_as(NearbyService::Jam).is_none(), "withdrawn when the jam ends or stops being shown");
}

#[test]
fn a_paired_device_s_sync_tells_its_client_nothing_before_the_client_has_it() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    let told = Arc::new(Told::default());
    let tasks = pixel.tasks.clone();
    let again = Syncing::new(pixel.settings.clone(), Net::new(&hub, None), told.clone(), Reach::Computer, Box::new(move || tasks.clone() as Arc<dyn Tasks>));
    assert_eq!(told.changed.load(Ordering::Relaxed), 0, "nothing while it is made");
    assert_eq!(again.state(), SyncState::Connecting, "and it starts at once");
}

#[test]
fn an_edit_on_the_joining_device_survives_the_welcome() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://a.example")]);
    let phone = Device::new(&hub, Reach::Computer, vec![navidrome("b", "https://b.example")]);
    let both = [&desk, &phone];
    phone.syncing.pair_show("MacBook".into());
    settle(&both);
    let PairingView::Code { link, .. } = phone.syncing.pairing() else { panic!("code") };
    assert_eq!(desk.syncing.pair_take(link, Came::Camera, "Pixel".into()), None);
    settle(&both);
    desk.syncing.pair_confirm(true);
    phone.syncing.pair_join();
    // The local form finishes while the client supplies its capabilities
    // for the profiles in the welcome.
    let settings = phone.settings.clone();
    *phone.told.on_here.lock().unwrap() = Some(Box::new(move || {
        settings.change(|prefs| {
            let mut next = prefs.clone();
            next.servers[0].name = "Studio".into();
            next
        });
    }));
    settle(&both);
    assert_eq!(phone.syncing.pairing(), PairingView::Paired);
    assert_eq!(phone.names(), ["Studio", "Home"]);
    assert_eq!(desk.names(), phone.names());
}

#[test]
fn approval_before_the_words_are_shown_does_not_count() {
    let hub = Hub::new(NOW);
    let old = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let new = Device::new(&hub, Reach::Computer, vec![]);
    new.syncing.pair_show("MacBook".into());
    settle(&[&new]);
    let PairingView::Code { link, .. } = new.syncing.pairing() else { panic!("code") };
    old.syncing.pair_take(link, Came::Link, "Pixel".into());
    old.syncing.pair_confirm(true);
    settle(&[&old, &new]);
    new.syncing.pair_join();
    settle(&[&old, &new]);
    assert!(matches!(old.syncing.pairing(), PairingView::Confirm { .. }));
    assert!(!paired(&new.settings));
    let displayed = old.syncing.pairing();
    let other = Device::new(&hub, Reach::Computer, vec![]);
    other.syncing.pair_show("Another".into());
    settle(&[&other]);
    let PairingView::Code { link, .. } = other.syncing.pairing() else { panic!("code") };
    old.syncing.pair_take(link, Came::Link, "Pixel".into());
    settle(&[&old, &new, &other]);
    assert_eq!(old.syncing.pairing(), displayed, "an incoming link cannot replace a visible confirmation");
    let PairingView::Confirm { mut confirmation } = displayed.clone() else { panic!("confirmation") };
    confirmation.words.push("different".into());
    old.syncing.pair_confirm_displayed(confirmation, true);
    assert_eq!(old.syncing.pairing(), displayed);
    old.syncing.pair_confirm(false);
    settle(&[&old, &new]);
    assert!(paired(&new.settings) && !old.syncing.keeps_copy());
}

#[test]
fn sync_can_restart_without_disconnecting_a_jam() {
    struct Jam;
    impl JamRoom for Jam {
        fn heard(&self, _: JamHeard) {}
    }
    let hub = Hub::new(NOW);
    let a = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let b = Device::new(&hub, Reach::Computer, vec![]);
    pair(&a, &b);
    b.syncing.jam_open(crate::NORI_SERVER.into(), RoomName::random(), false, Arc::new(Jam));
    let c = Device::new(&hub, Reach::Computer, vec![]);
    c.syncing.pair_show("Tablet".into());
    settle(&[&a, &b, &c]);
    let PairingView::Code { link, .. } = c.syncing.pairing() else { panic!("code") };
    b.syncing.pair_take(link, Came::Link, "Mac".into());
    settle(&[&a, &b, &c]);
    assert!(matches!(b.syncing.pairing(), PairingView::Confirm { .. }));
    b.set_sync(false);
    assert!(matches!(b.syncing.pairing(), PairingView::Refused { reason: PairingRefused::SyncOff }));
    settle(&[&a, &b]);
    assert_eq!(b.net.open_sockets(), 1);
    b.set_sync(true);
    settle(&[&a, &b]);
    assert_eq!(b.syncing.state(), SyncState::Connected);
    assert!(b.syncing.jam_say(None, vec![1]));
    a.rename("Music");
    settle(&[&a, &b]);
    assert_eq!(b.names(), ["Music"]);
}

#[test]
fn pairing_expires_on_both_devices_without_a_server_close() {
    let hub = Hub::new(NOW);
    let old = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let new = Device::new(&hub, Reach::Computer, vec![]);
    new.syncing.pair_show("MacBook".into());
    settle(&[&old, &new]);
    let PairingView::Code { link, .. } = new.syncing.pairing() else { panic!("code") };
    assert_eq!(old.syncing.pair_take(link, Came::Camera, "Pixel".into()), None);
    settle(&[&old, &new]);
    new.syncing.pair_join();
    settle(&[&old, &new]);
    // Keep the sockets healthy while the code itself expires.
    for _ in 0..6 {
        old.tasks.pass(50 * S);
        new.tasks.pass(50 * S);
        settle(&[&old, &new]);
    }
    for device in [&old, &new] {
        device.tasks.settle();
        assert_eq!(device.syncing.pairing(), PairingView::Refused { reason: PairingRefused::Expired });
        assert_eq!(device.net.open_sockets(), 0);
    }
    old.syncing.pair_confirm(true);
    assert!(!paired(&old.settings));
    new.syncing.pair_show("MacBook".into());
    settle(&[&new]);
    assert!(matches!(new.syncing.pairing(), PairingView::Code { .. }));
}

#[test]
fn remove_device_rekeys_both_running_sessions_over_the_wire() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    let target = mac.syncing.devices()[0].device.clone();
    let opens = pixel.net.opened.load(Ordering::Relaxed);
    assert!(mac.syncing.remove_device(target.clone()));
    settle(&[&pixel, &mac]);
    assert!(mac.syncing.devices().is_empty() && pixel.syncing.devices().is_empty());
    let unpaired = |d: &Device| d.told.events.lock().unwrap().iter().filter(|e| **e == SyncEvent::Unpaired { name: "MacBook".into() }).count();
    assert_eq!((unpaired(&pixel), unpaired(&mac)), (1, 0), "the device removed is told who removed it");
    assert!(!mac.syncing.remove_device(target));
    assert_eq!(pixel.syncing.state(), SyncState::Idle);
    assert!(!pixel.paired());
    assert_eq!(pixel.net.open_sockets(), 0);
    assert_eq!(pixel.net.opened.load(Ordering::Relaxed), opens, "an unpaired device needs no new room");
    mac.rename("Private");
    settle(&[&pixel, &mac]);
    assert_eq!(pixel.names(), ["Home"]);
    assert_eq!(mac.names(), ["Private"]);
}

#[test]
fn deleting_a_profile_while_unpaired_cannot_remove_it_from_the_group_on_rejoining() {
    let hub = Hub::new(NOW);
    let music = navidrome("a", "https://music.example");
    let files = SavedServer { kind: nori_settings::settings::ServerKind::Local, id: "f".into(), name: "Files".into(), ..Default::default() };
    let mix = SavedServer { kind: nori_settings::settings::ServerKind::Group, id: "g".into(), name: "Mix".into(), members: vec![music.id.clone(), files.id.clone()], ..Default::default() };
    let desk = Device::new(&hub, Reach::Computer, vec![music, files, mix]);
    let phone = Device::new(&hub, Reach::Phone, vec![]);
    phone.syncing.foreground(true);
    pair(&desk, &phone);
    for shows_code in [true, false] {
        let target = desk.syncing.devices().into_iter().find(|d| d.online).unwrap().device;
        assert!(desk.syncing.remove_device(target));
        settle(&[&desk, &phone]);
        assert!(!phone.paired());
        phone.syncing.unpaired_seen();
        let saved = phone.settings.current().unwrap().servers;
        let files = saved.iter().find(|s| s.name == "Files").unwrap().id.clone();
        assert_eq!(phone.syncing.libraries_elsewhere(), [files.as_str()]);
        let home = saved.iter().find(|s| s.name == "Home").unwrap().id.clone();
        phone.settings.profile_remove(home).unwrap().unwrap();
        assert_eq!(phone.names(), ["Files", "Mix"]);
        phone.syncing.settings_changed();
        settle(&[&desk, &phone]);
        desk.told.events.lock().unwrap().clear();
        phone.told.events.lock().unwrap().clear();
        if shows_code { pair(&desk, &phone); } else { pair(&phone, &desk); }
        assert_eq!(desk.names(), ["Home", "Files", "Mix"]);
        assert_eq!(phone.names(), desk.names());
        for device in [&desk, &phone] {
            let saved = device.settings.current().unwrap().servers;
            let mix = saved.iter().find(|s| s.name == "Mix").unwrap().clone();
            let members = nori_settings::settings::group_members(saved, mix);
            assert_eq!(members.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Home", "Files"]);
        }
        assert!(phone.paired() && crate::imported_files(&phone.settings, &files));
        assert_eq!(phone.syncing.libraries_elsewhere(), [files.as_str()]);
        assert!(desk.syncing.libraries_elsewhere().is_empty());
    }
}

#[test]
fn the_unpaired_notice_stands_until_closed_through_restarts_and_pairing_again_clears_it() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    let unpair_pixel = || {
        pixel.told.events.lock().unwrap().clear();
        pair(&pixel, &mac);
        assert_eq!(pixel.syncing.state(), SyncState::Connected);
        assert!(pixel.syncing.keeps_copy() && pixel.paired());
        assert_eq!(pixel.syncing.unpaired_by(), None, "paired again: the notice went");
        let target = mac.syncing.devices()[0].device.clone();
        assert!(mac.syncing.remove_device(target));
        settle(&[&pixel, &mac]);
        assert_eq!((pixel.syncing.unpaired_by(), mac.syncing.unpaired_by()), (Some("MacBook".into()), None));
    };
    // Turning sync on reads the saved group, as a restart does.
    let restart = |on_between: bool| {
        pixel.set_sync(false);
        settle(&[&pixel, &mac]);
        if on_between {
            assert_eq!(pixel.syncing.unpaired_by(), Some("MacBook".into()), "kept while sync is off");
        }
        pixel.set_sync(true);
        settle(&[&pixel, &mac]);
    };
    unpair_pixel();
    // Upgrade an earlier copy which recorded the removal only in its pending notice.
    let mut old = crate::group::Kept::load(&pixel.settings).unwrap();
    old.unpaired = false; // Omitted by the old writer.
    pixel.settings.keep_app_value("syncGroup", serde_json::to_string(&old).unwrap());
    pixel.settings.writer.flush();
    let opened = pixel.net.opened.load(Ordering::Relaxed);
    restart(true);
    assert!(pixel.settings.app_blob("syncGroup").is_some());
    assert_eq!(pixel.net.opened.load(Ordering::Relaxed), opened);
    assert_eq!(pixel.syncing.state(), SyncState::Idle);
    assert_eq!(pixel.syncing.unpaired_by(), Some("MacBook".into()), "it stands until closed");
    // Pairing again clears it without closing it.
    unpair_pixel();
    pixel.syncing.unpaired_seen();
    assert_eq!(pixel.syncing.unpaired_by(), None);
    restart(false);
    assert_eq!(pixel.syncing.unpaired_by(), None, "closed stays closed");
    assert_eq!(pixel.syncing.state(), SyncState::Idle);
    assert!(!pixel.paired());
    // Closed while sync is off, too.
    unpair_pixel();
    pixel.set_sync(false);
    pixel.syncing.unpaired_seen();
    assert_eq!(pixel.syncing.unpaired_by(), None);
    pixel.set_sync(true);
    settle(&[&pixel, &mac]);
    assert_eq!(pixel.syncing.unpaired_by(), None);
}

#[test]
fn a_silent_network_failure_recovers_without_restarting_or_losing_an_edit() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let phone = Device::new(&hub, Reach::Phone, vec![]);
    phone.syncing.foreground(true);
    pair(&desk, &phone);
    let old = phone.net.opened.load(Ordering::Relaxed);
    phone.net.blackhole(true);
    phone.rename("Cellular");
    settle(&[&desk, &phone]);
    assert_eq!(desk.names(), ["Home"]);
    assert_eq!(phone.net.pings.load(Ordering::Relaxed), 1, "an edit probes a silent route immediately");
    phone.tasks.pass(Duration::from_millis(750));
    settle(&[&desk, &phone]);
    assert!(matches!(phone.syncing.state(), SyncState::Offline { .. }));
    assert!(!desk.syncing.devices()[0].online);
    phone.net.blackhole(false);
    phone.tasks.pass(Duration::from_millis(125));
    settle(&[&desk, &phone]);
    assert_eq!(phone.net.opened.load(Ordering::Relaxed), old + 1);
    assert_eq!(phone.syncing.state(), SyncState::Connected);
    assert_eq!(desk.names(), ["Cellular"]);
    assert_eq!(desk.syncing.devices().len(), 1);
}

#[test]
fn a_change_of_network_shortens_transport_backoff_and_resyncs_once() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let phone = Device::new(&hub, Reach::Phone, vec![]);
    phone.syncing.foreground(true);
    pair(&desk, &phone);
    for name in ["Train", "Tunnel", "Station"] {
        phone.net.drop_all();
        settle(&[&desk, &phone]);
        desk.rename(name);
        settle(&[&desk, &phone]);
        assert_ne!(phone.names(), [name]);
        let opened = phone.net.opened.load(Ordering::Relaxed);
        phone.syncing.network_back();
        phone.syncing.network_back();
        settle(&[&desk, &phone]);
        assert_eq!(phone.net.opened.load(Ordering::Relaxed), opened + 1);
        assert_eq!(phone.names(), [name]);
        assert_eq!(phone.net.open_sockets(), 1);
        assert!(desk.syncing.devices()[0].online);
    }
    assert!(phone.told.events.lock().unwrap().is_empty());
}

#[test]
fn a_phone_opened_again_checks_the_connection_it_held_in_the_background() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let phone = Device::new(&hub, Reach::Phone, vec![]);
    phone.syncing.foreground(true);
    pair(&desk, &phone);
    phone.syncing.foreground(false);
    phone.net.blackhole(true);
    phone.tasks.pass(60 * S);
    settle(&[&desk, &phone]);
    assert_eq!((phone.net.pings.load(Ordering::Relaxed), phone.syncing.state()), (0, SyncState::Connected), "paused in a pocket, nothing is sent and nothing noticed");
    let opened = phone.net.opened.load(Ordering::Relaxed);
    phone.syncing.foreground(true);
    phone.syncing.foreground(true);
    assert_eq!(phone.net.pings.load(Ordering::Relaxed), 1, "opening the app checks the connection once, at once");
    phone.tasks.pass(Duration::from_millis(750));
    settle(&[&desk, &phone]);
    phone.net.blackhole(false);
    phone.tasks.pass(Duration::from_millis(125));
    settle(&[&desk, &phone]);
    assert_eq!((phone.net.opened.load(Ordering::Relaxed), phone.syncing.state()), (opened + 1, SyncState::Connected), "connected again within a second of opening");
}

#[test]
fn acting_on_another_device_checks_a_silent_connection_wherever_the_phone_stands() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let phone = Device::new(&hub, Reach::Phone, vec![]);
    phone.syncing.foreground(true);
    pair(&desk, &phone);
    // Playing with the screen off, keep-alives ride on the audio's wakes: none comes in this test.
    phone.syncing.playing(true);
    phone.syncing.foreground(false);
    let opened = phone.net.opened.load(Ordering::Relaxed);
    phone.net.blackhole(true);
    phone.syncing.acted(None);
    phone.syncing.acted(None);
    assert_eq!(phone.net.pings.load(Ordering::Relaxed), 1);
    phone.tasks.pass(Duration::from_millis(750));
    settle(&[&desk, &phone]);
    assert!(matches!(phone.syncing.state(), SyncState::Offline { .. }), "the check ran out on a timer of its own");
    phone.net.blackhole(false);
    phone.tasks.pass(Duration::from_millis(125));
    settle(&[&desk, &phone]);
    assert_eq!((phone.net.opened.load(Ordering::Relaxed), phone.syncing.state()), (opened + 1, SyncState::Connected));

    // A connection waiting to try again does so at once.
    phone.net.drop_all();
    settle(&[&desk, &phone]);
    assert!(matches!(phone.syncing.state(), SyncState::Offline { .. }));
    phone.syncing.acted(None);
    settle(&[&desk, &phone]);
    assert_eq!(phone.syncing.state(), SyncState::Connected);
}

#[test]
fn an_idle_receiver_checks_its_old_socket_when_the_network_changes() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let phone = Device::new(&hub, Reach::Phone, vec![]);
    phone.syncing.foreground(true);
    pair(&desk, &phone);
    phone.net.blackhole(true);
    desk.rename("Away");
    settle(&[&desk, &phone]);
    assert_eq!(phone.names(), ["Home"]);
    phone.syncing.network_back();
    phone.syncing.network_back();
    assert_eq!(phone.net.pings.load(Ordering::Relaxed), 1);
    phone.tasks.pass(Duration::from_millis(750));
    settle(&[&desk, &phone]);
    phone.net.blackhole(false);
    phone.tasks.pass(Duration::from_millis(125));
    settle(&[&desk, &phone]);
    assert_eq!(phone.names(), ["Away"]);
    assert_eq!(phone.net.open_sockets(), 1);
}

#[test]
fn a_server_picked_before_pairing_is_the_groups_and_stays_while_it_has_devices() {
    const OWN: &str = "https://sync.example";
    let hub = Hub::new(NOW);
    let (old, new) = (Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]), Device::new(&hub, Reach::Computer, vec![]));
    assert_eq!(old.syncing.server_in_use(), ServerInUse { own: None, fixed: false }, "nori's to begin with");
    assert!(!old.syncing.use_server("my server".into()));
    assert_eq!(old.syncing.server_in_use().own, None, "no address changes nothing");
    for d in [&old, &new] {
        assert!(d.syncing.use_server("sync.example".into()));
    }
    assert_eq!(new.syncing.server_in_use(), ServerInUse { own: Some(OWN.into()), fixed: false });
    pair(&old, &new);
    let there = ServerInUse { own: Some(OWN.into()), fixed: true };
    assert_eq!((old.syncing.server_in_use(), new.syncing.server_in_use()), (there.clone(), there.clone()));
    assert!(old.syncing.use_server(String::new()));
    settle(&[&old, &new]);
    assert_eq!((old.syncing.server_in_use(), old.syncing.devices().len()), (there, 1), "the group stays where its devices are");
}

#[test]
fn a_legacy_group_reconnects_in_place_and_keeps_syncing() {
    let hub = Hub::new(NOW);
    let pixel = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&pixel, &mac);
    pixel.set_sync(false);
    settle(&[&pixel, &mac]);
    pixel.settings.writer.flush();
    let saved = || crate::packed::decode::<serde_json::Value>(&pixel.settings.app_blob("syncGroup").unwrap()).unwrap();
    // A socket still using the old name cannot reach the other device.
    pixel.net.elsewhere("sync.norifm.com", &Hub::new(NOW));
    let before = saved();
    let mut legacy = before.clone();
    legacy["group"]["server"] = "https://sync.norifm.com/".into();
    pixel.settings.keep_app_value("syncGroup", legacy.to_string());
    pixel.settings.writer.flush();
    pixel.set_sync(true);
    settle(&[&pixel, &mac]);
    pixel.settings.writer.flush();
    let after = saved();
    assert_eq!(after["group"]["server"], crate::NORI_SERVER);
    for field in ["key", "seed", "pins", "device", "keep"] {
        assert_eq!(after["group"][field], before["group"][field], "{field}");
    }
    assert_eq!(pixel.syncing.state(), SyncState::Connected);
    mac.rename("Updated");
    settle(&[&pixel, &mac]);
    assert_eq!(pixel.names(), ["Updated"]);
}

#[test]
fn a_device_left_alone_takes_its_group_to_the_server_picked() {
    let hub = Hub::new(NOW);
    let (old, new) = (Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]), Device::new(&hub, Reach::Computer, vec![]));
    pair(&old, &new);
    let room = |d: &Device| d.syncing.inner().running.as_ref().unwrap().paired.as_ref().map(|p| (p.session.server().to_string(), p.session.room()));
    old.syncing.reset();
    settle(&[&old, &new]);
    let (server, alone) = room(&old).unwrap();
    assert_eq!(server, crate::NORI_SERVER);
    assert!(hub.copy(&alone).is_some(), "its copy is kept there");
    assert!(old.syncing.use_server("https://sync.example".into()));
    settle(&[&old, &new]);
    let (server, now) = room(&old).unwrap();
    assert_eq!(server, "https://sync.example");
    assert!(now != alone && hub.copy(&alone).is_none(), "nothing stays on the server it left");
    assert!(hub.copy(&now).is_some() && old.syncing.keeps_copy());
    assert!(new.syncing.use_server("https://sync.example".into()));
    old.told.events.lock().unwrap().clear();
    pair(&old, &new);
    assert_eq!((old.syncing.server_in_use().own.as_deref(), old.syncing.devices().len()), (Some("https://sync.example"), 1));
}

#[test]
fn the_copy_turned_off_before_pairing_is_never_made() {
    let hub = Hub::new(NOW);
    let old = Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]);
    assert!(old.syncing.keeps_copy(), "on unless turned off");
    old.syncing.keep_copy(false);
    assert!(!old.syncing.keeps_copy());
    let new = Device::new(&hub, Reach::Computer, vec![]);
    new.syncing.pair_show("MacBook".into());
    settle(&[&old, &new]);
    let PairingView::Code { link, .. } = new.syncing.pairing() else { panic!("a code") };
    assert_eq!(old.syncing.pair_take(link, Came::Camera, "Pixel".into()), None);
    settle(&[&old, &new]);
    confirm_both(&old, &new, old.syncing.keeps_copy());
    let room = old.syncing.inner().running.as_ref().unwrap().paired.as_ref().unwrap().session.room();
    assert!(hub.copy(&room).is_none() && !new.syncing.keeps_copy());
}

#[test]
fn a_new_device_follows_the_server_picked_on_the_one_that_lets_it_in() {
    const OWN: &str = "https://sync.example";
    let hub = Hub::new(NOW);
    let (old, new) = (Device::new(&hub, Reach::Computer, vec![navidrome("a", "https://music.example")]), Device::new(&hub, Reach::Computer, vec![]));
    assert!(old.syncing.use_server(OWN.into()));
    assert_eq!(new.syncing.server_in_use().own, None, "fresh, its code names nori's");
    pair(&old, &new);
    for d in [&old, &new] {
        assert_eq!(d.syncing.server_in_use(), ServerInUse { own: Some(OWN.into()), fixed: true });
        assert_eq!(d.settings.current().unwrap().sync_server.as_deref(), Some(OWN), "and for a pairing after this one");
    }
}

/// A clock sample ages: a later one replaces it once it is surer, and the server is asked again once for
/// each ten minutes, answered better or not.
#[test]
fn an_old_clock_sample_gives_way_to_a_newer_one() {
    let mut clock = ServerClock { offset: 0, rtt_us: 20_000, at: 0, asked: 0 };
    assert!(!clock.asks(OLD_CLOCK_US) && clock.asks(OLD_CLOCK_US + 1), "asked again after ten minutes");
    assert!(!clock.asks(OLD_CLOCK_US + 2) && !clock.asks(2 * OLD_CLOCK_US), "and not with each word until it answers");
    assert!(clock.asks(2 * OLD_CLOCK_US + 2));
    assert!(clock.unsure_us(0) < 60_000 / 2 && clock.unsure_us(OLD_CLOCK_US) > 60_000 / 2, "a slower answer is the surer one by then");
}

#[test]
fn merged_profiles_are_not_deletions() {
    let mut prefs = StoredPrefs { active_server_id: "a".into(), ..StoredPrefs::default() };
    prefs.servers = ["a", "b", "c"].map(|id| navidrome(id, "https://music.example")).to_vec();
    let (after, told) = synced(&prefs, vec![prefs.servers[2].clone()], &[("a".into(), "b".into()), ("b".into(), "c".into())]);
    assert_eq!(after.active_server_id, "c");
    assert_eq!(told.active, ActiveProfile::Switched);
    assert!(told.removed.is_empty(), "downloads are deleted for every removed id");
}

#[test]
fn signing_in_after_pairing_merges_the_offline_peers_profile_immediately() {
    use crate::profile::tests::youtube;
    for added_later in [false, true] {
        let hub = Hub::new(NOW);
        let a = Device::new(&hub, Reach::Computer, vec![youtube("desk")]);
        let b = Device::new(&hub, Reach::Computer, if added_later { vec![] } else { vec![youtube("phone")] });
        pair(&a, &b);
        a.syncing.account_named("desk".into(), "account".into(), Some("Filip".into()));
        settle(&[&a, &b]);
        let imported = b.settings.current().unwrap().servers.into_iter().find(|s| s.id != "phone").unwrap().id;
        b.settings.update(|p| {
            p.active_server_id = imported.clone();
            if added_later {
                p.servers.push(youtube("phone"));
            }
        });
        let db = b.settings.app_db().unwrap();
        for id in [&imported, "phone"] {
            b.favorite(id, id);
        }
        // The profile watcher and the other device have not run since the sign-in.
        assert_eq!(b.syncing.signed_in("phone".into(), Some("account".into()), Some("Filip".into())), SignInCheck::Accepted);
        let prefs = b.settings.current().unwrap();
        assert_eq!(prefs.servers.len(), 1);
        assert_eq!(prefs.active_server_id, "phone");
        assert_eq!(prefs.servers[0].user, "Filip");
        assert_eq!(db.lock().query_row("SELECT count(*) FROM favorites_here WHERE server='phone'", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        settle(&[&a, &b]);
        assert_eq!(a.names(), ["YT"]);
        assert_eq!(b.names(), ["YT"]);
    }
}

#[test]
fn signing_in_to_a_session_set_aside_by_sync_reclaims_its_profile() {
    use crate::profile::tests::youtube;
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![youtube("desk")]);
    let phone = Device::new(&hub, Reach::Computer, vec![]);
    pair(&desk, &phone);
    let id = phone.settings.current().unwrap().active_server_id;
    phone.told.synced.lock().unwrap().clear();
    assert_eq!(phone.syncing.signed_in(id, Some("account".into()), Some("Ann".into())), SignInCheck::Accepted);
    assert!(phone.told.synced.lock().unwrap().is_empty(), "a sign-in alone must not reopen the player");
    settle(&[&desk, &phone]);
    let prefs = desk.settings.current().unwrap();
    assert!(prefs.active_server().unwrap().sync_off);
    assert_eq!(prefs.servers.len(), 2);
    assert_eq!(desk.syncing.signed_in("desk".into(), Some("account".into()), Some("Ann".into())), SignInCheck::Accepted);
    let prefs = desk.settings.current().unwrap();
    assert_eq!(prefs.servers.len(), 1);
    assert_eq!(prefs.active_server_id, "desk");
    assert_eq!(prefs.servers[0].user, "Ann");
    assert!(!prefs.servers[0].sync_off);
}

#[test]
fn sync_resumes_with_one_profile_even_if_the_last_sign_in_never_got_a_reply() {
    let provider = |id: &str| SavedServer {
        id: id.into(), kind: nori_settings::settings::ServerKind::Plugin { id: "another.provider".into() },
        user: "Ann".into(), ..Default::default()
    };
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![provider("desk")]);
    let phone = Device::new(&hub, Reach::Computer, vec![provider("phone")]);
    pair(&desk, &phone);
    desk.syncing.account_named("desk".into(), "account".into(), Some("Ann".into()));
    settle(&[&desk, &phone]);
    phone.syncing.shutdown();
    // An earlier client saved both verified identities without merging them.
    let mut kept = crate::group::Kept::load(&phone.settings).unwrap();
    kept.book.signed_in("phone", Some("account".into()), Some("Ann".into()), &kept.group.device);
    kept.save(&phone.settings);
    assert_eq!(phone.names().len(), 2);
    phone.syncing.settings_changed();
    let prefs = phone.settings.current().unwrap();
    assert_eq!(prefs.servers.len(), 1);
    assert_eq!(prefs.servers[0].id, "phone");
    assert_eq!(prefs.servers[0].user, "Ann");
    settle(&[&desk, &phone]);
    assert_eq!(desk.names().len(), 1);
    assert_eq!(phone.names().len(), 1);
}

#[test]
fn the_current_login_wins_a_merge_and_takes_what_was_done_in_the_other() {
    use crate::profile::tests::youtube;
    for downloaded in [false, true] {
        let hub = Hub::new(NOW);
        let a = Device::new(&hub, Reach::Computer, vec![youtube("own")]);
        let b = Device::new(&hub, Reach::Computer, vec![youtube("other")]);
        pair(&a, &b);
        let imported = a.settings.current().unwrap().servers.into_iter().find(|s| s.id != "own").unwrap().id;
        let sign_in = |id: &str| a.syncing.signed_in(id.into(), Some("UC1".into()), Some("Ann".into()));
        assert_eq!(sign_in("own"), SignInCheck::Accepted);
        a.settings.update(|p| p.servers.iter_mut().find(|s| s.id == "own").unwrap().user.clear());
        assert!(matches!(a.syncing.signed_in("own".into(), Some("UC2".into()), None), SignInCheck::OtherAccount { .. }));
        let db = a.settings.app_db().unwrap();
        a.favorite("own", "song");
        if downloaded {
            // The library makes the table when it opens; no library is open here.
            db.lock().execute_batch("CREATE TABLE IF NOT EXISTS downloads(server TEXT NOT NULL, id TEXT NOT NULL); INSERT INTO downloads VALUES('own', 'song')").unwrap();
        }
        assert_eq!(sign_in(&imported), SignInCheck::Accepted);
        settle(&[&a, &b]);
        let prefs = a.settings.current().unwrap();
        assert_eq!(prefs.active_server_id, imported);
        assert_eq!(prefs.active_server().unwrap().user, "Ann");
        let favorite: String = db.lock().query_row("SELECT server FROM favorites_here", [], |r| r.get(0)).unwrap();
        assert_eq!(favorite, imported);
        let removed: Vec<String> = a.told.synced.lock().unwrap().iter().flat_map(|s| s.removed.clone()).collect();
        if downloaded {
            assert!(prefs.servers.iter().any(|s| s.id == "own" && s.sync_off), "its downloads stay reachable");
            assert!(removed.is_empty());
        } else {
            assert_eq!(prefs.servers.len(), 1);
            assert_eq!(removed, ["own"], "the client clears what was cached for it");
        }
    }
}

#[test]
fn removal_can_be_retried_after_a_dropped_write_even_when_pings_work() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&desk, &mac);
    let target = desk.syncing.devices()[0].device.clone();
    // Like a relay past its first rate warning, ignore the write but answer the ping.
    desk.net.sleep(true);
    assert!(desk.syncing.remove_device(target.clone()));
    settle(&[&desk, &mac]);
    desk.net.sleep(false);
    assert!(!desk.syncing.remove_device(target.clone()));
    for _ in 0..61 {
        desk.tasks.pass(S);
        settle(&[&desk, &mac]);
    }
    assert_eq!(desk.syncing.devices().len(), 1);
    assert!(desk.syncing.remove_device(target));
    settle(&[&desk, &mac]);
    assert!(desk.syncing.devices().is_empty() && !mac.paired());
}

#[test]
fn removal_recovers_a_committed_handoff_after_losing_the_reply() {
    let hub = Hub::new(NOW);
    let desk = Device::new(&hub, Reach::Computer, vec![]);
    let mac = Device::new(&hub, Reach::Computer, vec![]);
    pair(&desk, &mac);
    let target = desk.syncing.devices()[0].device.clone();
    assert!(desk.syncing.remove_device(target));
    // The relay already committed. Deliver its pong but withhold the handoff.
    desk.net.sleep(true);
    settle(&[&desk, &mac]);
    assert!(!mac.paired());
    assert_eq!(desk.syncing.devices().len(), 1);
    desk.tasks.pass(Duration::from_micros(REMOVAL_WAIT_US as u64));
    desk.net.sleep(false);
    settle(&[&desk, &mac]);
    assert!(desk.syncing.devices().is_empty() && desk.paired());
    assert_eq!(desk.syncing.state(), SyncState::Connected);
}
