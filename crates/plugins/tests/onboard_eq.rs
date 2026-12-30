//! A device's own equalizer through a real plugin (fixture/src/equalizer.rs) over a fake USB DAC: what the
//! listener sees of a save, and what a plugin that oversteps can't do to the device.

use std::sync::{Arc, Condvar, Mutex};

use nori_devices::onboard_eq::controller::{OnboardEq, OnboardListener, OnboardRead, OnboardSave, OnboardView};
use nori_devices::onboard_eq::EqPlace;
use nori_model::EqKind;
use nori_plugins::testing::{fixture, Quiet};
use nori_plugins::{Client, Plugins, UsbDevice, UsbFailure, UsbHid, UsbModel};
use nori_settings::settings::{prefs_sound, BandChannel, EqMode, SoundBand, SoundSettings, StoredPrefs};
use nori_settings::settings_store::Settings;
use nori_testdir::{TempDir, STUCK};

const ID: &str = "fm.nori.test.equalizer";
const DAC: &str = "USB: TEST DAC";

/// The fixture's DAC: what it plays, what it stored, and every report that came.
#[derive(Default)]
struct Dac {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    open: bool,
    /// Opened, over its life.
    opened: usize,
    slot: u8,
    playing: ([u8; 1], [[u8; 7]; 3]),
    stored: ([u8; 1], [[u8; 7]; 3]),
    came: Vec<Vec<u8>>,
    reply: Vec<u8>,
    gone: bool,
    sequence: bool,
}

impl Dac {
    fn new() -> Arc<Dac> {
        let band = |f: u16, g: i16| {
            let ([f1, f2], [g1, g2]) = (f.to_be_bytes(), g.to_be_bytes());
            [0, f1, f2, g1, g2, 0, 100]
        };
        let held = ([-2i8 as u8], [band(100, 15), band(1000, -20), band(8000, 0)]);
        Arc::new(Dac { state: Mutex::new(State { slot: 1, playing: held, stored: held, ..Default::default() }) })
    }
    /// The reports that change it, in order, by their second byte.
    fn changes(&self) -> Vec<u8> {
        self.state.lock().unwrap().came.iter().map(|r| r[1]).filter(|c| *c > 2).collect()
    }
}

impl UsbHid for Dac {
    fn attached(&self, models: Vec<UsbModel>) -> Result<Vec<UsbDevice>, UsbFailure> {
        let state = self.state.lock().unwrap();
        Ok(models.into_iter().filter(|m| !state.gone && m.product == if state.sequence { 2 } else { 1 }).map(|model| UsbDevice { id: "1".into(), model, name: "TEST DAC".into() }).collect())
    }
    fn allowed(&self, _: String) -> Result<(), UsbFailure> {
        Ok(())
    }
    fn ask(&self, _: String) -> Result<(), UsbFailure> {
        Ok(())
    }
    fn open(&self, _: String, _: UsbModel) -> Result<(), UsbFailure> {
        let mut s = self.state.lock().unwrap();
        assert!(!s.open, "one at a time");
        (s.open, s.opened) = (true, s.opened + 1);
        Ok(())
    }
    fn send(&self, r: Vec<u8>) -> Result<(), UsbFailure> {
        let mut s = self.state.lock().unwrap();
        if s.gone {
            return Err(UsbFailure::NotFound);
        }
        s.came.push(r.clone());
        s.reply = match r[1] {
            1 => [&[7, 1, r[2]][..], &s.playing.1[r[2] as usize]].concat(),
            2 => vec![7, 2, s.slot, 3, s.playing.0[0]],
            3 => {
                s.playing.0 = [r[2]];
                r
            }
            4 => {
                s.playing.1[r[2] as usize] = r[3..10].try_into().unwrap();
                r
            }
            _ => {
                s.stored = s.playing;
                r
            }
        };
        Ok(())
    }
    fn receive(&self, _: u32) -> Result<Vec<u8>, UsbFailure> {
        Ok(self.state.lock().unwrap().reply.clone())
    }
    fn get_report(&self, _: bool, _: u8, _: u16) -> Result<Vec<u8>, UsbFailure> {
        Err(UsbFailure::Unsupported)
    }
    fn let_go(&self) {
        self.state.lock().unwrap().open = false;
    }
}

#[derive(Default)]
struct Seen {
    views: Mutex<Vec<OnboardView>>,
    came: Condvar,
}

impl OnboardListener for Seen {
    fn changed(&self, view: OnboardView) {
        self.views.lock().unwrap().push(view);
        self.came.notify_all();
    }
}

struct Rig {
    _dir: TempDir,
    settings: Arc<Settings>,
    plugins: Arc<Plugins>,
    dac: Arc<Dac>,
    seen: Arc<Seen>,
    eq: Arc<OnboardEq>,
}

fn rig() -> Rig {
    let dir = TempDir::new("plugins-onboard-eq");
    let settings = Settings::new();
    settings.open(&dir.join("nori.db").display().to_string()).unwrap();
    let client: Arc<dyn Client> = Arc::new(Quiet);
    let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), client);
    let dac = Dac::new();
    plugins.use_usb(dac.clone());
    let seen = Arc::new(Seen::default());
    let eq = plugins.onboard_eq(settings.clone(), seen.clone());
    Rig { _dir: dir, settings, plugins, dac, seen, eq }
}

fn sound() -> SoundSettings {
    let band = |kind, freq, gain_db, q| SoundBand { kind, freq, gain_db, q, channel: BandChannel::Both };
    prefs_sound(StoredPrefs { eq_mode: EqMode::Parametric, eq_bands: vec![band(EqKind::Peaking, 200., -3.04, 1.), band(EqKind::HighShelf, 9000., 4., 0.7)], eq_preamp_db: Some(-4.5), ..Default::default() })
}

impl Rig {
    fn until(&self, what: &str, f: impl Fn(&OnboardView) -> bool) -> OnboardView {
        let views = self.seen.views.lock().unwrap();
        let (views, t) = self.seen.came.wait_timeout_while(views, STUCK, |v| !v.last().is_some_and(&f)).unwrap();
        let last = views.last().cloned();
        assert!(!t.timed_out(), "{what}: {last:?}");
        last.unwrap()
    }
    fn ready_on(&self, output: &str) -> OnboardView {
        self.eq.route(output.into());
        self.until("read", |v| v.output == output && matches!(v.read, OnboardRead::Ready { .. }))
    }
    fn saved(&self) -> OnboardView {
        self.eq.preview(sound());
        self.until("fitted", |v| matches!(v.save, OnboardSave::Preview { .. }));
        self.eq.save();
        self.until("saved", |v| !matches!(v.save, OnboardSave::Preview { .. } | OnboardSave::Saving))
    }
}

#[test]
fn without_a_usb_backend_a_saved_device_choice_keeps_software_eq() {
    let r = rig();
    r.plugins.install(&fixture("equalizer")).unwrap();
    r.ready_on(DAC);
    r.eq.choose(EqPlace::Device);
    assert!(r.settings.layer().onboard_eq);
    let dir = r._dir;
    drop((r.eq, r.plugins, r.settings));

    let settings = Settings::new();
    settings.open(&dir.join("nori.db").display().to_string()).unwrap();
    let plugins = nori_plugins::open(dir.join("plugins"), settings.clone(), Arc::new(Quiet));
    assert_eq!(plugins.running().len(), 1);
    let eq = plugins.onboard_eq(settings.clone(), Arc::new(Seen::default()));
    eq.route(DAC.into());
    assert_eq!(eq.view().read, OnboardRead::Hidden);
    assert!(!settings.layer().onboard_eq);
}

#[test]
fn a_dac_is_read_saved_to_and_read_back_through_its_plugin() {
    let r = rig();
    r.eq.route(DAC.into());
    assert_eq!((r.eq.view().name, r.dac.state.lock().unwrap().opened), (None, 0), "no plugin, no device");
    r.plugins.install(&fixture("equalizer")).unwrap();
    let card = r.plugins.cards("en".into()).remove(0);
    assert!(card.usb && card.usb_writes);
    let view = r.until("read as its plugin came", |v| matches!(v.read, OnboardRead::Ready { .. }));
    let OnboardRead::Ready { curve, slot, active, writable, .. } = view.read else { unreachable!() };
    assert_eq!((view.name.as_deref(), slot.as_deref(), active, writable, curve.preamp_db), (Some("Test DAC"), Some("Bank 1"), true, true, -2.));
    assert_eq!((curve.bands.len(), curve.bands[1].gain_db), (3, -2.));
    r.eq.choose(EqPlace::Device);
    assert!(r.settings.layer().onboard_eq, "nori's own is left out");
    let view = r.saved();
    assert_eq!(view.save, OnboardSave::Confirmed);
    assert!(matches!(view.read, OnboardRead::Ready { curve, .. } if curve.preamp_db == -5. && curve.bands[0].gain_db == -3. && curve.bands[2].gain_db == 0.));
    assert_eq!(r.dac.changes(), [3, 4, 4, 4, 5], "stored once, last, though the plugin tried twice");
    let s = r.dac.state.lock().unwrap();
    assert!(s.stored == s.playing && !s.open);
    assert_eq!(s.opened, 2, "one connection for a read, one for a save");
}

/// Reports that change the device go out only in the step of a confirmed save they belong to.
#[test]
fn a_plugin_that_oversteps_changes_nothing_outside_its_step() {
    let r = rig();
    r.plugins.install(&fixture("equalizer")).unwrap();
    r.ready_on("USB: Sneaky One");
    r.eq.choose(EqPlace::Device);
    r.eq.refresh();
    r.until("read again", |v| matches!(v.read, OnboardRead::Ready { .. }));
    assert!(r.dac.changes().is_empty(), "a read writes nothing");
    r.ready_on("USB: Hasty One");
    r.eq.choose(EqPlace::Device);
    assert_eq!(r.saved().save, OnboardSave::Confirmed);
    assert_eq!(r.dac.changes(), [3, 4, 4, 4, 5], "no early store, no write after the check");
}

#[test]
fn turned_off_uninstalled_or_unplugged_noris_equalizer_is_back() {
    let r = rig();
    r.plugins.install(&fixture("equalizer")).unwrap();
    r.ready_on(DAC);
    r.eq.choose(EqPlace::Device);
    let on = || r.settings.layer().onboard_eq;
    assert!(on());
    r.plugins.turn(ID.into(), false);
    assert!(!on() && r.eq.view().read == OnboardRead::Hidden && r.eq.view().name.is_none());
    r.plugins.turn(ID.into(), true);
    r.until("back on", |v| matches!(v.read, OnboardRead::Ready { .. }));
    assert!(on(), "the choice is kept");
    // Unplugged, the music goes elsewhere.
    r.dac.state.lock().unwrap().gone = true;
    r.eq.route("Phone speaker".into());
    assert!(!on());
    r.eq.route(DAC.into());
    let view = r.until("not there", |v| v.read == OnboardRead::Failed);
    assert!(on() && view.choice, "still where the listener put it, with a way back");
    r.eq.choose(EqPlace::Nori);
    assert!(!on());
    r.dac.state.lock().unwrap().gone = false;
    r.eq.refresh();
    r.until("plugged in again", |v| matches!(v.read, OnboardRead::Ready { .. }));
    r.eq.choose(EqPlace::Device);
    assert!(on());
    r.plugins.uninstall(ID.into());
    assert!(!on() && r.eq.view().name.is_none());
    let came = r.dac.state.lock().unwrap().came.len();
    let views = r.seen.views.lock().unwrap().len();
    r.eq.refresh();
    // A read announces Reading synchronously, before any work goes to the device.
    assert_eq!(r.seen.views.lock().unwrap().len(), views, "no read started");
    assert_eq!(r.eq.view().read, OnboardRead::Hidden);
    assert_eq!(r.dac.state.lock().unwrap().came.len(), came, "no plugin, nothing asked");
}

#[test]
fn every_plugin_off_leaves_the_device_alone() {
    let r = rig();
    r.plugins.install(&fixture("equalizer")).unwrap();
    r.ready_on(DAC);
    r.eq.choose(EqPlace::Device);
    r.settings.edit_by_name("pluginsOff", "true").unwrap();
    r.plugins.switched();
    assert!(!r.settings.layer().onboard_eq && r.eq.view().name.is_none());
}

#[test]
fn a_device_can_require_two_distinct_store_commands_in_order() {
    let r = rig();
    r.dac.state.lock().unwrap().sequence = true;
    r.plugins.install(&fixture("equalizer")).unwrap();
    r.ready_on("USB: Sequence DAC");
    r.eq.choose(EqPlace::Device);
    assert_eq!(r.saved().save, OnboardSave::Confirmed);
    assert_eq!(r.dac.changes(), [3, 4, 4, 4, 5, 6]);
}
