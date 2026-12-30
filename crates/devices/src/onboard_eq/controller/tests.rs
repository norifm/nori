use super::super::{EqLimits, EqSession, EqSpan, Saving};
use super::*;
use nori_model::EqKind;
use nori_settings::settings::{prefs_sound, BandChannel, EqMode, SoundBand, StoredPrefs};

const DAC: &str = "USB: Test DAC";
const SPEAKER: &str = "Phone speaker";

/// What a step of a session meets.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Meets {
    /// Someone presses the device's preset button.
    Button,
    /// It stops answering for good.
    Silence,
    /// The listener goes to another output.
    Leaves,
    /// Its plugin is turned off.
    PluginOff,
}

/// A device that holds one curve per slot, plays from memory and stores what it plays.
struct Device {
    playing: OnboardCurve,
    stored: OnboardCurve,
    slot: u8,
    unit: u32,
    silent: bool,
    /// Reads it leaves unanswered as it comes back from storing.
    away: u32,
}

struct Fake {
    device: Mutex<Device>,
    steps: Mutex<Vec<String>>,
    saving: Mutex<Option<Saving>>,
    spoken_for: Mutex<bool>,
    waits: Mutex<bool>,
    /// What happens before step number n (0 the first) of all steps.
    meets: Mutex<Option<(usize, Meets)>>,
    /// It takes every value but the first band's.
    drops: Mutex<bool>,
    /// It never says it stored.
    mute: Mutex<bool>,
    eq: Mutex<std::sync::Weak<OnboardEq>>,
}

fn band(kind: EqKind, freq: f32, gain_db: f32, q: f32) -> SoundBand {
    SoundBand { kind, freq, gain_db, q, channel: BandChannel::Both }
}

fn limits() -> EqLimits {
    let span = |min, max| EqSpan { min, max };
    EqLimits { bands: 10, kinds: vec![EqKind::Peaking, EqKind::LowShelf, EqKind::HighShelf], freq_hz: span(20., 20000.), gain_db: span(-12., 12.), q: span(0.1, 10.), shelf_q: span(0.1, 7.), preamp_db: span(-24., 0.) }
}

fn flat() -> OnboardCurve {
    OnboardCurve { bands: vec![band(EqKind::Peaking, 1000., 0., 1.)], preamp_db: 0. }
}

impl Fake {
    fn eq(&self) -> Arc<OnboardEq> {
        self.eq.lock().unwrap().upgrade().unwrap()
    }

    fn step(&self, what: &str) -> bool {
        let n = {
            let mut steps = self.steps.lock().unwrap();
            steps.push(what.into());
            steps.len() - 1
        };
        let meets = self.meets.lock().unwrap().filter(|(at, _)| *at == n).map(|(_, m)| m);
        match meets {
            Some(Meets::Button) => {
                let mut d = self.device.lock().unwrap();
                d.slot = 8;
                d.playing = flat();
            }
            Some(Meets::Silence) => self.device.lock().unwrap().silent = true,
            Some(Meets::Leaves) => self.eq().route(SPEAKER.into()),
            Some(Meets::PluginOff) => {
                *self.spoken_for.lock().unwrap() = false;
                self.eq().plugins_changed();
            }
            None => {}
        }
        !self.device.lock().unwrap().silent
    }

    fn sent(&self) -> Vec<String> {
        self.steps.lock().unwrap().iter().filter(|s| *s == "write" || *s == "store").cloned().collect()
    }
}

struct Session<'a> {
    fake: &'a Fake,
    wanted: Wanted,
    wrote: Mutex<bool>,
}

impl Equalizers for Fake {
    fn find(&self, output: &str) -> Option<EqDevice> {
        let device = |plugin: &str| EqDevice { plugin: plugin.into(), version: "1".into(), id: "test".into(), name: "Test DAC".into() };
        (output.starts_with("USB: ") && *self.spoken_for.lock().unwrap()).then(|| device("fm.nori.test"))
    }
    fn open(&self, _: &EqDevice, purpose: Purpose, wanted: Wanted) -> Option<Box<dyn EqSession + '_>> {
        let unit = self.device.lock().unwrap().unit;
        if let Purpose::Save { unit: Some(expected) } = &purpose {
            if *expected != unit.to_string() {
                return None;
            }
        }
        Some(Box::new(Session { fake: self, wanted, wrote: Mutex::new(false) }))
    }
    fn waits(&self, _: &EqDevice) -> bool {
        *self.waits.lock().unwrap()
    }
    fn ask(&self, _: &EqDevice) {
        self.steps.lock().unwrap().push("ask".into());
        *self.waits.lock().unwrap() = false;
    }
    /// Whole decibels of pre-amp, tenths of a band's.
    fn rounded(&self, _: &EqDevice, curve: &OnboardCurve) -> Option<OnboardCurve> {
        let bands = curve.bands.iter().map(|b| SoundBand { freq: b.freq.round(), gain_db: (b.gain_db * 10.).round() / 10., q: (b.q * 100.).round() / 100., ..*b }).collect();
        Some(OnboardCurve { bands, preamp_db: curve.preamp_db.floor() })
    }
}

impl EqSession for Session<'_> {
    fn read(&self) -> Option<Reading> {
        if !(self.wanted)() || self.fake.waits(&self.fake.find(DAC)?) || !self.fake.step("read") || !(self.wanted)() {
            return None;
        }
        let mut d = self.fake.device.lock().unwrap();
        if d.away > 0 {
            d.away -= 1;
            return None;
        }
        Some(Reading { curve: d.playing.clone(), slot: Some(d.slot.to_string()), saving: self.fake.saving.lock().unwrap().clone().filter(|_| d.slot == 7) })
    }
    fn write(&self, curve: &OnboardCurve) -> bool {
        if !(self.wanted)() || !self.fake.step("write") {
            return false;
        }
        *self.wrote.lock().unwrap() = true;
        let mut taken = curve.clone();
        if *self.fake.drops.lock().unwrap() {
            taken.bands[0].gain_db = 0.;
        }
        self.fake.device.lock().unwrap().playing = taken;
        (self.wanted)()
    }
    fn store(&self, _: &OnboardCurve) -> bool {
        if !(self.wanted)() || !self.fake.step("store") {
            return false;
        }
        let restarts = self.fake.saving.lock().unwrap().as_ref().is_some_and(|s| s.restarts);
        let mut d = self.fake.device.lock().unwrap();
        d.stored = d.playing.clone();
        if restarts {
            d.unit += 1;
            d.away = 2;
            drop(d);
            // The system moves the music to the speaker while it is gone.
            self.fake.eq().route(SPEAKER.into());
        }
        !*self.fake.mute.lock().unwrap()
    }
    fn wrote(&self) -> bool {
        *self.wrote.lock().unwrap()
    }
    fn unit(&self) -> Option<String> {
        Some(self.fake.device.lock().unwrap().unit.to_string())
    }
    fn relink(&self) {
        self.fake.steps.lock().unwrap().push("relink".into());
    }
    fn rest(&self, _: u32) {}
}

#[derive(Default)]
struct Seen(Mutex<Vec<OnboardView>>);
impl OnboardListener for Seen {
    fn changed(&self, view: OnboardView) {
        self.0.lock().unwrap().push(view);
    }
}

struct Rig {
    _dir: nori_testdir::TempDir,
    settings: Arc<Settings>,
    fake: Arc<Fake>,
    seen: Arc<Seen>,
    /// Whether nori's equalizer was left out, each time that turned.
    bypassed: Arc<Mutex<Vec<bool>>>,
    eq: Arc<OnboardEq>,
}

fn rig(saving: Option<Saving>) -> Rig {
    let dir = nori_testdir::TempDir::new("onboard-eq");
    let settings = Settings::new();
    settings.open(&dir.join("nori.db").display().to_string()).unwrap();
    let held = OnboardCurve { bands: vec![band(EqKind::Peaking, 1000., 3., 1.)], preamp_db: -3. };
    let device = Device { playing: held.clone(), stored: held, slot: 7, unit: 1, silent: false, away: 0 };
    let fake = Arc::new(Fake { device: Mutex::new(device), steps: Mutex::default(), saving: Mutex::new(saving), spoken_for: Mutex::new(true), waits: Mutex::default(), meets: Mutex::default(), drops: Mutex::default(), mute: Mutex::default(), eq: Mutex::default() });
    let (seen, bypassed) = (Arc::new(Seen::default()), Arc::new(Mutex::new(Vec::new())));
    let (turns, me) = (bypassed.clone(), fake.clone());
    let turned = move || {
        let eq = me.eq();
        turns.lock().unwrap().push(eq.bypasses());
    };
    let eq = OnboardEq::new(settings.clone(), fake.clone(), seen.clone(), Box::new(turned), Arc::new(|work| work()));
    *fake.eq.lock().unwrap() = Arc::downgrade(&eq);
    Rig { _dir: dir, settings, fake, seen, bypassed, eq }
}

fn writable() -> Option<Saving> {
    Some(Saving { limits: limits(), settle_ms: 10, restarts: false })
}

fn sound() -> SoundSettings {
    prefs_sound(StoredPrefs { eq_mode: EqMode::Parametric, eq_bands: vec![band(EqKind::Peaking, 100.4, -2.04, 1.), band(EqKind::HighShelf, 8000., 4., 0.7)], eq_preamp_db: Some(-4.5), ..Default::default() })
}

impl Rig {
    fn on_device(&self) {
        self.eq.route(DAC.into());
        self.eq.choose(EqPlace::Device);
        assert!(self.eq.bypasses());
    }
    fn fitted(&self) -> OnboardCurve {
        self.eq.preview(sound());
        match self.eq.view().save {
            OnboardSave::Preview { fit } => fit.curve,
            other => panic!("{other:?}"),
        }
    }
    fn saves(&self) -> Vec<OnboardSave> {
        self.seen.0.lock().unwrap().iter().map(|v| v.save.clone()).collect()
    }
    fn holds(&self) -> OnboardCurve {
        self.fake.device.lock().unwrap().stored.clone()
    }
}

#[test]
fn an_output_no_plugin_speaks_for_shows_and_asks_nothing() {
    let r = rig(writable());
    *r.fake.spoken_for.lock().unwrap() = false;
    r.eq.route(DAC.into());
    r.eq.refresh();
    r.eq.allow();
    r.eq.choose(EqPlace::Device);
    r.eq.preview(sound());
    r.eq.save();
    assert_eq!(r.eq.view(), OnboardView { output: DAC.into(), ..OnboardView::hidden() });
    assert!(!r.eq.bypasses() && r.fake.steps.lock().unwrap().is_empty());
}

#[test]
fn a_device_is_read_as_it_plays_and_again_only_when_asked() {
    let r = rig(None);
    r.eq.route(DAC.into());
    let view = r.eq.view();
    assert!(matches!(view.read, OnboardRead::Ready { writable: false, active: true, can_copy: true, .. }));
    assert!(view.choice && !view.on_device);
    r.eq.route(DAC.into());
    r.eq.plugins_changed();
    assert_eq!(*r.fake.steps.lock().unwrap(), ["read"], "neither the same output nor other plugins read it again");
    r.eq.refresh();
    assert_eq!(r.fake.steps.lock().unwrap().len(), 2);
}

#[test]
fn only_a_tap_has_the_system_ask() {
    let r = rig(writable());
    *r.fake.waits.lock().unwrap() = true;
    r.eq.route(DAC.into());
    assert_eq!(r.eq.view().read, OnboardRead::Permission);
    r.eq.refresh();
    assert!(r.fake.steps.lock().unwrap().is_empty());
    r.eq.allow();
    assert!(matches!(r.eq.view().read, OnboardRead::Ready { writable: true, .. }));
    assert_eq!(*r.fake.steps.lock().unwrap(), ["ask", "read"]);
}

#[test]
fn a_save_is_previewed_confirmed_written_checked_stored_and_read_back() {
    let r = rig(writable());
    r.on_device();
    let draft = r.fitted();
    assert_eq!((draft.preamp_db, draft.bands[0].freq, draft.bands[0].gain_db), (-5., 100., -2.));
    assert!(r.fake.sent().is_empty(), "a preview sends nothing");
    r.fake.steps.lock().unwrap().clear();
    r.eq.save();
    assert_eq!(*r.fake.steps.lock().unwrap(), ["read", "write", "read", "store", "read"]);
    assert_eq!((r.eq.view().save, r.holds()), (OnboardSave::Confirmed, draft));
    assert!(r.saves().contains(&OnboardSave::Saving));
    r.eq.refresh();
    assert_eq!(r.eq.view().save, OnboardSave::Confirmed, "read again the same");
    r.eq.save();
    assert_eq!(r.fake.sent().len(), 2, "another save needs another preview");
}

/// Whatever goes wrong before the values are read back, nothing is stored.
#[test]
fn a_device_that_changes_or_fails_midway_never_stores() {
    for (at, meets, save, sent) in [
        (0, Meets::Button, OnboardSave::Changed, 0),
        (0, Meets::Silence, OnboardSave::NotSaved, 0),
        (1, Meets::Silence, OnboardSave::NotSaved, 1),
        (2, Meets::Button, OnboardSave::Unconfirmed, 1),
        (2, Meets::Silence, OnboardSave::Unconfirmed, 1),
    ] {
        let r = rig(writable());
        r.on_device();
        r.fitted();
        let was = r.holds();
        r.fake.steps.lock().unwrap().clear();
        *r.fake.meets.lock().unwrap() = Some((at, meets));
        r.eq.save();
        assert_eq!((r.eq.view().save, r.fake.sent().len(), r.holds()), (save, sent, was), "{at} {meets:?}");
    }
    let r = rig(writable());
    r.on_device();
    r.fitted();
    *r.fake.drops.lock().unwrap() = true;
    r.eq.save();
    assert_eq!((r.eq.view().save, r.fake.sent()), (OnboardSave::Unconfirmed, vec!["write".to_string()]), "a value it didn't take is caught first");
}

#[test]
fn confirming_a_store_needs_both_its_acknowledgment_and_a_matching_read() {
    for after_store in [None, Some(Meets::Silence), Some(Meets::Button)] {
        let r = rig(writable());
        r.on_device();
        let draft = r.fitted();
        r.fake.steps.lock().unwrap().clear();
        // Either the store goes unacknowledged, or the final read fails or shows another slot.
        *r.fake.mute.lock().unwrap() = after_store.is_none();
        *r.fake.meets.lock().unwrap() = after_store.map(|m| (4, m));
        r.eq.save();
        assert_eq!(r.fake.sent(), ["write", "store"], "{after_store:?}");
        assert_eq!(r.holds(), draft);
        assert_eq!(r.eq.view().save, OnboardSave::Unconfirmed, "{after_store:?}");
    }
}

#[test]
fn leaving_or_turning_the_plugin_off_ends_a_save_before_it_stores() {
    for meets in [Meets::Leaves, Meets::PluginOff] {
        let r = rig(writable());
        r.on_device();
        r.fitted();
        r.fake.steps.lock().unwrap().clear();
        *r.fake.meets.lock().unwrap() = Some((2, meets));
        // The step that meets it runs with the session open, as a route from another thread does.
        r.eq.save();
        assert_eq!(r.fake.sent(), ["write"], "{meets:?}");
        assert!(!r.eq.bypasses(), "nori's equalizer is back");
        assert_eq!(*r.bypassed.lock().unwrap(), [true, false]);
        *r.fake.spoken_for.lock().unwrap() = true;
        r.eq.route(DAC.into());
        r.eq.plugins_changed();
        assert_eq!(r.eq.view().save, OnboardSave::Changed, "it plays what was written and never stored");
    }
}

/// The music goes to the speaker while the device is gone, with nori's equalizer, and the save ends as the
/// device is back.
#[test]
fn a_device_that_restarts_to_store_is_waited_for() {
    let r = rig(Some(Saving { restarts: true, ..writable().unwrap() }));
    r.on_device();
    let draft = r.fitted();
    r.eq.save();
    assert!(r.saves().contains(&OnboardSave::Restarting));
    assert_eq!(r.fake.steps.lock().unwrap().iter().filter(|s| *s == "relink").count(), 3);
    assert_eq!(r.holds(), draft);
    assert_eq!((r.eq.view().output.as_str(), r.eq.bypasses()), (SPEAKER, false), "the speaker still plays");
    r.eq.route(DAC.into());
    assert!(r.eq.bypasses());
    assert_eq!(r.eq.view().save, OnboardSave::Confirmed);
    assert_eq!(*r.bypassed.lock().unwrap(), [true, false, true]);
}

#[test]
fn a_device_changed_by_its_button_is_shown_and_left_alone() {
    let r = rig(writable());
    r.on_device();
    r.fake.device.lock().unwrap().slot = 8;
    r.eq.refresh();
    assert_eq!(r.eq.view().save, OnboardSave::Changed);
    assert!(matches!(r.eq.view().read, OnboardRead::Ready { writable: false, .. }));
    r.eq.preview(sound());
    r.eq.save();
    assert!(r.fake.sent().is_empty());
    r.fake.device.lock().unwrap().silent = true;
    r.eq.refresh();
    assert_eq!((r.eq.view().read, r.eq.view().save), (OnboardRead::Failed, OnboardSave::Idle), "nothing to show of the change");
}

#[test]
fn another_unit_than_the_one_previewed_gets_nothing() {
    let r = rig(writable());
    r.on_device();
    r.fitted();
    r.fake.device.lock().unwrap().unit = 2;
    r.eq.save();
    assert_eq!((r.eq.view().save, r.eq.view().read), (OnboardSave::NotSaved, OnboardRead::Failed));
    assert!(r.fake.sent().is_empty());
}

#[test]
fn a_curve_out_of_reach_is_refused_with_the_limit_it_breaks() {
    let r = rig(writable());
    r.on_device();
    let refused = |change: &dyn Fn(&mut SoundSettings)| {
        let mut s = sound();
        change(&mut s);
        r.eq.preview(s);
        r.eq.save();
        match r.eq.view().save {
            OnboardSave::Refused { limit } => limit,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(refused(&|s| s.eq_preamp_db = Some(3.)), EqLimit::PreampDb { min: -24., max: 0. });
    assert_eq!(refused(&|s| s.eq_bands[0].gain_db = -13.), EqLimit::GainDb { min: -12., max: 12. });
    assert_eq!(refused(&|s| s.eq_bands[0].freq = 21000.), EqLimit::FreqHz { min: 20., max: 20000. });
    assert_eq!(refused(&|s| s.eq_bands[1].q = 8.), EqLimit::Q { min: 0.1, max: 7. }, "a shelf's own range");
    assert_eq!(refused(&|s| s.eq_bands[0].channel = BandChannel::Left), EqLimit::Channels);
    assert!(r.fake.sent().is_empty());
    // A curve of other kinds, or a graphic one, is fitted; the error says how far off it is.
    let mut s = sound();
    (s.eq_mode, s.eq_graphic, s.eq_preamp_db) = (EqMode::Graphic, vec![3., 2., 0., -1., -2., 0., 1., 2., 1., 0.], None);
    r.eq.preview(s);
    assert!(matches!(r.eq.view().save, OnboardSave::Preview { fit } if fit.rms_db < 2. && fit.curve.bands.len() <= 10));
}

#[test]
fn preview_fits_the_device_band_count_and_filter_kinds() {
    let mut s = sound();
    (s.eq_mode, s.eq_graphic, s.eq_preamp_db) = (EqMode::Graphic, vec![3., 2., 0., -1., -2., 0., 1., 2., 1., 0.], None);
    for bands in [5, 8, 9] {
        let limits = EqLimits { bands, kinds: vec![EqKind::Peaking], q: EqSpan { min: 0.25, max: 6. }, ..limits() };
        let r = rig(Some(Saving { limits, ..writable().unwrap() }));
        r.on_device();
        r.eq.preview(s.clone());
        let OnboardSave::Preview { fit } = r.eq.view().save else { panic!("{:?}", r.eq.view().save) };
        assert!(fit.rms_db < 1.5, "{fit:?}");
        assert!(fit.curve.bands.len() <= bands && fit.curve.bands.iter().all(|b| b.kind == EqKind::Peaking));
        r.eq.save();
        assert_eq!(r.holds(), fit.curve);
    }
}

#[test]
fn a_device_without_a_preamp_fits_automatic_attenuation_as_cuts() {
    let limits = EqLimits { bands: 5, preamp_db: EqSpan { min: 0., max: 0. }, ..limits() };
    let r = rig(Some(Saving { limits, ..writable().unwrap() }));
    r.on_device();
    let mut s = sound();
    r.eq.preview(s.clone());
    assert!(matches!(r.eq.view().save, OnboardSave::Refused { limit: EqLimit::PreampDb { .. } }), "manual preamp");
    s.eq_preamp_db = None;
    r.eq.preview(s);
    let OnboardSave::Preview { fit } = r.eq.view().save else { panic!("{:?}", r.eq.view().save) };
    assert!(fit.rms_db < 0.5, "{fit:?}");
    assert_eq!(fit.curve.preamp_db, 0.);
    assert!(fit.curve.bands.iter().all(|b| b.gain_db <= 0.));
    r.eq.save();
    assert_eq!(r.holds(), fit.curve);
}

#[test]
fn the_plugin_can_reject_a_shelf_the_bank_limits_allow() {
    let limits = EqLimits { bands: 5, preamp_db: EqSpan { min: 0., max: 0. }, ..limits() };
    let mut s = sound();
    s.eq_preamp_db = None;
    s.eq_bands = vec![band(EqKind::HighShelf, 8000., 8., 0.7)];
    let mut attempts = 0;
    let fit = fit(&limits, &s, |c| {
        attempts += 1;
        c.bands.iter().all(|b| b.kind == EqKind::Peaking || b.gain_db.abs() <= 6.).then(|| c.clone())
    })
    .unwrap();
    assert_eq!(attempts, 2);
    assert!(fit.curve.bands.iter().all(|b| b.kind == EqKind::Peaking && b.gain_db <= 0.));
    assert!(fit.rms_db < 1., "{fit:?}");
}

#[test]
fn the_place_is_kept_per_output_and_only_for_its_plugin() {
    let r = rig(writable());
    r.on_device();
    let before = r.settings.current().unwrap();
    r.eq.route("USB: Other DAC".into());
    assert!(!r.eq.bypasses());
    r.eq.route(DAC.into());
    assert!(r.eq.bypasses());
    let device = |plugin: &str| EqDevice { plugin: plugin.into(), version: "1".into(), id: "x".into(), name: "x".into() };
    assert_eq!(place(&r.settings, DAC, &device("com.example.other")), EqPlace::Nori);
    assert_eq!(place(&r.settings, DAC, &device("fm.nori.test")), EqPlace::Device);
    // Turned off, nori's equalizer is back; on again, so is the choice.
    *r.fake.spoken_for.lock().unwrap() = false;
    r.eq.plugins_changed();
    assert!(!r.eq.bypasses() && r.eq.view().read == OnboardRead::Hidden);
    *r.fake.spoken_for.lock().unwrap() = true;
    r.eq.plugins_changed();
    assert!(r.eq.bypasses());
    r.eq.choose(EqPlace::Nori);
    assert!(!r.eq.bypasses());
    assert_eq!(r.settings.current().unwrap(), before, "nori's own curve is never touched");
    assert_eq!(*r.bypassed.lock().unwrap(), [true, false, true, false, true, false]);
}

#[test]
fn choosing_the_device_needs_a_read() {
    let r = rig(writable());
    r.fake.device.lock().unwrap().silent = true;
    r.eq.route(DAC.into());
    assert_eq!(r.eq.view().read, OnboardRead::Failed);
    r.eq.choose(EqPlace::Device);
    assert!(!r.eq.bypasses() && !r.eq.view().choice);
}
