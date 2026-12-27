//! Device control over a fake platform Bluetooth, with a real plugin (fixture/src/headphones.rs):
//! watching only while a plugin reaches devices, offering a device to the plugins its filter lets
//! reach it, RFCOMM and GATT both ways, and what nori shows of it.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};

use nori_plugins::testing::fixture;
use nori_plugins::{output_device, Battery, Bluetooth, BtDevice, BtFailure, Noise, Plugins, Side, Value};
use nori_tasks::{Native, Tasks};
use nori_testdir::STUCK;

const ID: &str = "fm.nori.test.headphones";
const SPP: &str = "00001101-0000-1000-8000-00805f9b34fb";
const LEVEL: &str = "00002a19-0000-1000-8000-00805f9b34fb";

fn device(id: &str, name: &str) -> BtDevice {
    BtDevice { id: id.into(), name: name.into(), services: vec![SPP.into()], vendor: Some(0x0a12), product: None }
}

/// Headphones answering the fixture's protocol, and what the host asked of it.
#[derive(Default)]
struct Fake {
    plugins: OnceLock<Weak<Plugins>>,
    devices: Vec<BtDevice>,
    /// Those connecting after the host asked.
    later: Mutex<Vec<BtDevice>>,
    /// The platform tells of connected devices as soon as it is watched, as macOS does.
    tells_at_once: bool,
    watching: Mutex<Vec<bool>>,
    /// Links opened: (link, device, what).
    opened: Mutex<Vec<(u64, String, String)>>,
    closed: (Mutex<Vec<u64>>, Condvar),
    /// The device's state: left, right, noise.
    buds: Mutex<[u8; 3]>,
    /// Those in `later` are connected, though nothing said so.
    unannounced: Mutex<bool>,
    /// How many RFCOMM connections are refused before one opens.
    refusals: Mutex<u32>,
    /// The device disconnects as the next GATT link opens, the last step of the fixture's `handles`.
    goes_while_opening: Mutex<bool>,
}

impl Fake {
    fn host(&self) -> Arc<Plugins> {
        self.plugins.get().and_then(Weak::upgrade).unwrap()
    }

    fn link(&self, what: &str) -> u64 {
        self.opened.lock().unwrap().iter().find(|(_, _, w)| w == what).map(|o| o.0).unwrap()
    }
}

impl Bluetooth for Fake {
    fn watch(&self, on: bool) {
        self.watching.lock().unwrap().push(on);
        if on && self.tells_at_once {
            self.devices.iter().for_each(|d| self.host().bluetooth_connected(d.clone()));
        }
    }
    fn connected(&self) -> Vec<BtDevice> {
        let unannounced = if *self.unannounced.lock().unwrap() { self.later.lock().unwrap().clone() } else { Vec::new() };
        [self.devices.clone(), unannounced].concat()
    }
    fn rfcomm(&self, link: u64, device: String, service: String) -> Result<(), BtFailure> {
        let known = |list: &[BtDevice]| list.iter().any(|d| d.id == device && d.services.contains(&service));
        if !known(&self.devices) && !known(&self.later.lock().unwrap()) {
            return Err(BtFailure::NotFound);
        }
        let mut refusals = self.refusals.lock().unwrap();
        if *refusals > 0 {
            *refusals -= 1;
            return Err(BtFailure::Failed { detail: "not ready".into() });
        }
        drop(refusals);
        self.opened.lock().unwrap().push((link, device, format!("rfcomm {service}")));
        Ok(())
    }
    fn rfcomm_write(&self, link: u64, bytes: Vec<u8>) -> Result<(), BtFailure> {
        let frame = {
            let mut b = self.buds.lock().unwrap();
            if let [b'N', n] = bytes[..] {
                b[2] = n;
            }
            b.to_vec()
        };
        // The answer comes as the write returns, before the plugin reads.
        self.host().bluetooth_heard(link, String::new(), frame);
        Ok(())
    }
    fn gatt(&self, link: u64, device: String) -> Result<(), BtFailure> {
        if std::mem::take(&mut *self.goes_while_opening.lock().unwrap()) {
            self.host().bluetooth_disconnected(device.clone());
        }
        self.opened.lock().unwrap().push((link, device, "gatt".into()));
        Ok(())
    }
    fn gatt_mtu(&self, _: u64) -> u16 {
        185
    }
    fn gatt_services(&self, _: u64) -> Vec<String> {
        vec!["0000180f-0000-1000-8000-00805f9b34fb".into()]
    }
    fn gatt_read(&self, _: u64, _: String, characteristic: String) -> Result<Vec<u8>, BtFailure> {
        if characteristic == LEVEL { Ok(vec![90]) } else { Err(BtFailure::NotFound) }
    }
    fn gatt_write(&self, _: u64, _: String, _: String, _: Vec<u8>, _: bool) -> Result<(), BtFailure> {
        Ok(())
    }
    fn gatt_notify(&self, link: u64, _: String, characteristic: String, on: bool) -> Result<(), BtFailure> {
        self.opened.lock().unwrap().push((link, String::new(), format!("notify {characteristic} {on}")));
        Ok(())
    }
    fn close(&self, link: u64) {
        self.closed.0.lock().unwrap().push(link);
        self.closed.1.notify_all();
    }
}

/// Counts what the host says changed, and the plugin's notices.
#[derive(Default)]
struct Session {
    changes: (Mutex<u32>, Condvar),
    notices: Mutex<HashMap<String, Vec<String>>>,
    /// Each notice's words, in order.
    said: Mutex<Vec<String>>,
}

impl Session {
    /// Waits, change by change, until `f` holds.
    fn until(&self, what: &str, f: impl Fn() -> bool) {
        let (n, came) = &self.changes;
        let mut seen = n.lock().unwrap();
        while !f() {
            let (s, t) = came.wait_timeout(seen, STUCK).unwrap();
            seen = s;
            if t.timed_out() && !f() {
                drop(seen);
                panic!("{what}");
            }
        }
    }

    fn notice(&self, words: &str) -> Option<Vec<String>> {
        self.notices.lock().unwrap().get(words).cloned()
    }

    fn poke(&self) {
        *self.changes.0.lock().unwrap() += 1;
        self.changes.1.notify_all();
    }
}

impl Side for Session {
    fn stored(&self, _: &str) -> Option<Value> {
        None
    }
    fn effective(&self, _: &str) -> Option<Value> {
        None
    }
    fn laid(&self, _: &str) {}
    fn status(&self, _: &str, _: &str, _: &str, _: &[String]) {}
    fn shown(&self, _: &str, _: &str, _: bool, _: bool) {}
    fn notice(&self, _: &str, _: bool, words: &str, args: &[String]) {
        self.notices.lock().unwrap().insert(words.into(), args.to_vec());
        self.said.lock().unwrap().push(words.into());
        self.poke();
    }
    fn devices_changed(&self) {
        self.poke();
    }
}

fn open(name: &str, devices: Vec<BtDevice>) -> (nori_testdir::TempDir, Arc<Session>, Arc<Fake>, Arc<Plugins>) {
    open_hearing(name, devices, false)
}

/// The host's timers on a clock the test moves; before the plugin is installed.
fn clocked(plugins: &Plugins) -> Arc<Native> {
    let clock = Arc::new(Native::simulated("plugin-clock", 0).unwrap());
    plugins.use_tasks(clock.clone());
    clock
}

/// Runs the host's timers and the plugin's calls, moving the clock from timer to timer, until `done`.
fn run_until(clock: &Native, plugins: &Plugins, what: &str, done: impl Fn() -> bool) {
    loop {
        settle(clock, plugins);
        if done() {
            return;
        }
        assert!(clock.now_us() < 30 * 60 * 1_000_000, "waited half an hour for {what}");
        assert!(clock.advance(), "nothing more will happen: waited for {what}");
    }
}

/// Lets the host's tasks run and the plugin answer what they asked of it.
fn settle(clock: &Native, plugins: &Plugins) {
    clock.settle();
    if let Some(w) = plugins.worker(ID) {
        assert_eq!(nori_tasks::block_on(w.call(|_, _| Ok(1))), Some(1));
    }
    clock.settle();
}

/// With `outputs`, the fake is how the client hears output devices connect, as BlueZ is on Linux.
fn open_hearing(name: &str, devices: Vec<BtDevice>, outputs: bool) -> (nori_testdir::TempDir, Arc<Session>, Arc<Fake>, Arc<Plugins>) {
    let dir = nori_testdir::TempDir::new(name);
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    let fake = Arc::new(Fake { devices, buds: Mutex::new([80, 70, 1]), ..Fake::default() });
    let _ = fake.plugins.set(Arc::downgrade(&plugins));
    plugins.use_bluetooth(fake.clone(), outputs);
    (dir, session, fake, plugins)
}

#[test]
fn headphones_are_controlled_while_connected_and_heard_without_polling() {
    let (_dir, session, fake, plugins) = open("plugins-devices", vec![device("AA", "Test Buds Pro"), device("CAR", "Car")]);
    plugins.install(&fixture("headphones")).unwrap();
    assert!(plugins.reaches_bluetooth(), "the permission is for it");
    assert_eq!(*fake.watching.lock().unwrap(), vec![true], "installed, it is on");
    let shown = |p: &Plugins| p.controlled("en".into()).into_iter().next();
    session.until("the buds are controlled with their state", || shown(&plugins).is_some_and(|d| d.battery.case.is_some()));
    let d = shown(&plugins).unwrap();
    assert_eq!((d.id.as_str(), d.name.as_str(), d.card.id.as_str()), ("AA", "Test Buds Pro", ID));
    assert_eq!(d.battery, Battery { left: Some(80), right: Some(70), case: Some(90), single: None });
    assert_eq!((d.level, d.noise, d.noise_modes.clone()), (Some(70), Some(Noise::Canceling), vec![Noise::Off, Noise::Canceling, Noise::Transparency]));
    assert_eq!(plugins.controlled("en".into()).len(), 1, "the car is not among the devices it reaches");
    assert_eq!(session.notice("reach"), Some(vec!["AA".into(), "ErrorKind::NotFound".into()]), "it sees and opens only what its filter matches");
    assert_eq!(session.notice("gatt"), Some(vec!["185".into(), "0000180f-0000-1000-8000-00805f9b34fb".into()]));
    assert_eq!(session.notice("connected"), Some(vec!["AA".into()]));
    assert!(fake.opened.lock().unwrap().iter().any(|o| o.2 == format!("notify {LEVEL} true")));
    let all = plugins.controlled("en".into());
    let on = |output: Option<&str>| output_device(&all, output).map(|d| d.id.as_str());
    assert_eq!((on(Some("test buds pro")), on(Some("AA")), on(Some("Speaker"))), (Some("AA"), Some("AA"), None), "by its name or id");
    assert_eq!(on(Some("Bluetooth: Test Buds Pro")), Some("AA"), "by the output's key");
    assert_eq!(on(None), Some("AA"), "the default output is the one device");
    let two = [all.clone(), all.clone()].concat();
    assert_eq!(output_device(&two, None), None, "of two, neither is the default's");

    // What the device sends on its own, and a characteristic's notification.
    fake.host().bluetooth_heard(fake.link(&format!("rfcomm {SPP}")), String::new(), vec![20, 60, 0]);
    session.until("a frame of its own is heard", || shown(&plugins).is_some_and(|d| d.noise == Some(Noise::Off)));
    fake.host().bluetooth_heard(fake.link("gatt"), LEVEL.into(), vec![45]);
    session.until("a notification is heard", || shown(&plugins).is_some_and(|d| d.battery.case == Some(45)));
    assert_eq!(shown(&plugins).unwrap().level, Some(20));

    plugins.set_noise("AA".into(), Noise::Transparency);
    session.until("the noise control is set", || shown(&plugins).is_some_and(|d| d.noise == Some(Noise::Transparency)));

    plugins.bluetooth_disconnected("AA".into());
    assert!(plugins.controlled("en".into()).is_empty(), "shown only while connected");
    let closed = fake.closed.1.wait_timeout_while(fake.closed.0.lock().unwrap(), STUCK, |c| c.len() < 2).unwrap().0;
    assert_eq!(closed.len(), 2, "its channels close as it lets the device go");
    drop(closed);
    session.until("its hooks hear it went", || session.notice("disconnected").is_some());

    plugins.turn(ID.into(), false);
    assert_eq!(*fake.watching.lock().unwrap(), vec![true, false], "off, nothing is watched");
}

#[test]
fn a_device_connecting_later_is_offered_and_one_it_declines_is_not_shown() {
    let (_dir, session, fake, plugins) = open("plugins-devices-later", Vec::new());
    // A device declined is offered again on a timer: the clock stands still, so none runs.
    let _clock = clocked(&plugins);
    plugins.install(&fixture("headphones")).unwrap();
    plugins.turn(ID.into(), true);
    let buds = BtDevice { services: Vec::new(), ..device("BB", "Test Buds") };
    fake.later.lock().unwrap().push(buds.clone());
    plugins.bluetooth_connected(device("CAR", "Car"));
    plugins.bluetooth_connected(buds);
    // Calls run in order: once this one answers, it has been asked.
    assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(1))), Some(1));
    assert_eq!(session.notice("connected"), Some(vec!["BB".into()]), "its hooks hear only of what it reaches");
    // Without the channel the fixture needs, it declines: told of the device, never controlling it.
    assert_eq!(session.notice("reach"), Some(vec!["BB".into(), "ErrorKind::NotFound".into()]));
    assert!(plugins.controlled("en".into()).is_empty());
    let opened = fake.opened.lock().unwrap().iter().map(|o| o.1.clone()).collect::<Vec<_>>();
    assert!(opened.iter().all(|d| d == "BB"), "nothing was opened to the car: {opened:?}");
}

#[test]
fn its_timers_fire_as_asked_only_while_it_controls_a_device() {
    let (_dir, session, fake, plugins) = open("plugins-devices-timers", vec![device("AA", "Test Buds Pro")]);
    let clock = clocked(&plugins);
    plugins.install(&fixture("headphones")).unwrap();
    plugins.turn(ID.into(), true);
    session.until("the buds are controlled", || !plugins.controlled("en".into()).is_empty());
    let settle = || {
        clock.settle();
        assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(1))), Some(1));
    };
    settle();
    clock.pass(nori_time::Duration::from_millis(3500));
    settle();
    assert_eq!(session.notice("tick"), Some(vec!["7".into()]), "a controlled device makes its session active");

    session.notices.lock().unwrap().remove("tick");
    fake.host().bluetooth_disconnected("AA".into());
    settle();
    clock.pass(nori_time::Duration::from_millis(3500));
    settle();
    assert_eq!(session.notice("tick"), None, "without the device and without the schedule permission");
    assert!(clock.waits().is_empty(), "its timer waits on no clock");
}

#[test]
fn an_audio_device_connecting_is_an_output_where_bluetooth_tells_of_them() {
    const A2DP: &str = "0000110b-0000-1000-8000-00805f9b34fb";
    let speaker = |id: &str, name: &str| BtDevice { id: id.into(), name: name.into(), services: vec![A2DP.into()], vendor: None, product: None };
    for outputs in [false, true] {
        let (_dir, session, fake, plugins) = open_hearing("plugins-devices-outputs", vec![speaker("OLD", "Kitchen")], outputs);
        // The test plugin hears devices connect and reaches none.
        plugins.install(&fixture("")).unwrap();
        plugins.turn(nori_plugins::testing::FIXTURE.into(), true);
        assert_eq!(*fake.watching.lock().unwrap(), if outputs { vec![true] } else { Vec::new() }, "watched only where it tells of outputs");
        let settle = || assert_eq!(nori_tasks::block_on(plugins.worker(nori_plugins::testing::FIXTURE).unwrap().call(|_, _| Ok(1))), Some(1));
        settle();
        assert_eq!(session.notice("heard"), None, "the initial snapshot is silent");
        plugins.bluetooth_disconnected("OLD".into());
        settle();
        assert_eq!(session.notice("heard"), outputs.then(|| vec!["Event::DeviceDisconnected(\"Kitchen\")".to_string()]));
        assert_eq!(session.said.lock().unwrap().iter().filter(|s| *s == "heard").count(), usize::from(outputs));
        plugins.bluetooth_connected(BtDevice { services: vec![SPP.into()], ..device("BUDS", "Not audio") });
        plugins.bluetooth_connected(speaker("CAR", "Car"));
        settle();
        assert_eq!(session.notice("heard"), outputs.then(|| vec!["device Car".to_string()]), "only an audio device that came, not one already there");
        plugins.bluetooth_disconnected("CAR".into());
        settle();
        assert_eq!(session.notice("heard"), outputs.then(|| vec!["Event::DeviceDisconnected(\"Car\")".to_string()]));

        // The hook kept the watch active before the client started listening.
        plugins.hear_outputs_connect(Some(Arc::new(|| panic!("the buds were already connected"))));
        plugins.bluetooth_connected(speaker("BUDS", "Buds"));
        plugins.bluetooth_connected(speaker("BUDS", "Renamed"));
        settle();
        assert_eq!(session.notice("heard"), outputs.then(|| vec!["device Buds".to_string()]));
        plugins.bluetooth_connected(BtDevice { services: Vec::new(), ..device("BUDS", "Renamed") });
        plugins.bluetooth_disconnected("BUDS".into());
        settle();
        assert_eq!(session.notice("heard"), outputs.then(|| vec!["Event::DeviceDisconnected(\"Buds\")".to_string()]));
    }
}

#[test]
fn the_client_hears_audio_devices_connect_only_while_it_listens() {
    const A2DP: &str = "0000110b-0000-1000-8000-00805f9b34fb";
    let speaker = |id: &str, name: &str| BtDevice { id: id.into(), name: name.into(), services: vec![A2DP.into()], vendor: None, product: None };
    let (_dir, _session, fake, plugins) = open_hearing("plugins-devices-heard", vec![speaker("OLD", "Kitchen")], true);
    assert!(fake.watching.lock().unwrap().is_empty(), "nothing listens, so nothing is watched");
    let heard = Arc::new(Mutex::new(0));
    let count = heard.clone();
    plugins.hear_outputs_connect(Some(Arc::new(move || *count.lock().unwrap() += 1)));
    assert_eq!(*fake.watching.lock().unwrap(), vec![true]);
    plugins.bluetooth_connected(BtDevice { services: vec![SPP.into()], ..device("BUDS", "Not audio") });
    plugins.bluetooth_connected(speaker("CAR", "Car"));
    assert_eq!(*heard.lock().unwrap(), 1, "only an audio device that came, not one already there");
    plugins.hear_outputs_connect(None);
    assert_eq!(*fake.watching.lock().unwrap(), vec![true, false]);
    plugins.bluetooth_connected(speaker("TV", "TV"));
    assert_eq!(*heard.lock().unwrap(), 1);
}

#[test]
fn late_audio_services_announce_only_a_new_connection_once() {
    let car = device("CAR", "Car");
    let speaker = BtDevice { services: vec!["0000110b-0000-1000-8000-00805f9b34fb".into()], ..car.clone() };
    let (_dir, _session, _fake, plugins) = open_hearing("plugins-devices-late-audio", vec![car.clone()], true);
    let heard = Arc::new(Mutex::new(0));
    let count = heard.clone();
    plugins.hear_outputs_connect(Some(Arc::new(move || *count.lock().unwrap() += 1)));
    plugins.bluetooth_connected(speaker.clone());
    assert_eq!(*heard.lock().unwrap(), 0, "already connected when the watch began");

    plugins.bluetooth_disconnected(car.id.clone());
    plugins.bluetooth_connected(car.clone());
    assert_eq!(*heard.lock().unwrap(), 0, "no audio service yet");
    plugins.bluetooth_connected(speaker.clone());
    assert_eq!(*heard.lock().unwrap(), 1, "BlueZ reported Connected before the audio UUID");
    plugins.bluetooth_connected(BtDevice { name: "Stereo".into(), ..speaker.clone() });
    plugins.bluetooth_connected(car.clone());
    plugins.bluetooth_connected(speaker.clone());
    assert_eq!(*heard.lock().unwrap(), 1, "a rename or refreshed service list is the same connection");

    plugins.bluetooth_disconnected(car.id.clone());
    plugins.bluetooth_connected(car);
    plugins.bluetooth_connected(speaker);
    assert_eq!(*heard.lock().unwrap(), 2, "reconnected");
}

#[test]
fn a_device_told_of_as_watching_starts_is_heard_once() {
    let dir = nori_testdir::TempDir::new("plugins-devices-at-once");
    let session = Arc::new(Session::default());
    let plugins = Plugins::open(dir.path().to_path_buf(), session.clone());
    let fake = Arc::new(Fake { devices: vec![device("AA", "Test Buds Pro")], tells_at_once: true, buds: Mutex::new([80, 70, 1]), ..Fake::default() });
    let _ = fake.plugins.set(Arc::downgrade(&plugins));
    plugins.use_bluetooth(fake, false);
    plugins.install(&fixture("headphones")).unwrap();
    plugins.turn(ID.into(), true);
    assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(1))), Some(1));
    let said = session.said.lock().unwrap().clone();
    let count = |w: &str| said.iter().filter(|s| *s == w).count();
    assert_eq!((count("connected"), count("reach")), (1, 1), "heard and offered once: {said:?}");
}

#[test]
fn a_plugin_reaching_an_audio_device_it_hears_connect_is_told_once() {
    const A2DP: &str = "0000110b-0000-1000-8000-00805f9b34fb";
    let (_dir, session, _fake, plugins) = open_hearing("plugins-devices-once", Vec::new(), true);
    // Declined, the device is offered again on a timer and its plugin let go after the last try: the
    // clock stands still, so the plugin that heard it connect hears it go.
    let _clock = clocked(&plugins);
    plugins.install(&fixture("headphones")).unwrap();
    plugins.turn(ID.into(), true);
    plugins.bluetooth_connected(BtDevice { services: vec![A2DP.into()], ..device("AA", "Test Buds Pro") });
    plugins.bluetooth_disconnected("AA".into());
    plugins.bluetooth_connected(BtDevice { services: Vec::new(), ..device("AA", "Test Buds Pro") });
    plugins.bluetooth_connected(BtDevice { services: vec![A2DP.into()], ..device("AA", "Test Buds Pro") });
    assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(1))), Some(1));
    let said = session.said.lock().unwrap().clone();
    let count = |w: &str| said.iter().filter(|s| *s == w).count();
    assert_eq!((count("connected"), count("disconnected")), (2, 1), "by its id, not again as an output: {said:?}");
}

#[test]
fn a_rename_during_audio_discovery_keeps_each_plugins_pair_of_hooks() {
    let mut pairs = Vec::new();
    for (first, audio) in [("Test Buds Pro", "Stereo"), ("Stereo", "Test Buds Pro")] {
        let (_dir, session, _fake, plugins) = open_hearing("plugins-devices-rename", Vec::new(), true);
        let _clock = clocked(&plugins);
        plugins.install(&fixture("headphones")).unwrap();
        plugins.turn(ID.into(), true);
        plugins.bluetooth_connected(BtDevice { services: Vec::new(), ..device("AA", first) });
        plugins.bluetooth_connected(BtDevice { services: vec!["0000110b-0000-1000-8000-00805f9b34fb".into()], ..device("AA", audio) });
        plugins.bluetooth_disconnected("AA".into());
        assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(1))), Some(1));
        let said = session.said.lock().unwrap();
        let count = |w: &str| said.iter().filter(|s| *s == w).count();
        pairs.push((count("connected"), session.notice("connected"), count("disconnected"), session.notice("disconnected")));
    }
    let pair = |name: &str| (1, Some(vec![name.to_string()]), 1, Some(vec![name.to_string()]));
    assert_eq!(pairs, [pair("AA"), pair("Test Buds Pro")]);
}

#[test]
fn a_plugin_that_starts_controlling_a_device_later_hears_it_disconnect_by_id() {
    let mut heard = Vec::new();
    for late_plugin in [false, true] {
        let (_dir, session, fake, plugins) = open_hearing("plugins-devices-late-match", Vec::new(), late_plugin);
        let mut buds = device("AA", "Test Buds Pro");
        if late_plugin {
            plugins.hear_outputs_connect(Some(Arc::new(|| {})));
            buds.services.push("0000110b-0000-1000-8000-00805f9b34fb".into());
            plugins.bluetooth_connected(buds.clone());
        }
        fake.later.lock().unwrap().push(buds.clone());
        plugins.install(&fixture("headphones")).unwrap();
        if !late_plugin {
            // Android can learn the name after the connection.
            plugins.bluetooth_connected(device("AA", ""));
            plugins.bluetooth_connected(buds);
        }
        session.until("the plugin controls the buds", || !plugins.controlled("en".into()).is_empty());
        plugins.bluetooth_disconnected("AA".into());
        session.until("gone follows the disconnect hook", || session.notice("gone").is_some());
        heard.push(session.notice("disconnected"));
    }
    assert_eq!(heard, [Some(vec!["AA".into()]), Some(vec!["AA".into()])]);
}

#[test]
fn a_restarted_plugin_hears_the_disconnect_for_the_device_it_now_controls() {
    let (_dir, session, fake, plugins) = open_hearing("plugins-devices-restart", Vec::new(), true);
    plugins.hear_outputs_connect(Some(Arc::new(|| {})));
    plugins.install(&fixture("headphones")).unwrap();
    let mut buds = device("AA", "Stereo");
    buds.services.push("0000110b-0000-1000-8000-00805f9b34fb".into());
    plugins.bluetooth_connected(buds.clone());
    session.until("the first instance hears the output", || session.notice("connected") == Some(vec!["Stereo".into()]));

    plugins.turn(ID.into(), false);
    buds.name = "Test Buds Pro".into();
    fake.later.lock().unwrap().push(buds.clone());
    plugins.bluetooth_connected(buds);
    plugins.turn(ID.into(), true);
    session.until("the new instance controls the buds", || !plugins.controlled("en".into()).is_empty());
    plugins.bluetooth_disconnected("AA".into());
    session.until("gone follows the disconnect hook", || session.notice("gone").is_some());
    assert_eq!(session.notice("disconnected"), Some(vec!["AA".into()]));
}

#[test]
fn a_plugin_shows_in_its_own_row_what_the_device_says() {
    let (_dir, session, _fake, plugins) = open("plugins-device-rows", vec![device("AA", "Test Buds Pro")]);
    plugins.install(&fixture("headphones")).unwrap();
    let row = || plugins.controlled("en".into()).into_iter().next()?.card.rows.into_iter().find(|r| r.id == "canceling")?.value;
    session.until("the device's mode", || row() == Some(Value::Switch(true)));
    plugins.set_noise("AA".into(), Noise::Off);
    session.until("the mode it changed to", || row() == Some(Value::Switch(false)));

    // What the user sets reaches the device's page at once, or a slider there would keep sending.
    let before = *session.changes.0.lock().unwrap();
    plugins.set(ID.into(), "canceling".into(), Value::Switch(true));
    assert_eq!(row(), Some(Value::Switch(true)));
    assert!(*session.changes.0.lock().unwrap() > before, "the page is told");
}

#[test]
fn an_updated_plugin_is_handed_its_device_again() {
    let (_dir, session, fake, plugins) = open("plugins-device-update", vec![device("AA", "Test Buds Pro")]);
    plugins.install(&fixture("headphones")).unwrap();
    session.until("controlled", || !plugins.controlled("en".into()).is_empty());
    let opened = || fake.opened.lock().unwrap().iter().filter(|(_, d, what)| d == "AA" && what.starts_with("rfcomm")).count();
    assert_eq!(opened(), 1);

    plugins.install(&fixture("headphones")).unwrap();
    session.until("controlled again", || opened() == 2 && !plugins.controlled("en".into()).is_empty());
    plugins.set_noise("AA".into(), Noise::Off);
    session.until("the new instance answers", || plugins.controlled("en".into()).first().and_then(|d| d.noise) == Some(Noise::Off));
}

#[test]
fn a_row_can_change_what_the_noise_button_moves_through() {
    let (_dir, session, _fake, plugins) = open("plugins-device-cycle", vec![device("AA", "Test Buds Pro")]);
    plugins.install(&fixture("headphones")).unwrap();
    let shown = || plugins.controlled("en".into()).into_iter().next();
    session.until("controlled", || shown().is_some_and(|d| d.noise_cycle.len() == 3));
    plugins.set(ID.into(), "skip_off".into(), nori_plugins::Value::Switch(true));
    session.until("the plugin's new cycle", || shown().is_some_and(|d| d.noise_cycle == [Noise::Canceling, Noise::Transparency]));
    assert_eq!(shown().unwrap().noise_modes.len(), 3, "every mode can still be chosen");
}

#[test]
fn a_device_whose_channel_is_lost_is_let_go_and_offered_again() {
    let (_dir, session, fake, plugins) = open("plugins-device-lost", vec![device("AA", "Test Buds Pro")]);
    let clock = clocked(&plugins);
    plugins.install(&fixture("headphones")).unwrap();
    session.until("controlled", || !plugins.controlled("en".into()).is_empty());
    let channel = fake.link(&format!("rfcomm {SPP}"));

    plugins.bluetooth_lost(channel);
    run_until(&clock, &plugins, "a new channel", || channels(&fake) == 2 && !plugins.controlled("en".into()).is_empty());
    plugins.set_noise("AA".into(), Noise::Off);
    session.until("the new channel answers", || plugins.controlled("en".into()).first().and_then(|d| d.noise) == Some(Noise::Off));
}

#[test]
fn a_device_not_ready_when_offered_is_offered_again() {
    let (_dir, _session, fake, plugins) = open("plugins-device-not-ready", vec![device("AA", "Test Buds Pro")]);
    let clock = clocked(&plugins);
    *fake.refusals.lock().unwrap() = 2;
    plugins.install(&fixture("headphones")).unwrap();
    run_until(&clock, &plugins, "controlled once it answers", || !plugins.controlled("en".into()).is_empty());
    assert_eq!(*fake.refusals.lock().unwrap(), 0, "refused twice first");
}

#[test]
fn a_device_offered_to_a_plugin_that_cannot_start_is_offered_again() {
    let (_dir, _session, _fake, plugins) = open("plugins-device-no-start", vec![device("AA", "Test Buds Pro")]);
    let clock = clocked(&plugins);
    plugins.install(&fixture("headphones,fails-to-start")).unwrap();
    // Calls run in order: once this one is through, the offer before it is.
    assert_eq!(nori_tasks::block_on(plugins.worker(ID).unwrap().call(|_, _| Ok(1))), None, "it never started");
    clock.settle();
    assert_eq!(clock.waits().len(), 1, "the offer ended and waits to try again");
}

#[test]
fn looking_again_finds_a_device_it_gave_up_on() {
    let (_dir, session, fake, plugins) = open("plugins-device-look", vec![device("AA", "Test Buds Pro")]);
    let clock = clocked(&plugins);
    *fake.refusals.lock().unwrap() = 99;
    plugins.install(&fixture("headphones")).unwrap();
    // Offered at once and at each of its four retries, then left.
    run_until(&clock, &plugins, "given up", || clock.waits().is_empty() && *fake.refusals.lock().unwrap() == 94);
    *fake.refusals.lock().unwrap() = 0;
    plugins.look_for_devices();
    session.until("controlled", || !plugins.controlled("en".into()).is_empty());
}

#[test]
fn a_device_gone_while_a_plugin_answers_is_not_controlled() {
    let (_dir, session, fake, plugins) = open("plugins-device-race", vec![device("AA", "Test Buds Pro")]);
    *fake.goes_while_opening.lock().unwrap() = true;
    plugins.install(&fixture("headphones")).unwrap();
    session.until("the plugin let it go", || session.notice("gone") == Some(vec!["AA".into()]));
    assert!(plugins.controlled("en".into()).is_empty());
}

#[test]
fn looking_again_finds_a_device_nothing_said_had_connected() {
    let (_dir, session, fake, plugins) = open("plugins-device-unannounced", Vec::new());
    plugins.install(&fixture("headphones")).unwrap();
    fake.later.lock().unwrap().push(device("AA", "Test Buds Pro"));
    *fake.unannounced.lock().unwrap() = true;
    plugins.look_for_devices();
    session.until("controlled", || !plugins.controlled("en".into()).is_empty());
}

#[test]
fn quick_flag_switches_each_build_on_the_last() {
    let (_dir, _session, _fake, plugins) = open("plugins-device-flags", Vec::new());
    plugins.install(&fixture("headphones")).unwrap();
    assert_eq!(plugins.switch_flag(ID.into(), "sides".into(), 1), Some(Value::Flags(0b11)), "from its default");
    assert_eq!(plugins.switch_flag(ID.into(), "sides".into(), 0), Some(Value::Flags(0b10)));
    assert_eq!(plugins.rows(ID).get("sides"), Some(&Value::Flags(0b10)));
    assert_eq!(plugins.switch_flag(ID.into(), "skip_off".into(), 0), None, "not a flags row");
}

fn channels(fake: &Fake) -> usize {
    fake.opened.lock().unwrap().iter().filter(|(_, d, what)| d == "AA" && what.starts_with("rfcomm")).count()
}

fn last_channel(fake: &Fake) -> u64 {
    fake.opened.lock().unwrap().iter().rev().find(|(_, _, what)| what.starts_with("rfcomm")).map(|o| o.0).unwrap()
}

#[test]
fn a_device_that_keeps_losing_its_channel_is_left_alone_until_the_app_is_opened() {
    let (_dir, session, fake, plugins) = open("plugins-device-fight", vec![device("AA", "Test Buds Pro")]);
    let clock = clocked(&plugins);
    plugins.install(&fixture("headphones")).unwrap();
    session.until("controlled", || !plugins.controlled("en".into()).is_empty());
    for taken in 2..=4 {
        plugins.bluetooth_lost(last_channel(&fake));
        run_until(&clock, &plugins, "taken back", || channels(&fake) == taken && !plugins.controlled("en".into()).is_empty());
    }
    plugins.bluetooth_lost(last_channel(&fake));
    assert!(plugins.controlled("en".into()).is_empty(), "let go");
    settle(&clock, &plugins);
    assert!(clock.waits().is_empty(), "another app has it: nothing waits to take it again");
    assert_eq!(channels(&fake), 4);

    plugins.app_shown(true);
    session.until("back with the app", || channels(&fake) == 5 && !plugins.controlled("en".into()).is_empty());
}

#[test]
fn a_channel_lost_while_the_app_is_away_waits_for_the_app() {
    let (_dir, session, fake, plugins) = open("plugins-device-away", vec![device("AA", "Test Buds Pro")]);
    let clock = clocked(&plugins);
    plugins.install(&fixture("headphones")).unwrap();
    session.until("controlled", || !plugins.controlled("en".into()).is_empty());

    plugins.app_shown(false);
    plugins.bluetooth_lost(last_channel(&fake));
    assert!(plugins.controlled("en".into()).is_empty(), "let go");
    settle(&clock, &plugins);
    assert!(clock.waits().is_empty(), "whoever took it keeps it: nothing waits to take it back");
    assert_eq!(channels(&fake), 1);

    plugins.app_shown(true);
    session.until("back with the app", || channels(&fake) == 2 && !plugins.controlled("en".into()).is_empty());
}

#[test]
fn a_plugin_with_no_state_for_its_device_lets_it_go_and_it_is_offered_again() {
    let (_dir, session, fake, plugins) = open("plugins-device-quiet", vec![device("AA", "Test Buds Pro")]);
    let clock = clocked(&plugins);
    plugins.install(&fixture("headphones")).unwrap();
    session.until("controlled", || !plugins.controlled("en".into()).is_empty());

    plugins.set(ID.into(), "quiet".into(), Value::Switch(true));
    session.until("let go", || session.notice("gone") == Some(vec!["AA".into()]));
    run_until(&clock, &plugins, "offered again", || channels(&fake) == 2 && !plugins.controlled("en".into()).is_empty());
}

#[test]
fn retry_timers_do_not_overlap_on_repeated_connect_events_or_look_again() {
    let (_dir, _session, fake, plugins) = open("plugins-device-retry-single", Vec::new());
    let clock = clocked(&plugins);
    *fake.refusals.lock().unwrap() = 99;
    plugins.install(&fixture("headphones")).unwrap();
    let buds = device("AA", "Test Buds Pro");
    fake.later.lock().unwrap().push(buds.clone());
    let refused = || 99 - *fake.refusals.lock().unwrap();
    let settle = || {
        for _ in 0..4 {
            clock.settle();
            if let Some(w) = plugins.worker(ID) {
                let _ = nori_tasks::block_on(w.call(|_, _| Ok(1)));
            }
        }
    };

    // First connect fails and schedules the 1s retry; repeated connect events while waiting must not
    // fire extra attempts or stack a second timer.
    plugins.bluetooth_connected(buds.clone());
    settle();
    assert_eq!(refused(), 1);
    assert_eq!(clock.waits().len(), 1);

    plugins.bluetooth_connected(buds.clone());
    plugins.bluetooth_connected(buds.clone());
    settle();
    assert_eq!(refused(), 1, "repeated connect events while waiting do not double-offer");
    assert_eq!(clock.waits().len(), 1, "only one retry timer is waiting");

    // Advance past 1s so the 3s retry is scheduled, then look_for_devices resets the schedule and
    // cancels the earlier 3s timer instead of running both in parallel.
    clock.pass(nori_time::Duration::from_millis(1_000));
    settle();
    assert_eq!(refused(), 2);

    *fake.unannounced.lock().unwrap() = true;
    plugins.look_for_devices();
    settle();
    assert_eq!(refused(), 3, "look_for_devices tries at once");
    assert_eq!(clock.waits().len(), 1, "old 3s timer was canceled");

    // Run through the entire fresh schedule (1s, 3s, 8s, 20s): exactly 4 more retries (total 7),
    // never an extra one from the old 3s timer.
    for ms in [1_000, 3_000, 8_000, 20_000, 20_000] {
        clock.pass(nori_time::Duration::from_millis(ms));
        settle();
    }
    assert_eq!(refused(), 7, "fresh schedule runs 1 + 4 tries with no stale timer firing");
    assert!(clock.waits().is_empty(), "out of tries leaves no waiting timer");

    // Disconnect while a retry timer is pending and reconnect: the old timer is dropped immediately
    // and never fires on the new link.
    plugins.bluetooth_disconnected("AA".into());
    plugins.bluetooth_connected(buds.clone());
    settle();
    assert_eq!(refused(), 8);
    assert_eq!(clock.waits().len(), 1);
    clock.pass(nori_time::Duration::from_millis(500));
    plugins.bluetooth_disconnected("AA".into());
    settle();
    assert!(clock.waits().is_empty(), "disconnect drops the waiting retry timer");
    plugins.bluetooth_connected(buds);
    settle();
    assert_eq!(refused(), 9);
    clock.pass(nori_time::Duration::from_millis(600));
    settle();
    assert_eq!(refused(), 9, "the timer from before disconnect does not fire at 1000ms");
    clock.pass(nori_time::Duration::from_millis(400));
    settle();
    assert_eq!(refused(), 10, "the new connection's own 1s retry fires on time");
}
