//! A session showing a device of mine that plays elsewhere: what its player and the system's media
//! controls show of it.

use nori_core::ItemKey;
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use nori_core::remote::{Announcement, Discovery, JamCall, Playing, Remote, RemoteMe, RemotePlayer, RemoteShown};
use nori_core::settings::ServerKind;
use nori_core::settings_store::Settings;
use nori_engine::testing::Virtual;
use nori_remote::wire::DeviceKind;

use super::patient::{Patient, Standing};
use super::test_card::Card;
use super::*;
use crate::player::Playback;

/// The test plugin's provider: a profile without a server, whose devices find each other on the LAN.
fn plugin() -> ServerKind {
    ServerKind::Plugin { id: nori_plugins::testing::FIXTURE.into() }
}

/// The kinds a device opens, with the test plugin installed under `dir`.
fn kinds(dir: &Path, settings: Arc<Settings>) -> Arc<nori_core::providers::Kinds> {
    let plugins = nori_plugins::open(dir.join("plugins"), settings, Arc::new(nori_plugins::testing::Quiet));
    plugins.install(&nori_plugins::testing::fixture("")).unwrap();
    plugins.turn(nori_plugins::testing::FIXTURE.into(), true);
    nori_core::providers::Kinds::with_plugins(plugins)
}

/// A device's mDNS: what it last announced.
#[derive(Default)]
struct Announced(Mutex<Option<Announcement>>, std::sync::Condvar);

impl Discovery for Announced {
    fn announce(&self, door: Option<Announcement>) {
        *self.0.lock().unwrap() = door;
        self.1.notify_all();
    }
    fn browse(&self, _: bool) {}
}

impl Announced {
    /// The door announced. It closes and opens again, on the sync's thread, as the group's key comes.
    fn door(&self) -> Announcement {
        let (door, _) = self.1.wait_timeout_while(self.0.lock().unwrap(), nori_testdir::STUCK, |door| door.is_none()).unwrap();
        door.clone().expect("the door is announced")
    }
}

struct Quiet;

struct Commands(mpsc::Sender<Op>);

impl RemotePlayer for Commands {
    fn stop_cast(&self) {}
    fn apply(&self, op: Op) {
        let _ = self.0.send(op);
    }
}

impl RemoteShown for Quiet {
    fn changed(&self) {}
    fn marks_changed(&self) {}
    fn jam_ended(&self, _: Option<String>) {}
    fn jam_called(&self, _: JamCall) {}
}

/// The phone, whose settings `settings` keep, of the group `sync` is in: playing song `a` of its queue,
/// controllable from my devices nearby; its door.
fn phone(dir: &Path, settings: Arc<Settings>, sync: Arc<nori_core::sync::Syncing>) -> (Arc<Remote>, Announcement, mpsc::Receiver<Op>) {
    let path = db_path(dir);
    let profile = settings.with_prefs(|p| p.servers[0].clone()).unwrap();
    let core = Core::new(path, profile.id.clone(), Arc::new(nori_core::queue::Session::new(settings.clone()))).unwrap();
    core.use_kinds(kinds(dir, settings));
    core.configure_profile(profile.clone()).unwrap();
    let client = Client::new(core, Patient::new(), Default::default());
    client.set_profile(nori_core::net_profile(&profile));
    client.session().register(vec![Song { id: "a".into(), title: "A".into(), duration: 200, ..Default::default() }]);
    client.session().set(vec![ItemKey::own("a")], Some(0), false, None);
    let door = Arc::new(Announced::default());
    let (send, commands) = mpsc::channel();
    let phone = Remote::with_tasks(client, RemoteMe { name: "Phone".into(), kind: DeviceKind::Phone }, Arc::new(Commands(send)), Arc::new(Quiet), Some(door.clone()), Some(sync), Standing::new());
    phone.clone().serve(true);
    phone.clone().played(Playing { playing: true, index: Some(0), ..Default::default() });
    let announced = door.door();
    (phone, announced, commands)
}

/// A paired phone whose player can report positions separately from receiving commands.
fn with_phone(check: impl FnOnce(&Session, &Arc<Remote>, mpsc::Receiver<Op>, mpsc::Receiver<()>)) {
    let (phone_dir, mac_dir) = (nori_testdir::TempDir::new("host-elsewhere-phone"), nori_testdir::TempDir::new("host-elsewhere-mac"));
    let phone_settings = Settings::new();
    let mut p = phone_settings.open(&db_path(phone_dir.path())).unwrap();
    (p.sync, p.servers, p.active_server_id) = (true, vec![SavedServer { id: "phone".into(), kind: plugin(), ..Default::default() }], "phone".into());
    phone_settings.put(p);
    let settings = Settings::new();
    let mut p = settings.open(&db_path(mac_dir.path())).unwrap();
    (p.remote_control, p.auto_fill, p.third_party_lookups, p.sync) = (true, None, false, true);
    settings.put(p);
    // One group, the Mac taking the phone's profile as its own.
    let (hub, sim) = (nori_sync::hub::Hub::real_time(), Arc::new(nori_tasks::Native::new("host-elsewhere-sync").unwrap()));
    let syncs = nori_sync::hub::grouped(&hub, &sim, &[&phone_settings, &settings]);
    let (phone, door, commands) = phone(phone_dir.path(), phone_settings, syncs[0].clone());
    let queue = Arc::new(nori_core::queue::Session::new(settings.clone()));
    let (said, heard) = mpsc::channel();
    let said = Mutex::new(said);
    let out: Out = Arc::new(move |s| {
        if matches!(s, Said::Remote) {
            let _ = said.lock().unwrap().send(());
        }
    });
    let profile = settings.with_prefs(|p| p.servers[0].clone()).unwrap();
    let open = Open { http: Patient::new(), kinds: kinds(mac_dir.path(), settings), discovery: Some(Arc::new(Announced::default())), out, tasks: Standing::new(), sync: Some(syncs[1].clone()), ..test_open(queue, mac_dir.path(), profile, Box::new(Card::new())) };
    let mac = Session::open_on(open, Virtual::default()).unwrap();
    let remote = mac.remote().expect("remote control is on");
    mac.in_sight(true);
    remote.lan_found("phone".into(), vec!["127.0.0.1".into()], door.port, door.txt);
    let until = Instant::now() + nori_testdir::STUCK;
    while !matches!(mac.playback(), Playback::There(_)) {
        heard.recv_timeout(until.saturating_duration_since(Instant::now())).expect("the Mac finds the phone playing");
    }

    check(&mac, &phone, commands, heard);
    mac.close();
    phone.stop();
}

/// An idle Mac in sight finds the phone playing and its player shows it; the system's media controls
/// (Now Playing, MPRIS) show nothing playing here. They speak for this device: macOS tells a Bluetooth
/// headset joined to both that the Mac plays, and the headset's pause and play for the Mac (sharing
/// itself between two sources) came back through them as the phone's pause and play.
#[test]
fn a_device_playing_elsewhere_is_not_shown_to_the_system_as_playing_here() {
    with_phone(|mac, _, _, _| {
        let shown = mac.now();
        assert_eq!((shown.state, shown.device.as_deref()), (State::Playing, Some("Phone")), "the player shows the phone playing");
        assert_eq!(nori_mpris::Controls::now(&**mac), nori_mpris::Now::default(), "the system is shown nothing playing here");
    });
}

#[test]
fn a_mirrored_queue_pick_jumps_only_on_the_playing_device() {
    with_phone(|mac, _, commands, _| {
        assert_eq!(mac.jump_at(0, 4_000), None);
        let op = commands.recv_timeout(nori_testdir::STUCK).expect("phone receives the jump");
        assert!(matches!(op, Op::Jump { index: 0, .. }), "got {op:?}");
        assert_eq!(mac.engine.status().state, State::Idle);
    });
}

#[test]
fn a_late_phone_report_does_not_pull_the_seekbar_back() {
    with_phone(|mac, phone, commands, heard| {
        mac.seek(15_000);
        mac.seek(20_000);
        let until = Instant::now() + nori_testdir::STUCK;
        for target in [15_000, 20_000] {
            let op = commands.recv_timeout(until.saturating_duration_since(Instant::now())).expect("phone receives the seek");
            assert!(matches!(op, Op::Seek { ms } if ms == target), "expected a seek to {target}, got {op:?}");
        }

        // The changing mix mark proves each report reached the Mac even if the playhead stays put.
        let report = |position_ms, mix_out| {
            phone.clone().played(Playing { playing: true, index: Some(0), position_ms, mix_out, ..Default::default() });
            while mac.now().mix_out.is_some() != mix_out.is_some() {
                heard.recv_timeout(until.saturating_duration_since(Instant::now())).expect("Mac receives the phone's report");
            }
        };
        let mix = Some(nori_remote::wire::MixRange { start_ms: 180_000, length_ms: 15_000 });
        report(15_000, mix);
        assert!((20_000..21_000).contains(&mac.now().position_now()), "still showing the last seek");
        report(20_000, None);
        report(5_000, mix);
        assert!((5_000..6_000).contains(&mac.now().position_now()), "a new seek on the phone takes effect");
    });
}

/// What a device's player showed: another device's playback, its state and its song.
type Showing = (bool, State, Option<String>);

/// What the player of the session `parts` shows.
fn showing(parts: &Arc<Parts>) -> Showing {
    let s = Handle::of(parts.clone());
    let now = s.now();
    (matches!(s.playback(), Playback::There(_)), now.state, now.song.map(|s| s.id).or_else(|| s.engine.status().id.map(|k| k.id)))
}

/// A device of the account with a session of its own: its engine on its own virtual clock, what its
/// sound card heard, and the notices that its remote changed with what its player showed at each.
struct Desk {
    s: Session,
    card: Card,
    time: nori_engine::testing::Stepper<super::test_card::Pull>,
    heard: mpsc::Receiver<()>,
    shown: Arc<Mutex<Vec<Showing>>>,
    door: Arc<Announced>,
    _dir: nori_testdir::TempDir,
}

/// Songs every device of the test keeps: the phone's two, at 440 Hz, and the Mac's own, at 880 Hz.
const SONGS: [(&str, f64); 3] = [("a", 440.0), ("b", 440.0), ("old", 880.0)];

/// The files of [`SONGS`], 30 s each.
fn song_files() -> [Vec<u8>; 3] {
    use nori_engine::testing::{sine, wav};
    SONGS.map(|(_, hz)| wav(44_100, &sine(44_100, hz, 30.0, 16_000.0)))
}

/// The data folders and settings of `n` devices, remote control and sync on, paired in one group: the
/// first brings one account on a server no one answers, the others take it as their own, so the devices
/// find each other on the LAN alone.
fn grouped(n: usize) -> Vec<(nori_testdir::TempDir, Arc<Settings>, Arc<nori_core::sync::Syncing>)> {
    let devices: Vec<(nori_testdir::TempDir, Arc<Settings>)> = (0..n)
        .map(|i| {
            let dir = nori_testdir::TempDir::new("host-elsewhere-desk");
            let settings = Settings::new();
            let mut p = settings.open(&db_path(dir.path())).unwrap();
            (p.remote_control, p.auto_fill, p.auto_mix, p.third_party_lookups, p.sync) = (true, None, nori_core::settings::AutoMixMode::Off, false, true);
            if i == 0 {
                let account = SavedServer { id: "ann".into(), url: "http://127.0.0.1:9".into(), user: "ann".into(), password: "pw".into(), ..Default::default() };
                (p.servers, p.active_server_id) = (vec![account], "ann".into());
            }
            settings.put(p);
            (dir, settings)
        })
        .collect();
    let (hub, sim) = (nori_sync::hub::Hub::real_time(), Arc::new(nori_tasks::Native::new("host-elsewhere-sync").unwrap()));
    let syncs = nori_sync::hub::grouped(&hub, &sim, &devices.iter().map(|(_, s)| s).collect::<Vec<_>>());
    devices.into_iter().zip(syncs).map(|((dir, settings), sync)| (dir, settings, sync)).collect()
}

/// A device named `name` of a group (`device`, from [`grouped`]) whose queue is `queue`, its songs
/// (`files`) downloaded.
fn desk(name: &str, kind: DeviceKind, device: (nori_testdir::TempDir, Arc<Settings>, Arc<nori_core::sync::Syncing>), queue: &[&str], files: &[Vec<u8>; 3]) -> Desk {
    use nori_engine::testing::Stepper;
    let (dir, settings, sync) = device;
    let session = Arc::new(nori_core::queue::Session::new(settings.clone()));
    let (said, heard) = mpsc::channel();
    let said = Mutex::new(said);
    let parts: Arc<std::sync::OnceLock<std::sync::Weak<Parts>>> = Arc::default();
    let shown: Arc<Mutex<Vec<Showing>>> = Arc::default();
    let out: Out = {
        let (parts, shown) = (parts.clone(), shown.clone());
        Arc::new(move |s| {
            if matches!(s, Said::Overridden) {
                let _ = said.lock().unwrap().send(());
            }
            if matches!(s, Said::Remote) {
                // Read as the notice is given: a state replaced before the test reads it is kept too.
                if let Some(p) = parts.get().and_then(std::sync::Weak::upgrade) {
                    shown.lock().unwrap().push(showing(&p));
                }
                let _ = said.lock().unwrap().send(());
            }
        })
    };
    let card = Card::new();
    let clock = Virtual::default();
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let profile = settings.with_prefs(|p| p.servers[0].clone()).unwrap();
    let door = Arc::new(Announced::default());
    let device = RemoteMe { name: name.into(), kind };
    let open = Open { http: Patient::new(), discovery: Some(door.clone()), out, tasks: Standing::new(), device, sync: Some(sync), ..test_open(session, dir.path(), profile, Box::new(card.clone())) };
    let s = Session::open_on(open, clock).unwrap();
    let _ = parts.set(s.weak());
    let songs: Vec<Song> = SONGS.iter().map(|(id, _)| Song { id: (*id).into(), title: id.to_uppercase(), duration: 30, suffix: "wav".into(), ..Default::default() }).collect();
    s.core.download_queue(songs.clone()).unwrap();
    s.core.download_settle(songs.iter().map(nori_core::Keyed::key).collect(), vec![true; songs.len()]).unwrap();
    for (song, file) in songs.iter().zip(files) {
        let path = s.store.as_ref().expect("a store").download_path(&s.core.download_name(&nori_core::Keyed::key(song)));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, file).unwrap();
    }
    s.core.session.register(songs);
    s.core.session.set(queue.iter().map(|id| ItemKey::own(*id)).collect(), Some(0), false, None);
    s.engine.queue_changed();
    Desk { s, card, time, heard, shown, door, _dir: dir }
}

impl Desk {
    /// Seconds of sound heard.
    fn secs(&self) -> f64 {
        self.card.secs()
    }

    /// The pitch of the last second heard; None before a second was.
    fn hz(&self) -> Option<f64> {
        (self.card.secs() >= 1.0).then(|| self.card.last_second_hz())
    }

    /// Waits for the remote's notices until `ready`, what the player showed at each kept in `shown`.
    fn until(&self, what: &str, shown: &mut Vec<Showing>, ready: impl Fn(&Desk) -> bool) {
        let until = Instant::now() + nori_testdir::STUCK;
        while !ready(self) {
            self.heard.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("{what}"));
        }
        shown.append(&mut self.shown.lock().unwrap());
    }

    fn follow(&self, phone: &Desk, shown: &mut Vec<Showing>) {
        let door = phone.door.door();
        self.s.in_sight(true);
        self.remote().lan_found("phone".into(), vec!["127.0.0.1".into()], door.port, door.txt);
        let mac_door = self.door.door();
        phone.remote().lan_found("mac".into(), vec!["127.0.0.1".into()], mac_door.port, mac_door.txt);
        self.until("the Mac finds the phone playing", shown, |m| matches!(m.s.playback(), Playback::There(_)) && m.s.now().state == State::Playing);
    }

    fn remote(&self) -> Arc<Remote> {
        self.s.remote().expect("remote control is on")
    }
}

/// The desktop scrolls several times before it processes another remote notice. Each
/// five-second section has its own pitch so a move of just the display cannot pass.
#[test]
fn wheel_seeks_reach_the_phones_audio_and_keep_its_automix_on_the_desktop() {
    use nori_engine::testing::{sine, wav};
    let mut files = song_files();
    let a: Vec<_> = (0..6).flat_map(|i| sine(44_100, 220.0 + 110.0 * i as f64, 5.0, 16_000.0)).collect();
    files[0] = wav(44_100, &a);
    let mut devices = grouped(2).into_iter();
    let phone = desk("Phone", DeviceKind::Phone, devices.next().unwrap(), &["a", "b"], &files);
    for (id, samples) in [("a", a), ("b", sine(44_100, 440.0, 30.0, 16_000.0))] {
        let mut analysis = nori_core::automix::analysis::Analyzer::new(44_100, 30_000);
        analysis.feed_interleaved(&samples, 2, |v| v as f32 / 32768.0);
        let id = ItemKey::own(id);
        let measured = phone.s.core.analysis_measure(&id, analysis).unwrap().expect("stored analysis");
        // A mix is shown once the rhythm model has read both ends. It has nothing to say about a sine.
        phone.s.core.analysis_read(&id, measured, &Default::default(), &Default::default()).unwrap().expect("stored");
    }
    phone.s.engine.play_at(0, 0);
    phone.time.run(Duration::from_millis(1500));
    assert!((phone.card.last_second_hz() - 220.0).abs() < 5.0);
    let mac = desk("Mac", DeviceKind::Desktop, devices.next().unwrap(), &["old"], &files);
    let mut shown = Vec::new();
    mac.follow(&phone, &mut shown);
    assert_eq!(mac.s.now().mix_out, None);

    // Only the phone enables AutoMix. A change of plan alone must reach the controller.
    phone.s.setting("autoMix", "DJ").unwrap();
    phone.time.clock.settle();
    let span = phone.s.now().mix_out.expect("the phone plans a into b");
    let marks = nori_engine::MixMarks::of(None, Some(span), 30_000);
    assert!(marks.out < 1.0, "a visible mix: {marks:?}");
    mac.until("the phone's plan reaches the Mac", &mut shown, |m| m.s.now().mix_marks() == marks);

    let mut playback = mac.s.playback();
    for (steps, hz) in [(&[1, 1, 1][..], 550.0), (&[-1, -1], 330.0)] {
        let mut target = 0;
        for &step in steps {
            let at = playback.mirrored().unwrap().position_ms();
            target = nori_core::stage::wheel_seek(at, step, 30_000);
            playback.seek(&mac.s, target);
        }
        let now = mac.s.now();
        assert!((target..target + 1000).contains(&now.position_now()));
        assert_eq!(now.mix_marks(), marks);

        // Delivery runs on the LAN's clock. Hold audio time until the engine takes the last seek: the
        // status shows it from the press on.
        let engine = phone.s.engine.clone();
        let pending = phone.time.clock.hang_while(move || engine.status().position_ms.abs_diff(target) > 250 || engine.presses_wait(), nori_testdir::STUCK);
        assert!(!pending.held(), "phone never sought to {target}");
        drop(pending);
        phone.time.run(Duration::from_millis(1500));
        let heard = phone.card.last_second_hz();
        assert!((heard - hz).abs() < 5.0, "seek to {target} ms played {heard} Hz instead of {hz} Hz");
    }

    phone.s.next();
    phone.time.run(Duration::from_secs(2));
    mac.until("the Mac follows the phone to b", &mut shown, |m| m.s.now().index == Some(1));
    assert_eq!(mac.s.now().mix_out, None, "the last song has no outgoing mix");
    assert_eq!(mac.secs(), 0.0, "the controller stays silent");
    mac.s.close();
    phone.s.close();
}

/// The phone plays song `a`; a Mac whose saved queue holds its own old song opens and finds it. Play
/// pressed on the Mac, as the controls of the phone it shows, or picking the Mac to play here: one
/// device plays the phone's song and is heard, the other shows it, and the Mac's player never shows the
/// music stopping on the way (#90).
#[test]
fn play_on_a_newly_opened_device_plays_one_device() {
    let files = song_files();
    for here in [false, true] {
        let mut devices = grouped(2).into_iter();
        let phone = desk("Phone", DeviceKind::Phone, devices.next().unwrap(), &["a", "b"], &files);
        phone.s.engine.play_at(0, 0);
        assert!(phone.time.until(Duration::from_secs(5), || phone.hz().is_some_and(|hz| (hz - 440.0).abs() < 5.0)), "the phone plays a: {:?}", phone.hz());
        let mac = desk("Mac", DeviceKind::Desktop, devices.next().unwrap(), &["old"], &files);
        let mut shown = Vec::new();
        mac.follow(&phone, &mut shown);
        let phone_before = phone.secs();
        assert!(phone.time.until(Duration::from_secs(5), || phone.secs() >= phone_before + 2.0), "the phone plays on once the Mac opened");

        let (player, listener) = if here {
            phone.s.seek(15_000);
            mac.remote().pick(None);
            mac.until("the Mac plays the phone's song", &mut shown, |m| matches!(m.s.playback(), Playback::Here) && m.s.engine.status().state == State::Playing);
            assert!(mac.time.until(Duration::from_secs(5), || mac.hz().is_some_and(|hz| (hz - 440.0).abs() < 5.0)), "the Mac plays a: {:?}", mac.hz());
            assert!(mac.s.now().position_ms >= 15_000, "a handoff immediately after a seek starts at the new position");
            ((&mac, "the Mac"), (&phone, "the phone"))
        } else {
            mac.s.resume();
            ((&phone, "the phone"), (&mac, "the Mac"))
        };
        let ((player, playing), (listener, listening)) = (player, listener);
        // The phone's state after this, seen on the Mac, follows whatever the press did.
        let seen = player.secs();
        assert!(player.time.until(Duration::from_secs(5), || player.secs() >= seen + 2.0), "{playing} plays on");
        // A pause fades out first.
        listener.time.run(Duration::from_secs(1));
        let quiet = listener.secs();
        listener.time.run(Duration::from_secs(2));
        assert_eq!(listener.secs(), quiet, "{listening} is silent");
        if !here {
            phone.s.seek(20_000);
            phone.time.run(Duration::from_secs(1));
            mac.until("the Mac shows the phone's seek", &mut shown, |m| matches!(m.s.playback(), Playback::There(_)) && m.s.now().position_ms >= 20_000);
            assert!(mac.hz().is_none(), "the Mac's own old song is not heard: {} s at {:?} Hz", mac.secs(), mac.hz());
        } else {
            phone.until("the phone shows the Mac playing", &mut Vec::new(), |p| matches!(p.s.playback(), Playback::There(_)) && p.s.now().state == State::Playing);
        }
        let first = shown.iter().position(|(_, s, _)| *s == State::Playing).expect("shown playing");
        assert!(shown[first..].iter().all(|(_, s, _)| *s == State::Playing), "here={here}: the Mac's player showed (there, state) {shown:?}");
        mac.s.close();
        phone.s.close();
    }
}

/// AutoMix and autoplay set over the queue of the phone the Mac controls are the phone's: its player follows
/// them, and the Mac keeps its own.
#[test]
fn the_queues_settings_are_those_of_the_device_playing_it() {
    use nori_core::settings_model::{queue_modes, QueueModes};
    let files = song_files();
    let mut devices = grouped(2).into_iter();
    let phone = desk("Phone", DeviceKind::Phone, devices.next().unwrap(), &["a", "b"], &files);
    let mac = desk("Mac", DeviceKind::Desktop, devices.next().unwrap(), &["old"], &files);
    let modes = |auto_mix: &str, auto_fill: &str| QueueModes { auto_mix: auto_mix.into(), auto_fill: auto_fill.into() };
    for d in [&phone, &mac] {
        d.s.queue_setting("autoMix", "OFF");
        d.s.queue_setting("autoFill", "OFF");
        assert_eq!(d.s.queue_modes(), Some(modes("OFF", "OFF")));
    }
    phone.s.engine.play_at(0, 0);
    assert!(phone.time.until(Duration::from_secs(5), || phone.hz().is_some()), "the phone plays");
    mac.follow(&phone, &mut Vec::new());

    mac.s.queue_setting("autoMix", "DJ");
    mac.s.queue_setting("autoFill", "SONGS");
    assert_eq!(mac.s.queue_modes(), Some(modes("DJ", "SONGS")), "shown at once");
    let own = |d: &Desk| d.s.core.session.settings.prefs(queue_modes);
    phone.until("the phone took both", &mut Vec::new(), |p| own(p) == modes("DJ", "SONGS"));
    assert_eq!(own(&mac), modes("OFF", "OFF"), "the Mac's own stay");
    mac.s.close();
    phone.s.close();
}

/// A paused queue received here must stay silent even if this player was
/// playing a different song or had reached the end of its previous queue.
#[test]
fn a_paused_handoff_waits_for_play_on_the_receiving_device() {
    let files = song_files();
    for ended in [false, true] {
        let mut devices = grouped(2).into_iter();
        let mac = desk("Mac", DeviceKind::Desktop, devices.next().unwrap(), &["old"], &files);
        mac.s.engine.play_at(0, if ended { 28_000 } else { 0 });
        assert!(mac.time.until(Duration::from_secs(5), || mac.hz().is_some()));
        if ended {
            assert!(mac.time.until(Duration::from_secs(5), || mac.s.engine.status().state == State::Ended));
        }
        let song = mac.s.core.session.song(&ItemKey::own("a")).unwrap();
        mac.s.replace(vec![song.clone()], 0, 9_000, false, None, false, 0, None);
        mac.time.run(Duration::from_millis(100));
        let quiet = mac.secs();
        mac.time.run(Duration::from_secs(2));
        assert_eq!(mac.secs(), quiet, "the paused transfer played (previous queue ended={ended})");
        assert_eq!(mac.s.engine.status().position_now(), 9_000);
        // Even a small correction to a paused song matters. A second occurrence
        // is a distinct queue entry, with its own start position.
        mac.s.replace(vec![song.clone(), song], 1, 9_650, false, None, false, 0, None);
        mac.time.run(Duration::from_secs(1));
        assert_eq!(mac.secs(), quiet);
        let held = mac.s.engine.status();
        assert_eq!((held.state, held.index, held.position_now()), (State::Paused, Some(1), 9_650));
        mac.s.resume();
        assert!(mac.time.until(Duration::from_secs(5), || mac.hz().is_some_and(|hz| (hz - 440.0).abs() < 5.0)));
        mac.s.close();
    }
}

/// A device's mDNS: whether it last looked for other doors.
#[derive(Default)]
struct Browsing(std::sync::atomic::AtomicBool);

impl Discovery for Browsing {
    fn announce(&self, _: Option<Announcement>) {}
    fn browse(&self, on: bool) {
        self.0.store(on, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Remote control turned on while the app is out of sight: the remote starts as out of sight, so it
/// neither looks for doors nor serves the relay past the long pause.
#[test]
fn a_remote_made_out_of_sight_starts_out_of_sight() {
    let dir = nori_testdir::TempDir::new("host-hidden-remote");
    let settings = Settings::new();
    let profile = SavedServer { id: "desk".into(), url: "http://127.0.0.1:9".into(), user: "ann".into(), password: "pw".into(), ..Default::default() };
    let mut p = settings.open(&db_path(dir.path())).unwrap();
    (p.remote_control, p.auto_fill, p.third_party_lookups) = (false, None, false);
    (p.sync, p.servers, p.active_server_id) = (true, vec![profile.clone()], profile.id.clone());
    settings.put(p);
    // Another device to look for: alone, it never looks.
    let other_dir = nori_testdir::TempDir::new("host-hidden-remote-other");
    let other = Settings::new();
    let mut p = other.open(&db_path(other_dir.path())).unwrap();
    p.sync = true;
    other.put(p);
    let (hub, sim) = (nori_sync::hub::Hub::real_time(), Arc::new(nori_tasks::Native::new("hidden-remote-sync").unwrap()));
    let syncs = nori_sync::hub::grouped(&hub, &sim, &[&settings, &other]);
    let queue = Arc::new(nori_core::queue::Session::new(settings));
    let browsing = Arc::new(Browsing::default());
    let open = Open { http: Patient::new(), discovery: Some(browsing.clone()), tasks: Standing::new(), sync: Some(syncs[0].clone()), ..test_open(queue, dir.path(), profile, Box::new(Card::new())) };
    let s = Session::open_on(open, Virtual::default()).unwrap();
    s.in_sight(false);
    s.setting("remoteControl", "true").expect("a setting");
    assert!(s.remote().is_some(), "remote control is on");
    assert!(!browsing.0.load(std::sync::atomic::Ordering::Relaxed), "looks for doors out of sight");
    s.in_sight(true);
    assert!(browsing.0.load(std::sync::atomic::Ordering::Relaxed), "in sight, it looks");
    s.close();
}

/// What a session's queue shows of itself: its songs, the current one, those added by hand and the
/// previous queue's length.
fn queue_of(d: &Desk) -> (Vec<String>, i32, Vec<u32>, Option<u32>) {
    let q = d.s.queue_shown(None);
    (q.songs.iter().map(|s| s.id.clone()).collect(), q.view.index, q.view.queued, q.previous.map(|p| p.songs))
}

/// Restores the queue `d` offers, once the double click it could be part of is over.
fn restore(d: &Desk) {
    let id = d.s.queue_shown(None).previous.expect("a previous queue").id;
    while (0..600).contains(&(nori_core::db::now_ms() - id)) {
        std::thread::sleep(Duration::from_millis(20));
    }
    d.s.restore_previous(id);
    // Loading runs on the host executor. A paused engine can advance through its entire
    // virtual timeout before that task has had a turn. Wait for it to submit the change.
    if matches!(d.s.playback(), Playback::Here) {
        let until = Instant::now() + nori_testdir::STUCK;
        while d.s.core.previous_id() == Some(id) {
            assert!(Instant::now() < until, "restore has not finished");
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(d.s.plays.lock());
    }
}

/// A song tapped by accident replaces a hand-built queue. Restore plays it on from where it was, the
/// tapped song's queue can be gone back to, and paused music stays paused.
#[test]
fn a_replaced_queue_plays_on_where_it_was() {
    let files = song_files();
    let d = desk("Mac", DeviceKind::Desktop, grouped(2).remove(0), &["a", "b"], &files);
    let song = |id: &str| d.s.core.session.song(&ItemKey::own(id)).unwrap();
    let queue = |ids: &[&str], at, by_hand: &[u32], previous| (ids.iter().map(|s| s.to_string()).collect::<Vec<_>>(), at, by_hand.to_vec(), previous);
    d.s.enqueue(vec![song("b")], true);
    d.s.engine.play_at(0, 12_000);
    assert!(d.time.until(Duration::from_secs(5), || d.hz().is_some_and(|hz| (hz - 440.0).abs() < 5.0)));
    d.s.play(vec![song("old")], 0, false, None);
    assert_eq!(queue_of(&d), queue(&["old"], 0, &[], Some(3)));
    assert!(d.time.until(Duration::from_secs(5), || (d.card.last_second_hz() - 880.0).abs() < 5.0), "the tapped song plays");

    // Where a queue was left, as it is kept. The engine's status runs on by the wall clock, which the test's
    // clock is ahead of, so two readings of it can't be compared.
    let kept_at = || {
        let id = d.s.core.previous_queue().unwrap().id;
        d.s.core.previous_load(id).unwrap().unwrap().position_ms as i64
    };
    let was = kept_at();
    assert!((12_000..16_000).contains(&was), "{was}");
    restore(&d);
    assert!(d.time.until(Duration::from_secs(5), || queue_of(&d).0.len() == 3));
    assert_eq!(queue_of(&d), queue(&["a", "b", "b"], 0, &[1], Some(1)));
    assert!(d.time.until(Duration::from_secs(5), || (d.card.last_second_hz() - 440.0).abs() < 5.0));
    let st = d.s.engine.status();
    assert!(st.state == State::Playing && (was..was + 6_000).contains(&st.position_now()), "at {} from {was}", st.position_now());

    // Paused, the other one comes back paused at its place.
    let left_at = kept_at();
    d.s.halt();
    assert!(d.time.until(Duration::from_secs(5), || d.s.engine.status().state == State::Paused));
    restore(&d);
    assert!(d.time.until(Duration::from_secs(5), || queue_of(&d).0.len() == 1));
    d.time.run(Duration::from_secs(1));
    let quiet = d.secs();
    d.time.run(Duration::from_secs(2));
    assert_eq!((d.secs(), d.s.engine.status().state), (quiet, State::Paused));
    let at = d.s.engine.status().position_now();
    assert_eq!(at, left_at, "where it was left");
    assert_eq!(queue_of(&d).3, Some(3), "and back again");

    // Tapped in another list, the song playing goes on, and does again as its queue comes back.
    restore(&d);
    let waits_at_a = || d.s.engine.status_with(|s| s.id == Some(ItemKey::own("a")) && s.state == State::Paused);
    assert!(d.time.until(Duration::from_secs(5), || queue_of(&d).0.len() == 3 && waits_at_a()));
    let at = d.s.engine.status().position_now();
    assert!(d.s.keep_playing(vec![song("a"), song("old")], 0, None));
    assert_eq!(queue_of(&d), queue(&["a", "old"], 0, &[], Some(3)));
    restore(&d);
    assert!(d.time.until(Duration::from_secs(5), || queue_of(&d).0.len() == 3));
    assert_eq!((d.s.engine.status().position_now(), d.s.engine.status().state), (at, State::Paused));

    // A separate play of the same song has its own position.
    d.s.play(vec![song("old")], 0, false, None);
    assert!(d.time.until(Duration::from_secs(5), || d.s.engine.status().id == Some(ItemKey::own("old"))));
    d.s.play(vec![song("a")], 0, false, None);
    assert!(d.time.until(Duration::from_secs(5), || d.s.engine.status().id == Some(ItemKey::own("a"))));
    d.s.halt();
    assert!(d.time.until(Duration::from_secs(5), waits_at_a));
    // Pause is visible before the last 150 ms of the fade have been heard.
    d.time.run(Duration::from_secs(1));
    let independent = d.s.engine.status().position_now();
    assert!(independent < at);
    restore(&d);
    assert!(d.time.until(Duration::from_secs(5), || queue_of(&d).0.len() == 3 && waits_at_a() && d.s.engine.status().position_now() == at));
    restore(&d);
    assert!(d.time.until(Duration::from_secs(5), || queue_of(&d).0.len() == 1 && waits_at_a() && d.s.engine.status().position_now() == independent), "queue {:?} at {} expected {independent}, original {at}", queue_of(&d), d.s.engine.status().position_now());
    d.s.close();
}

#[test]
fn a_handed_queue_on_the_same_song_has_its_own_position() {
    let d = desk("Mac", DeviceKind::Desktop, grouped(2).remove(0), &["a"], &song_files());
    let a = d.s.core.session.song(&ItemKey::own("a")).unwrap();
    d.s.enqueue(vec![a.clone()], true);
    let paused_at = |ms| d.s.engine.status_with(|s| s.state == State::Paused && s.seq.is_some() && s.position_now() == ms);
    d.s.engine.park_at(0, 12_000);
    assert!(d.time.until(Duration::from_secs(5), || paused_at(12_000)));
    d.s.replace(vec![a], 0, 3_000, false, None, false, 0, None);
    assert!(d.time.until(Duration::from_secs(5), || paused_at(3_000)));
    restore(&d);
    assert!(d.time.until(Duration::from_secs(5), || paused_at(12_000)));
    assert_eq!(queue_of(&d).1, 0);
    restore(&d);
    assert!(d.time.until(Duration::from_secs(5), || paused_at(3_000)));
    d.s.close();
}

/// The previous queue stays with the device that played it: one controlling it shows and restores that
/// device's, never its own, and a queue handed over replaces one like any other.
#[test]
fn the_previous_queue_is_the_one_of_the_device_playing() {
    let files = song_files();
    let mut devices = grouped(2).into_iter();
    let phone = desk("Phone", DeviceKind::Phone, devices.next().unwrap(), &["a"], &files);
    let mac = desk("Mac", DeviceKind::Desktop, devices.next().unwrap(), &["old"], &files);
    let song = |d: &Desk, id: &str| d.s.core.session.song(&ItemKey::own(id)).unwrap();
    // The Mac has one of its own from before. It is not played for that: the phone would hear of it and
    // follow the Mac, adding its songs there.
    mac.s.enqueue(vec![song(&mac, "b")], false);
    mac.s.core.queue_replaced_at(None, 0, &[], false);
    mac.s.core.session.set(vec![ItemKey::own("old")], Some(0), false, None);
    mac.s.engine.queue_changed();
    assert_eq!(queue_of(&mac).3, Some(2));

    phone.s.enqueue(vec![song(&phone, "b"), song(&phone, "old")], false);
    phone.s.engine.play_at(0, 0);
    assert!(phone.time.until(Duration::from_secs(5), || phone.hz().is_some()), "the phone plays");
    mac.follow(&phone, &mut Vec::new());
    assert_eq!(queue_of(&mac).3, None, "the phone has none");

    mac.s.play(vec![song(&mac, "old")], 0, false, None);
    mac.until("the phone's queue is replaced from the Mac", &mut Vec::new(), |m| queue_of(m).3 == Some(3));
    assert_eq!(queue_of(&phone).3, Some(3));
    restore(&mac);
    mac.until("the phone's queue is back", &mut Vec::new(), |m| queue_of(m).0 == ["a", "b", "old"]);
    assert_eq!(queue_of(&phone).2, [1, 2], "with its marks");
    assert_eq!(mac.s.core.previous_queue().map(|p| p.songs), Some(2), "the Mac's own stays");
    mac.s.close();
    phone.s.close();
}
