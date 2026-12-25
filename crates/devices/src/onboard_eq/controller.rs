//! What the equalizer shows of a device's own equalizer and what it may do, for every client: a client
//! routes the playing output to it, draws the [`OnboardView`] it hands back and passes on the listener's
//! taps. A device is read when it starts playing and when the equalizer opens, never in between.

use super::fit::{fit, EqLimit, OnboardFit};
use super::session::{self, Outcome};
use super::{keep_place, place, EqDevice, EqPlace, Equalizers, OnboardCurve, Purpose, Reading, Wanted};
use nori_settings::settings::SoundSettings;
use nori_settings::settings_store::Settings;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Where a client draws each new view, from whichever thread changed it.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait OnboardListener: Send + Sync {
    fn changed(&self, view: OnboardView);
}

/// What nori knows of the device's curve. Never a guess kept from before: a failed read is Failed, not flat.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum OnboardRead {
    /// No plugin speaks for the playing output.
    Hidden,
    /// The system waits for the listener to allow the device: an Allow action calls [`OnboardEq::allow`].
    Permission,
    Reading,
    Failed,
    /// `writable`: a curve can be saved to it as it stands.
    Ready { curve: OnboardCurve, slot: Option<String>, active: bool, can_copy: bool, writable: bool },
}

/// Where saving stands.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum OnboardSave {
    Idle,
    /// nori's curve breaks this limit. Nothing is held to it in silence.
    Refused { limit: EqLimit },
    /// Not saved yet: shows `fit`, and Save asks to confirm.
    Preview { fit: OnboardFit },
    Saving,
    /// The device left to store the curve and is waited for.
    Restarting,
    /// Saved, and read back as previewed.
    Confirmed,
    /// The device's curve changed since nori last read it. The read shows it; nothing was sent.
    Changed,
    /// Nothing was sent.
    NotSaved,
    /// Something was sent and the result is unknown. The read is what the device said after, or Failed.
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct OnboardView {
    pub output: String,
    /// The device's name, while a plugin speaks for the playing output.
    pub name: Option<String>,
    pub read: OnboardRead,
    /// Show the choice In nori or On the device.
    pub choice: bool,
    /// The equalizer runs on the device.
    pub on_device: bool,
    /// The choice couldn't be kept; it stayed as it was.
    pub choice_failed: bool,
    pub save: OnboardSave,
}

impl OnboardView {
    pub fn hidden() -> OnboardView {
        OnboardView { output: String::new(), name: None, read: OnboardRead::Hidden, choice: false, on_device: false, choice_failed: false, save: OnboardSave::Idle }
    }
}

struct Ready {
    reading: Reading,
    unit: Option<String>,
}

struct Inner {
    /// The output the device's section is about, and the one playing: apart only while a device restarts.
    output: String,
    playing: String,
    device: Option<EqDevice>,
    /// Shown while there is no [`Ready`].
    read: OnboardRead,
    ready: Option<Ready>,
    place: EqPlace,
    choice_failed: bool,
    save: OnboardSave,
    /// The output `save` is about: a save goes on though the listener left its output.
    saved: String,
    /// The reading a preview was fitted over; a save needs it unchanged.
    preview: Option<(Reading, OnboardFit)>,
    /// The last reading, with its output, to notice a change on the device.
    last: Option<(String, Reading)>,
}

impl Inner {
    fn on_device(&self) -> bool {
        self.device.is_some() && self.place == EqPlace::Device
    }

    fn bypasses(&self) -> bool {
        self.on_device() && self.playing == self.output
    }

    fn set_save(&mut self, save: OnboardSave) {
        self.saved.clone_from(&self.output);
        self.save = save;
    }

    fn busy(&self) -> bool {
        matches!(self.save, OnboardSave::Saving | OnboardSave::Restarting)
    }

    fn view(&self) -> OnboardView {
        let read = match &self.ready {
            Some(Ready { reading: r, .. }) => OnboardRead::Ready { curve: r.curve.clone(), slot: r.slot.clone(), active: r.curve.active(), can_copy: r.curve.can_copy(), writable: r.saving.is_some() },
            None => self.read.clone(),
        };
        OnboardView {
            output: self.output.clone(),
            name: self.device.as_ref().map(|d| d.name.clone()),
            read,
            choice: self.device.is_some() && (self.ready.is_some() || self.on_device()),
            on_device: self.on_device(),
            choice_failed: self.choice_failed,
            save: if self.on_device() && self.saved == self.output { self.save.clone() } else { OnboardSave::Idle },
        }
    }

    /// A preview or a refusal goes with the read it was made over; what a save came to stays.
    fn drop_preview(&mut self) {
        self.preview = None;
        if matches!(self.save, OnboardSave::Preview { .. } | OnboardSave::Refused { .. }) {
            self.save = OnboardSave::Idle;
        }
    }

    fn read_done(&mut self, read: Result<Ready, OnboardRead>) {
        self.preview = None;
        match read {
            Ok(ready) => {
                let same = |a: &Reading, b: &Reading| a.curve == b.curve && a.slot == b.slot;
                let save = match &self.last {
                    Some((output, last)) if *output == self.output && !same(last, &ready.reading) => OnboardSave::Changed,
                    Some((output, _)) if *output == self.output && self.saved == self.output && self.save == OnboardSave::Confirmed => OnboardSave::Confirmed,
                    _ => OnboardSave::Idle,
                };
                self.set_save(save);
                self.last = Some((self.output.clone(), ready.reading.clone()));
                self.ready = Some(ready);
            }
            Err(state) => {
                self.read = state;
                self.ready = None;
                // There are no latest settings to point to.
                if self.save == OnboardSave::Changed {
                    self.save = OnboardSave::Idle;
                }
            }
        }
    }
}

/// Runs a piece of work that waits on a device, off the caller's thread; a test runs it at once.
pub type Run = Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>;

/// The equalizer of the playing device. One per app, made by the plugin host (`Plugins::onboard_eq`). No
/// method here waits on a device.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct OnboardEq {
    settings: Arc<Settings>,
    equalizers: Arc<dyn Equalizers>,
    listener: Arc<dyn OnboardListener>,
    /// Hears whether nori's own equalizer is left out change.
    bypassed: Box<dyn Fn() + Send + Sync>,
    run: Run,
    inner: Mutex<Inner>,
    /// Raised by every route and read: a session of an older one sends nothing more.
    generation: Arc<AtomicU64>,
    /// One session at a time.
    session: Mutex<()>,
    me: std::sync::Weak<OnboardEq>,
}

impl OnboardEq {
    /// `bypassed` is told, with nothing held, each time [`OnboardEq::bypasses`] turns.
    pub fn new(settings: Arc<Settings>, equalizers: Arc<dyn Equalizers>, listener: Arc<dyn OnboardListener>, bypassed: Box<dyn Fn() + Send + Sync>, run: Run) -> Arc<OnboardEq> {
        Arc::new_cyclic(|me| OnboardEq {
            settings,
            equalizers,
            listener,
            bypassed,
            run,
            inner: Mutex::new(Inner {
                output: String::new(),
                playing: String::new(),
                device: None,
                read: OnboardRead::Hidden,
                ready: None,
                place: EqPlace::Nori,
                choice_failed: false,
                save: OnboardSave::Idle,
                saved: String::new(),
                preview: None,
                last: None,
            }),
            generation: Arc::default(),
            session: Mutex::new(()),
            me: me.clone(),
        })
    }

    /// Whether nori leaves its own equalizer out: the device playing does it.
    pub fn bypasses(&self) -> bool {
        self.lock().bypasses()
    }

    /// The plugins changed: the playing output may have another speaking for it, or none.
    pub fn plugins_changed(&self) {
        let playing = {
            let s = self.lock();
            // The device a save waits for is still spoken for.
            if s.save == OnboardSave::Restarting && self.equalizers.find(&s.output) == s.device {
                return;
            }
            s.playing.clone()
        };
        self.route_to(playing, false);
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lets `s` go and says what changed since `was`, whether nori's equalizer was left out.
    fn tell(&self, s: MutexGuard<'_, Inner>, was: bool) {
        let (view, now) = (s.view(), s.bypasses());
        drop(s);
        if now != was {
            (self.bypassed)();
        }
        self.listener.changed(view);
    }

    fn later(&self, work: impl FnOnce(&OnboardEq) + Send + 'static) {
        let me = self.me.clone();
        (self.run)(Box::new(move || {
            if let Some(me) = me.upgrade() {
                work(&me);
            }
        }));
    }

    /// `waits`: a device that went away to store its curve is waited for, whatever plays meanwhile.
    fn route_to(&self, output: String, waits: bool) {
        let mut s = self.lock();
        let was = s.bypasses();
        if waits && s.save == OnboardSave::Restarting {
            // The output that took over has nori's equalizer for now. Settled as the save ends.
            s.playing = output;
            self.tell(s, was);
            return;
        }
        let device = self.equalizers.find(&output);
        if s.output == output && s.device == device {
            s.playing = output;
            self.tell(s, was);
            return;
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        s.place = device.as_ref().map_or(EqPlace::Nori, |d| place(&self.settings, &output, d));
        s.read = if device.is_some() { OnboardRead::Reading } else { OnboardRead::Hidden };
        s.playing.clone_from(&output);
        (s.output, s.device) = (output, device);
        (s.choice_failed, s.ready) = (false, None);
        s.drop_preview();
        if s.busy() {
            // Its session sends nothing more. The next read tells what it left.
            s.save = OnboardSave::Unconfirmed;
        }
        let reads = s.device.is_some();
        self.tell(s, was);
        if reads {
            self.refresh();
        }
    }

    fn reread(&self, ask: bool) {
        let mut s = self.lock();
        let Some(device) = s.device.clone().filter(|_| !s.busy()) else { return };
        let was = s.bypasses();
        let mine = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        s.drop_preview();
        s.read = OnboardRead::Reading;
        s.ready = None;
        self.tell(s, was);
        self.later(move |me| {
            let _session = me.session.lock().unwrap_or_else(|e| e.into_inner());
            let wanted = me.wanted(mine);
            if ask && wanted() {
                me.equalizers.ask(&device);
            }
            let read = if wanted() { me.read_now(&device, wanted.clone()) } else { return };
            let mut s = me.lock();
            if wanted() {
                let was = s.bypasses();
                s.read_done(read);
                me.tell(s, was);
            }
        });
    }

    fn wanted(&self, mine: u64) -> Wanted {
        let generation = self.generation.clone();
        Arc::new(move || generation.load(Ordering::SeqCst) == mine)
    }

    fn read_now(&self, device: &EqDevice, wanted: Wanted) -> Result<Ready, OnboardRead> {
        let session = self.equalizers.open(device, Purpose::Read, wanted).ok_or(OnboardRead::Failed)?;
        match session.read() {
            Some(reading) => Ok(Ready { reading, unit: session.unit() }),
            None if self.equalizers.waits(device) => Err(OnboardRead::Permission),
            None => Err(OnboardRead::Failed),
        }
    }

    fn save_now(&self, device: &EqDevice, mine: u64, ready: Ready, fit: OnboardFit) {
        let one = self.session.lock().unwrap_or_else(|e| e.into_inner());
        let wanted = self.wanted(mine);
        let session = wanted().then(|| self.equalizers.open(device, Purpose::Save { unit: ready.unit }, wanted)).flatten();
        let outcome = match &session {
            None => Outcome::NotSaved { now: None },
            Some(session) => session::save(&**session, &ready.reading, &fit.curve, || {
                let mut s = self.lock();
                let was = s.bypasses();
                if self.generation.load(Ordering::SeqCst) == mine {
                    s.set_save(OnboardSave::Restarting);
                }
                self.tell(s, was);
            }),
        };
        let unit = session.as_ref().and_then(|s| s.unit());
        drop(session);
        drop(one);
        let (save, now) = match outcome {
            Outcome::Confirmed { now } => (OnboardSave::Confirmed, Some(now)),
            Outcome::Changed { now } => (OnboardSave::Changed, Some(now)),
            Outcome::NotSaved { now } => (OnboardSave::NotSaved, now),
            Outcome::Unconfirmed { now } => (OnboardSave::Unconfirmed, now),
        };
        let mut s = self.lock();
        let was = s.bypasses();
        if self.generation.load(Ordering::SeqCst) == mine {
            s.read_done(now.map(|reading| Ready { reading, unit }).ok_or(OnboardRead::Failed));
            s.set_save(save);
        }
        let playing = s.playing.clone();
        self.tell(s, was);
        // The output that took over while the device was away, if it still plays, and any plugin change.
        self.route_to(playing, true);
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl OnboardEq {
    pub fn view(&self) -> OnboardView {
        self.lock().view()
    }

    /// Music goes to `output` (its key) now. Said again, it changes nothing.
    pub fn route(&self, output: String) {
        self.route_to(output, true);
    }

    /// Reads the device again: the equalizer opened, Retry, or Load from the device, which drops a preview.
    pub fn refresh(&self) {
        self.reread(false);
    }

    /// The listener tapped Allow: the system may ask them.
    pub fn allow(&self) {
        self.reread(true);
    }

    /// Runs the equalizer in nori or on the device, kept for this output. Choosing the device needs a current
    /// read, and writes nothing to it.
    pub fn choose(&self, place: EqPlace) {
        let mut s = self.lock();
        let Some(device) = s.device.clone().filter(|_| !s.busy()) else { return };
        let was = s.bypasses();
        s.preview = None;
        s.set_save(OnboardSave::Idle);
        if place == EqPlace::Nori || s.ready.is_some() {
            s.choice_failed = !keep_place(&self.settings, &s.output, &device, place);
            if !s.choice_failed {
                s.place = place;
            }
        }
        self.tell(s, was);
    }

    /// Fits `sound`'s equalizer to the device. Nothing is sent: it plays its own curve until
    /// [`OnboardEq::save`].
    pub fn preview(&self, sound: SoundSettings) {
        self.later(move |me| {
            let (device, before) = {
                let s = me.lock();
                let (Some(device), Some(ready)) = (&s.device, &s.ready) else { return };
                if !s.on_device() || s.busy() {
                    return;
                }
                (device.clone(), ready.reading.clone())
            };
            let Some(saving) = &before.saving else { return };
            let made = fit(&saving.limits, &sound, |curve| me.equalizers.rounded(&device, curve));
            let mut s = me.lock();
            if s.ready.as_ref().map(|r| &r.reading) != Some(&before) || s.device.as_ref() != Some(&device) || !s.on_device() || s.busy() {
                return;
            }
            let was = s.bypasses();
            let (save, preview) = match made {
                Ok(fit) => (OnboardSave::Preview { fit: fit.clone() }, Some((before, fit))),
                Err(limit) => (OnboardSave::Refused { limit }, None),
            };
            s.set_save(save);
            s.preview = preview;
            me.tell(s, was);
        });
    }

    /// Saves the curve previewed. Only the listener's confirmation calls this.
    pub fn save(&self) {
        let mut s = self.lock();
        let (Some((before, fit)), Some(device), true) = (s.preview.clone(), s.device.clone(), s.on_device()) else { return };
        let Some(unit) = s.ready.as_ref().filter(|r| r.reading == before).map(|r| r.unit.clone()) else { return };
        if !matches!(s.save, OnboardSave::Preview { .. }) {
            return;
        }
        let was = s.bypasses();
        s.set_save(OnboardSave::Saving);
        s.preview = None;
        let mine = self.generation.load(Ordering::SeqCst);
        self.tell(s, was);
        self.later(move |me| me.save_now(&device, mine, Ready { reading: before, unit }, fit));
    }
}

#[cfg(test)]
mod tests;
