//! A device's own equalizer through the plugin speaking for it (`onboard-eq`), as nori's controller
//! (`nori_devices::onboard_eq`) asks for it. A plugin is known to speak for an output by its manifest
//! alone; it starts once its device plays. What it answers is taken for a claim: numbers are checked, and
//! over USB no report that changes the device goes out but in the step of a confirmed save it belongs to
//! (usb.rs).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use nori_devices::onboard_eq::controller::{OnboardEq, OnboardListener};
use nori_devices::onboard_eq::{EqDevice, EqLimits, EqSession, EqSpan, Equalizers, OnboardCurve, Purpose, Reading, Saving, Wanted};
use nori_model::EqKind;
use nori_player::outputs::OutputPort;
use nori_settings::settings::{BandChannel, SoundBand};
use nori_settings::settings_store::Settings;

use crate::runtime::equalizer::wit;
use crate::runtime::equalizer::Equalizer as Export;
use crate::usb::Step;
use crate::{Plugins, Store};

/// How long one call is waited for: a plugin compiles before its first, and reads a band per report.
const BUDGET: Duration = Duration::from_secs(60);
/// The most bands taken from a plugin, and the most characters of a slot's name.
const MOST_BANDS: usize = 64;
const SLOT_CHARS: usize = 24;

fn kind_in(k: wit::BandKind) -> EqKind {
    use wit::BandKind as B;
    match k {
        B::Peaking => EqKind::Peaking,
        B::LowShelf => EqKind::LowShelf,
        B::HighShelf => EqKind::HighShelf,
        B::LowPass => EqKind::LowPass,
        B::HighPass => EqKind::HighPass,
        B::BandPass => EqKind::BandPass,
        B::AllPass => EqKind::AllPass,
        B::Notch => EqKind::Notch,
        B::LowShelfSlope => EqKind::LowShelfSlope,
        B::HighShelfSlope => EqKind::HighShelfSlope,
    }
}

fn kind_out(k: EqKind) -> wit::BandKind {
    use wit::BandKind as B;
    match k {
        EqKind::Peaking => B::Peaking,
        EqKind::LowShelf => B::LowShelf,
        EqKind::HighShelf => B::HighShelf,
        EqKind::LowPass => B::LowPass,
        EqKind::HighPass => B::HighPass,
        EqKind::BandPass => B::BandPass,
        EqKind::AllPass => B::AllPass,
        EqKind::Notch => B::Notch,
        EqKind::LowShelfSlope => B::LowShelfSlope,
        EqKind::HighShelfSlope => B::HighShelfSlope,
    }
}

/// None when a value is no number, or it has more bands than any equalizer.
fn curve_in(c: wit::Curve) -> Option<OnboardCurve> {
    let sane = c.bands.len() <= MOST_BANDS && c.preamp_db.is_finite() && c.bands.iter().all(|b| [b.freq_hz, b.gain_db, b.q].iter().all(|v| v.is_finite()) && b.freq_hz > 0.0 && b.q > 0.0);
    sane.then(|| OnboardCurve { bands: c.bands.into_iter().map(|b| SoundBand { kind: kind_in(b.kind), freq: b.freq_hz, gain_db: b.gain_db, q: b.q, channel: BandChannel::Both }).collect(), preamp_db: c.preamp_db })
}

fn curve_out(c: &OnboardCurve) -> wit::Curve {
    wit::Curve { bands: c.bands.iter().map(|b| wit::Band { kind: kind_out(b.kind), freq_hz: b.freq, gain_db: b.gain_db, q: b.q }).collect(), preamp_db: c.preamp_db }
}

fn saving_in(s: wit::Saving) -> Saving {
    let span = |s: wit::Span| EqSpan { min: s.min, max: s.max };
    let l = s.limits;
    let limits = EqLimits { bands: l.bands as usize, kinds: l.kinds.into_iter().map(kind_in).collect(), freq_hz: span(l.freq_hz), gain_db: span(l.gain_db), q: span(l.q), shelf_q: span(l.shelf_q), preamp_db: span(l.preamp_db) };
    Saving { limits, settle_ms: s.settle_ms, restarts: s.restarts }
}

/// The plugins as nori's controller reaches devices through them.
struct Speaking(Weak<Plugins>);

impl Speaking {
    /// `f` on the plugin's `onboard-eq`; None when it can't run, fails or takes too long.
    fn call<R: Send + 'static>(&self, plugin: &str, f: impl FnOnce(&Export, &mut Store) -> crate::CallResult<R> + Send + 'static) -> Option<R> {
        let plugins = self.0.upgrade()?;
        let worker = plugins.worker(plugin)?;
        plugins.within(
            BUDGET,
            worker.call(move |s, _| {
                let export = s.data().equalizer.clone().ok_or_else(|| wasmtime::Error::msg("no onboard-eq export"))?;
                f(&export, s)
            }),
        )
    }
}

/// The plugin's error said in the log; None for it.
fn told<T>(device: &EqDevice, what: &str, r: Result<T, crate::runtime::types::Error>) -> Option<T> {
    r.map_err(|e| nori_model::alog::info(&format!("plugin {}: {what} {}: {:?} {}", device.plugin, device.name, e.kind, e.detail))).ok()
}

impl Equalizers for Speaking {
    fn find(&self, output: &str) -> Option<EqDevice> {
        let plugins = self.0.upgrade()?;
        plugins.running().into_iter().find_map(|i| {
            let e = i.manifest.equalizer(output)?;
            // A saved choice must not bypass software EQ on a build without USB access.
            if e.port == OutputPort::Usb && plugins.usb.platform().is_none() {
                return None;
            }
            Some(EqDevice { plugin: i.manifest.id.clone(), version: i.manifest.version.clone(), id: e.id.clone(), name: e.name.clone() })
        })
    }

    fn open(&self, device: &EqDevice, purpose: Purpose, wanted: Wanted) -> Option<Box<dyn EqSession + '_>> {
        let plugins = self.0.upgrade()?;
        let (saves, unit) = match purpose {
            Purpose::Read => (false, None),
            Purpose::Save { unit } => (true, unit),
        };
        let bus = plugins.usb.hold(&device.plugin, saves, unit, wanted.clone())?;
        Some(Box::new(Speech { to: self, device: device.clone(), bus: Arc::new(bus), wanted, wrote: Default::default() }))
    }

    fn waits(&self, device: &EqDevice) -> bool {
        self.0.upgrade().is_some_and(|p| !p.unallowed(&device.plugin).is_empty())
    }

    fn ask(&self, device: &EqDevice) {
        if let Some(plugins) = self.0.upgrade() {
            plugins.ask_usb(device.plugin.clone());
        }
    }

    fn rounded(&self, device: &EqDevice, curve: &OnboardCurve) -> Option<OnboardCurve> {
        let (id, curve) = (device.id.clone(), curve_out(curve));
        self.call(&device.plugin, move |e, s| e.nori_plugin_onboard_eq().call_rounded(s, &id, &curve)).flatten().and_then(curve_in)
    }
}

/// A session with a device through its plugin, holding the USB bus: the device stays open over its calls.
struct Speech<'a> {
    to: &'a Speaking,
    device: EqDevice,
    bus: Arc<crate::usb::Session>,
    wanted: Wanted,
    /// A plugin's `write` ran. Over Bluetooth nori doesn't see what it sent.
    wrote: AtomicBool,
}

impl Speech<'_> {
    /// Whether the plugin's device is reached over USB, where the bus tells what was sent and to which unit.
    fn usb(&self) -> bool {
        self.to.0.upgrade().is_some_and(|p| p.manifest(&self.device).is_some_and(|m| m.equalizers.iter().any(|e| e.id == self.device.id && e.port == OutputPort::Usb)))
    }

    /// `f` with the bus letting `step`'s reports through, while the session is wanted.
    fn stepped<R: Send + 'static>(&self, step: Step, f: impl FnOnce(&Export, &mut Store) -> crate::CallResult<R> + Send + 'static) -> Option<R> {
        if !(self.wanted)() {
            return None;
        }
        // Other callbacks can be ahead of this call on the worker. Only the EQ export gets
        // the grant, and a call that timed out in the queue must not revive the session.
        let bus = Arc::downgrade(&self.bus);
        self.to.call(&self.device.plugin, move |export, store| {
            let session = bus.upgrade().ok_or_else(|| wasmtime::Error::msg("USB session ended"))?;
            session.step(step);
            drop(session);
            let result = f(export, store);
            if let Some(session) = bus.upgrade() {
                session.step(Step::Read);
            }
            result
        })
    }
}

impl EqSession for Speech<'_> {
    fn read(&self) -> Option<Reading> {
        let id = self.device.id.clone();
        let state = self.stepped(Step::Read, move |e, s| e.nori_plugin_onboard_eq().call_read(s, &id)).and_then(|r| told(&self.device, "could not read", r))?;
        let curve = curve_in(state.curve)?;
        // Over USB nori saves only where the manifest says how, whatever the plugin answers.
        let may = !self.usb() || self.to.0.upgrade()?.manifest(&self.device)?.saves_usb();
        let slot = state.slot.map(|s| s.chars().filter(|c| !c.is_control()).take(SLOT_CHARS).collect());
        Some(Reading { curve, slot, saving: state.saving.filter(|_| may).map(saving_in) })
    }

    fn write(&self, curve: &OnboardCurve) -> bool {
        let (id, curve) = (self.device.id.clone(), curve_out(curve));
        self.wrote.store(true, Ordering::SeqCst);
        self.stepped(Step::Write, move |e, s| e.nori_plugin_onboard_eq().call_write(s, &id, &curve)).and_then(|r| told(&self.device, "could not write to", r)).is_some()
    }

    fn store(&self, curve: &OnboardCurve) -> bool {
        let (id, curve) = (self.device.id.clone(), curve_out(curve));
        self.stepped(Step::Store, move |e, s| e.nori_plugin_onboard_eq().call_store(s, &id, &curve)).and_then(|r| told(&self.device, "could not store on", r)).is_some()
    }

    fn wrote(&self) -> bool {
        if self.usb() { self.bus.wrote() } else { self.wrote.load(Ordering::SeqCst) }
    }

    fn unit(&self) -> Option<String> {
        self.bus.unit()
    }

    fn relink(&self) {
        self.bus.relink();
    }
}

impl Plugins {
    fn manifest(&self, device: &EqDevice) -> Option<Arc<crate::Manifest>> {
        self.running().into_iter().find(|i| i.manifest.id == device.plugin).map(|i| i.manifest)
    }

    /// The playing device's own equalizer, once the client made it ([`Plugins::onboard_eq`]).
    pub fn onboard(&self) -> Option<&Arc<OnboardEq>> {
        self.onboard.get()
    }

    /// Whether the playing device has the equalizer: not while a cast has the music.
    pub(crate) fn bypassed(&self) -> bool {
        !self.casting.load(Ordering::SeqCst) && self.onboard().is_some_and(|o| o.bypasses())
    }

    /// A cast took the music (`on`) or gave it back.
    pub(crate) fn cast_has_music(&self, on: bool) {
        if self.casting.swap(on, Ordering::SeqCst) != on && self.onboard().is_some_and(|o| o.bypasses()) {
            self.side.laid("");
        }
    }

    /// The plugins changed: another may speak for the playing output, or none.
    pub(crate) fn equalizers_changed(&self) {
        if let Some(o) = self.onboard() {
            o.plugins_changed();
        }
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Plugins {
    /// The equalizer of the device playing, through the plugin speaking for it. The client makes it once
    /// and says where the music goes ([`OnboardEq::route`]). While it runs on a device, nori's own
    /// is left out of the settings laid by the plugins.
    pub fn onboard_eq(&self, settings: Arc<Settings>, listener: Arc<dyn OnboardListener>) -> Arc<OnboardEq> {
        let me = self.me.clone();
        let bypassed = move || {
            if let Some(p) = me.upgrade() {
                p.side.laid("");
            }
        };
        let run = |work: Box<dyn FnOnce() + Send>| {
            let _ = std::thread::Builder::new().name("nori-onboard-eq".into()).spawn(work);
        };
        let eq = OnboardEq::new(settings, Arc::new(Speaking(self.me.clone())), listener, Box::new(bypassed), Arc::new(run));
        self.onboard.get_or_init(|| eq).clone()
    }
}
