//! Device control: a connected Bluetooth device is offered to the enabled plugins whose filter
//! matches it, in their order, and the first that handles it controls it while it stays connected.
//! nori keeps what it last reported (battery, noise control) and asks again only when the device
//! said something or the user changed it: nothing polls. With no such plugin enabled the platform
//! watches nothing.

use nori_time::Duration;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

use crate::bluetooth::{Bluetooth, BtDevice};
use crate::host::Side;
use crate::manifest::Hook;
use crate::timers::{Active, Gate};
use crate::runtime::points::{device_control as dc, hooks};
use crate::view::PluginCard;
use crate::{Plugins, Store, Worker};

/// A device's noise control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Noise {
    Off,
    Canceling,
    Transparency,
    Adaptive,
}

/// Charge in percent, per part the device has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Battery {
    pub left: Option<u8>,
    pub right: Option<u8>,
    pub case: Option<u8>,
    pub single: Option<u8>,
}

impl Battery {
    /// The one level a short line shows: a single battery's, else the emptier bud's; never the case's.
    pub fn level(&self) -> Option<u8> {
        self.single.or(match (self.left, self.right) {
            (Some(l), Some(r)) => Some(l.min(r)),
            (l, r) => l.or(r),
        })
    }
}

/// What a plugin last reported of a device.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Reported {
    battery: Battery,
    noise: Option<Noise>,
    modes: Vec<Noise>,
    cycle: Vec<Noise>,
}

/// A connected device a plugin controls, as every client draws it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ControlledDevice {
    pub id: String,
    pub name: String,
    pub battery: Battery,
    /// The level the output row shows beside the device's name ([`Battery::level`]).
    pub level: Option<u8>,
    /// None when it hasn't said, or has no noise control.
    pub noise: Option<Noise>,
    /// The modes it offers, in its order.
    pub noise_modes: Vec<Noise>,
    /// Those its noise button moves through.
    pub noise_cycle: Vec<Noise>,
    /// The plugin controlling it: its name and its rows.
    pub card: PluginCard,
}

/// A device and the plugin controlling it.
pub(crate) struct Control {
    device: BtDevice,
    plugin: String,
    reported: Reported,
    taken_us: i64,
}

/// How many channels lost in a row are taken back before the device is left until the app is opened.
const LOSSES_TAKEN_BACK: u32 = 3;
/// A channel held this long says nothing of the one before it.
const HELD_LONG_US: i64 = 30_000_000;

/// How long a device nobody took is left before it is offered again. Nothing says when one that just
/// connected, or whose channel reset, can be talked to.
const OFFER_AGAIN: [Duration; 4] = [Duration::from_millis(1_000), Duration::from_millis(3_000), Duration::from_millis(8_000), Duration::from_millis(20_000)];

/// One device's offer state: whether an offer is running, its retry schedule, and consecutive channel losses.
#[derive(Default)]
struct Attempts {
    offering: bool,
    /// Bumped whenever a retry schedule ends or restarts so an earlier sleeping timer stops at once.
    schedule: u64,
    /// A retry timer for `schedule` is waiting to fire.
    waiting: bool,
    tries: usize,
    losses: u32,
}

/// Which plugin controls which connected device, and each device's offer and retry state.
#[derive(Default)]
pub(crate) struct Controls {
    held: Mutex<Vec<Control>>,
    attempts: Mutex<std::collections::BTreeMap<String, Attempts>>,
    changed: nori_tasks::Notify,
}

impl Controls {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Control>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `plugin` no longer controls anything; whether it did.
    fn let_go(&self, plugin: &str) -> bool {
        let mut c = self.lock();
        let had = c.len();
        c.retain(|c| c.plugin != plugin);
        c.len() != had
    }

    /// Starts offering `device`, unless a plugin controls it or an offer or a retry timer is already
    /// under way.
    fn start_offer(&self, device: &str) -> bool {
        let mut map = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
        let a = map.entry(device.to_string()).or_default();
        if a.offering || a.waiting || self.of(device).is_some() {
            return false;
        }
        a.offering = true;
        true
    }

    /// Claims the scheduled retry for `device` if `schedule` is still current and waiting, and no plugin
    /// controls it.
    fn retry_due(&self, device: &str, schedule: u64) -> bool {
        let mut map = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(a) = map.get_mut(device) else { return false };
        if a.schedule != schedule || !a.waiting || a.offering || self.of(device).is_some() {
            return false;
        }
        a.waiting = false;
        a.offering = true;
        true
    }

    fn waiting_on(&self, device: &str, schedule: u64) -> bool {
        self.attempts.lock().unwrap_or_else(PoisonError::into_inner).get(device).is_some_and(|a| a.schedule == schedule && a.waiting)
    }

    /// The active offer of `device` ended without scheduling a retry.
    fn finish_offer(&self, device: &str) {
        if let Some(a) = self.attempts.lock().unwrap_or_else(PoisonError::into_inner).get_mut(device) {
            a.offering = false;
        }
    }

    /// Ends the active offer of `device` and, if tries remain, schedules the next wait atomically.
    fn schedule_retry(&self, device: &str) -> Option<(Duration, u64)> {
        let mut map = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
        let a = map.entry(device.to_string()).or_default();
        a.offering = false;
        let wait = OFFER_AGAIN.get(a.tries).copied()?;
        a.tries += 1;
        a.waiting = true;
        Some((wait, a.schedule))
    }

    /// `device` lost its channel, having held it for a good while or not; how many it has lost in a row.
    fn lost_channel(&self, device: &str, held_long: bool) -> u32 {
        let mut map = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
        let a = map.entry(device.to_string()).or_default();
        a.losses = if held_long { 1 } else { a.losses + 1 };
        a.losses
    }

    /// `device` starts again with no channels lost.
    fn forgive(&self, device: &str) {
        if let Some(a) = self.attempts.lock().unwrap_or_else(PoisonError::into_inner).get_mut(device) {
            a.losses = 0;
        }
    }

    /// When `plugin` took control of `device`, on the plugin tasks' clock.
    fn taken_at(&self, device: &str) -> Option<i64> {
        self.lock().iter().find(|c| c.device.id == device).map(|c| c.taken_us)
    }

    /// `device` has all its tries again, canceling any sleeping retry timer.
    fn fresh_tries(&self, device: &str) {
        let was = {
            let mut map = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
            let a = map.entry(device.to_string()).or_default();
            let was = a.waiting;
            a.tries = 0;
            a.waiting = false;
            a.schedule += 1;
            was
        };
        if was {
            self.changed.notify();
        }
    }

    /// `device` disconnected: clears its offer, tries, losses and any sleeping retry timer.
    fn disconnected(&self, device: &str) {
        let was = {
            let mut map = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
            let a = map.entry(device.to_string()).or_default();
            let was = a.waiting;
            a.offering = false;
            a.tries = 0;
            a.waiting = false;
            a.losses = 0;
            a.schedule += 1;
            was
        };
        if was {
            self.changed.notify();
        }
    }

    /// Cancels every waiting retry timer (watching stopped).
    fn clear_retries(&self) {
        let had = {
            let mut map = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
            let mut had = false;
            for a in map.values_mut() {
                had |= a.waiting;
                a.waiting = false;
                a.tries = 0;
                a.schedule += 1;
            }
            had
        };
        if had {
            self.changed.notify();
        }
    }

    /// The devices `plugin` controls.
    pub(crate) fn of_plugin(&self, plugin: &str) -> Vec<String> {
        self.lock().iter().filter(|c| c.plugin == plugin).map(|c| c.device.id.clone()).collect()
    }

    fn of(&self, device: &str) -> Option<String> {
        self.lock().iter().find(|c| c.device.id == device).map(|c| c.plugin.clone())
    }

    /// `plugin` controls `device`, unless another already does; whether it does now. Its offer ends in
    /// the same step, so no other offer starts between.
    fn take(&self, device: &BtDevice, plugin: &str, now_us: i64) -> bool {
        let mut map = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
        let mut c = self.lock();
        let taken = match c.iter().find(|c| c.device.id == device.id) {
            Some(c) => c.plugin == plugin,
            None => {
                c.push(Control { device: device.clone(), plugin: plugin.into(), reported: Reported::default(), taken_us: now_us });
                true
            }
        };
        if let Some(a) = map.get_mut(&device.id) {
            a.offering = false;
        }
        taken
    }

    /// What `plugin` reported of `device`; whether that changed what is shown.
    fn report(&self, device: &str, plugin: &str, reported: Reported) -> bool {
        let mut c = self.lock();
        match c.iter_mut().find(|c| c.device.id == device && c.plugin == plugin) {
            Some(c) if c.reported != reported => {
                c.reported = reported;
                true
            }
            _ => false,
        }
    }
}

fn noise_in(n: dc::Noise) -> Noise {
    match n {
        dc::Noise::Off => Noise::Off,
        dc::Noise::Canceling => Noise::Canceling,
        dc::Noise::Transparency => Noise::Transparency,
        dc::Noise::Adaptive => Noise::Adaptive,
    }
}

fn noise_out(n: Noise) -> dc::Noise {
    match n {
        Noise::Off => dc::Noise::Off,
        Noise::Canceling => dc::Noise::Canceling,
        Noise::Transparency => dc::Noise::Transparency,
        Noise::Adaptive => dc::Noise::Adaptive,
    }
}

fn reported(s: Option<dc::DeviceState>) -> Reported {
    let Some(s) = s else { return Reported::default() };
    let percent = |v: Option<u8>| v.map(|v| v.min(100));
    let b = s.battery;
    Reported {
        battery: Battery { left: percent(b.left), right: percent(b.right), case: percent(b.case), single: percent(b.single) },
        noise: s.noise.map(noise_in),
        modes: s.noise_modes.into_iter().map(noise_in).collect(),
        cycle: s.noise_cycle.into_iter().map(noise_in).collect(),
    }
}

/// What a running plugin's device calls need beyond its instance.
#[derive(Clone)]
pub(crate) struct Around {
    controls: Arc<Controls>,
    side: Arc<dyn Side>,
    gate: Arc<Gate>,
    me: std::sync::Weak<Plugins>,
}

impl Around {
    /// Asks the controlling plugin for `device`'s state and keeps it.
    pub(crate) fn refresh(&self, s: &mut Store, p: &crate::wit::Exports, device: &str) -> wasmtime::Result<()> {
        let plugin = s.data().id.clone();
        if self.controls.of(device).as_deref() != Some(&plugin) {
            return Ok(());
        }
        let state = p.nori_plugin_device_control().call_state(&mut *s, device)?;
        if state.is_none() {
            if let Some(me) = self.me.upgrade() {
                me.lost_device(device);
            }
            return Ok(());
        }
        if self.controls.report(device, &plugin, reported(state)) {
            self.side.devices_changed();
        }
        Ok(())
    }

    /// Asks the plugins in `rest`, in turn, whether one handles `device`; the first that does controls it.
    fn ask(self, mut rest: std::vec::IntoIter<(String, Worker)>, device: BtDevice) {
        let Some((id, w)) = rest.next() else {
            match self.me.upgrade() {
                Some(p) => p.offer_again(device),
                None => self.controls.finish_offer(&device.id),
            }
            return;
        };
        let mut next = Unanswered(Some((self, rest, device)));
        w.post(move |s, p| {
            let Some((_, _, device)) = next.0.as_ref() else { return Ok(()) };
            let handles = p.nori_plugin_device_control().call_handles(&mut *s, &device.id);
            if !matches!(handles, Ok(true)) {
                return handles.map(|_| ());
            }
            let Some((around, _, device)) = next.0.take() else { return Ok(()) };
            around.controls.fresh_tries(&device.id);
            // It went, or its plugin was turned off, while the plugin was answering.
            if !around.me.upgrade().is_some_and(|me| me.may_control(&id, &device.id)) {
                around.controls.finish_offer(&device.id);
                return p.nori_plugin_device_control().call_gone(s, &device.id);
            }
            let now_us = around.me.upgrade().map_or(0, |me| me.tasks().now_us());
            if around.controls.take(&device, &id, now_us) {
                around.gate.active(&id, Active::Device, true);
                around.side.devices_changed();
                around.refresh(s, p, &device.id)?;
            }
            Ok(())
        });
    }
}

/// An offer to the plugin asked: dropped before that plugin took the device (it declined, trapped,
/// couldn't start, or its thread has gone), it moves on to the next plugin.
struct Unanswered(Option<Offer>);

/// Who offers, the plugins left to ask, and the device.
type Offer = (Around, std::vec::IntoIter<(String, Worker)>, BtDevice);

impl Drop for Unanswered {
    fn drop(&mut self) {
        if let Some((around, rest, device)) = self.0.take() {
            around.ask(rest, device);
        }
    }
}

/// The controlled device the music plays on: the one named `output` (by its name or id), or for the
/// system's default output (None) the only one connected.
pub fn output_device<'a>(devices: &'a [ControlledDevice], output: Option<&str>) -> Option<&'a ControlledDevice> {
    match output {
        Some(o) => {
            let o = nori_player::outputs::parts(o).1.unwrap_or(o).trim();
            devices.iter().find(|d| d.name.trim().eq_ignore_ascii_case(o) || d.id.eq_ignore_ascii_case(o))
        }
        None if devices.len() == 1 => devices.first(),
        None => None,
    }
}

/// The mode after `now` among the `modes` a device offers, the first after the last or when it hasn't said.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn next_noise(modes: Vec<Noise>, now: Option<Noise>) -> Option<Noise> {
    let next = now.and_then(|n| modes.iter().position(|m| *m == n)).map_or(0, |at| at + 1);
    modes.get(next % modes.len().max(1)).copied()
}

/// The controlled device on this phone's output `output` (its key): none while the music plays on the
/// phone's own speaker or wired headphones, whatever else is connected.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn controlled_on_output(devices: Vec<ControlledDevice>, output: String) -> Option<ControlledDevice> {
    let (port, name) = nori_player::outputs::parts(&output);
    if matches!(port, nori_player::outputs::OutputPort::Speaker | nori_player::outputs::OutputPort::Wired) {
        return None;
    }
    output_device(&devices, name).cloned()
}

/// Whether a plugin's instance is there only for its devices, and so goes when the last one does.
fn only_for_devices(m: &crate::Manifest) -> bool {
    m.points.iter().all(|p| matches!(*p, "device-control" | "hooks" | "lifecycle"))
}

impl Plugins {
    pub(crate) fn around(&self) -> Around {
        Around { controls: self.controls.clone(), side: self.side.clone(), gate: self.gate.clone(), me: self.me.clone() }
    }

    /// The enabled plugins reaching `device` that extend `point`, in their order.
    fn reaching(&self, device: &BtDevice, point: &str) -> Vec<String> {
        self.running().into_iter().filter(|i| i.manifest.extends(point) && i.manifest.reaches_device(device)).map(|i| i.manifest.id.clone()).collect()
    }

    fn live_worker(&self, id: &str) -> Option<Worker> {
        crate::held(&self.workers).get(id).cloned()
    }

    /// Tells the hook plugins reaching `device` it came or went; one not running is started only for a
    /// device that came.
    fn tell_device(&self, device: &str, by_id: &[String], came: bool) {
        for id in by_id {
            let w = if came { self.worker(id) } else { self.live_worker(id) };
            let event = if came { hooks::Event::DeviceConnected(device.to_string()) } else { hooks::Event::DeviceDisconnected(device.to_string()) };
            if let Some(w) = w {
                w.post(move |s, p| p.nori_plugin_hooks().call_on(s, &event));
            }
        }
    }

    /// Offers `device` to the plugins that may control it, unless one does or an offer or retry is already under way.
    fn offer(&self, device: BtDevice) {
        if self.controls.start_offer(&device.id) {
            self.offer_now(device);
        }
    }

    /// Offers `device` when its scheduled retry timer fires, if that schedule is still current.
    fn retry_offer(&self, id: &str, schedule: u64) {
        let Some(device) = self.radio.connected().into_iter().find(|d| d.id == id) else {
            return;
        };
        if !self.controls.retry_due(id, schedule) {
            return;
        }
        self.offer_now(device);
    }

    fn offer_now(&self, device: BtDevice) {
        let askers: Vec<(String, Worker)> = self.reaching(&device, "device-control").into_iter().filter_map(|id| Some((id.clone(), self.worker(&id)?))).collect();
        if askers.is_empty() {
            self.controls.finish_offer(&device.id);
            return;
        }
        self.around().ask(askers.into_iter(), device);
    }

    /// Whether plugin `id` is running and `device` still connected.
    fn may_control(&self, id: &str, device: &str) -> bool {
        self.running().iter().any(|i| i.manifest.id == id) && self.radio.connected().iter().any(|d| d.id == device)
    }

    /// Offers `device` again in a while, if it has tries left and is still connected by then; out of tries,
    /// plugins there only for devices and controlling none stop running.
    fn offer_again(&self, device: BtDevice) {
        if !self.radio.connected().iter().any(|d| d.id == device.id) {
            self.controls.finish_offer(&device.id);
            return;
        }
        let Some((wait, schedule)) = self.controls.schedule_retry(&device.id) else {
            let idle = |id: &String| self.controls.of_plugin(id).is_empty() && self.installed().iter().any(|i| i.manifest.id == *id && only_for_devices(&i.manifest));
            let ids = self.reaching(&device, "device-control");
            crate::held(&self.workers).retain(|id, _| !(ids.contains(id) && idle(id)));
            return;
        };
        let (tasks, controls, me) = (self.tasks(), self.controls.clone(), self.me.clone());
        let task = async move {
            let cancelled = || !controls.waiting_on(&device.id, schedule);
            if !crate::timers::before(tasks.sleep(wait), controls.changed.until(cancelled)).await || cancelled() {
                return;
            }
            if let Some(p) = me.upgrade() {
                p.retry_offer(&device.id, schedule);
            }
        };
        self.tasks().spawn(Box::pin(task));
    }

    /// The channel to `id` is gone while it may well stay connected: whoever controlled it lets go, and it
    /// is offered again. Headphones take one app at a time, so not while nori is away, nor over and over
    /// while another app keeps taking them.
    pub(crate) fn lost_device(&self, id: &str) {
        let held_long = self.controls.taken_at(id).is_some_and(|at| self.tasks().now_us() - at >= HELD_LONG_US);
        if self.release(id).is_none() {
            return;
        }
        self.controls.fresh_tries(id);
        let losses = self.controls.lost_channel(id, held_long);
        if losses > LOSSES_TAKEN_BACK || self.away.load(Ordering::Relaxed) {
            return;
        }
        if let Some(d) = self.radio.connected().into_iter().find(|d| d.id == id) {
            self.offer_again(d);
        }
    }

    /// Whoever controls `id` no longer does and hears `gone`; which plugin that was.
    fn release(&self, id: &str) -> Option<String> {
        let control = {
            let mut c = self.controls.lock();
            c.iter().position(|c| c.device.id == id).map(|at| c.remove(at))
        }?;
        if let Some(w) = self.live_worker(&control.plugin) {
            let device = id.to_string();
            w.post(move |s, p| p.nori_plugin_device_control().call_gone(s, &device));
        }
        if !self.controls.lock().iter().any(|o| o.plugin == control.plugin) {
            self.gate.active(&control.plugin, Active::Device, false);
        }
        self.side.devices_changed();
        Some(control.plugin)
    }

    /// Plugins hear about a new device by id even if its audio services arrive later.
    fn arrived(&self, device: BtDevice, came: bool) {
        let running = self.running();
        let by_id: Vec<_> = running.iter().filter(|i| i.manifest.extends("hooks") && i.manifest.reaches_device(&device)).map(|i| i.manifest.id.clone()).collect();
        let by_name = |told: &[String]| {
            running.iter().filter(|i| i.manifest.hears(Hook::DeviceConnected) && !told.contains(&i.manifest.id)).map(|i| i.manifest.id.clone()).collect()
        };
        let listener = self.output_connected.read().unwrap_or_else(PoisonError::into_inner);
        let (new, output) = self.radio.arrived(device.clone(), came && self.bluetooth_outputs.load(Ordering::Relaxed), &by_id, by_name);
        let heard = listener.as_ref().filter(|_| output.as_ref().is_some_and(|p| p.client)).cloned();
        drop(listener);
        if new {
            self.controls.fresh_tries(&device.id);
            self.controls.forgive(&device.id);
            self.tell_device(&device.id, &by_id, true);
        }
        if let Some(heard) = heard {
            heard();
        }
        if let Some(output) = output {
            self.tell_but(Hook::DeviceConnected, &output.by_id, || hooks::Event::DeviceConnected(device.name.clone()));
        }
        self.offer(device);
    }

    /// `plugin`'s instance is a new one, which knows nothing of the devices the last controlled: they are
    /// offered to it again.
    pub(crate) fn reoffer(&self, plugin: &str) {
        if self.controls.let_go(plugin) {
            self.gate.active(plugin, Active::Device, false);
            self.side.devices_changed();
            self.rewatch();
        }
    }

    /// Has `heard` told whenever an audio device connects, where the platform's Bluetooth tells of them
    /// (the client plays on one connecting); None stops it.
    pub fn hear_outputs_connect(&self, heard: Option<Arc<dyn Fn() + Send + Sync>>) {
        let now = heard.is_some();
        let mut listener = self.output_connected.write().unwrap_or_else(PoisonError::into_inner);
        let was = std::mem::replace(&mut *listener, heard).is_some();
        if now && !was {
            self.radio.client_started_listening();
        }
        drop(listener);
        if now != was {
            self.rewatch();
        }
    }

    /// Watches Bluetooth while an enabled plugin reaches devices, or something hears outputs connect
    /// where Bluetooth tells of them (a plugin's hook, the client), and only then; called whenever the
    /// enabled plugins change. Devices no plugin controls are offered again, and a plugin turned off
    /// lets its devices go.
    pub(crate) fn rewatch(&self) {
        let Some(platform) = self.radio.platform() else { return };
        let enabled: Vec<String> = self.running().into_iter().filter(|i| i.manifest.reaches_devices()).map(|i| i.manifest.id.clone()).collect();
        let outputs_heard = self.hears(Hook::DeviceConnected) || self.output_connected.read().unwrap_or_else(PoisonError::into_inner).is_some();
        let want = !enabled.is_empty() || (self.bluetooth_outputs.load(Ordering::Relaxed) && outputs_heard);
        let was = std::mem::replace(&mut *self.watching.lock().unwrap_or_else(PoisonError::into_inner), want);
        // Before watching: a platform may tell of connected devices as soon as it is watched.
        if want && !was {
            self.radio.clear_connected();
        }
        if want != was {
            platform.watch(want);
        }
        let let_go: Vec<String> = {
            let mut c = self.controls.lock();
            let gone = c.iter().filter(|c| !enabled.contains(&c.plugin)).map(|c| c.plugin.clone()).collect();
            c.retain(|c| enabled.contains(&c.plugin));
            gone
        };
        for plugin in &let_go {
            self.gate.active(plugin, Active::Device, false);
        }
        if !want {
            self.controls.clear_retries();
            self.radio.clear_connected();
        } else if !was {
            for d in platform.connected() {
                self.arrived(d, false);
            }
        } else {
            for d in self.radio.connected() {
                if self.controls.of(&d.id).is_none() {
                    self.controls.fresh_tries(&d.id);
                }
                self.offer(d);
            }
        }
        if !let_go.is_empty() {
            self.side.devices_changed();
        }
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Plugins {
    /// The platform's Bluetooth, which plugins' devices are reached through; with `outputs`, it is also
    /// how this client hears output devices connect (the `device-connected` hook). Set again
    /// (permission granted), it is asked for the connected devices anew.
    pub fn use_bluetooth(&self, platform: Arc<dyn Bluetooth>, outputs: bool) {
        self.bluetooth_outputs.store(outputs, Ordering::Relaxed);
        self.radio.set_platform(platform);
        *self.watching.lock().unwrap_or_else(PoisonError::into_inner) = false;
        self.rewatch();
    }

    /// Whether an installed plugin reaches Bluetooth devices: what the platform's permission is for.
    pub fn reaches_bluetooth(&self) -> bool {
        self.installed().iter().any(|i| i.manifest.reaches_devices())
    }

    /// A device connected (or what it says of itself changed).
    pub fn bluetooth_connected(&self, device: BtDevice) {
        if *self.watching.lock().unwrap_or_else(PoisonError::into_inner) {
            self.arrived(device, true);
        }
    }

    pub fn bluetooth_disconnected(&self, id: String) {
        self.controls.disconnected(&id);
        let Some(mut connection) = self.radio.went(&id) else { return };
        let mut by_id = self.reaching(&connection.device, "hooks");
        if let Some(announced) = &mut connection.announced {
            // Pair hooks already sent. New listeners use the current device and filters.
            by_id.retain(|p| !announced.by_name.contains(p) && !announced.by_id.contains(p));
            by_id.append(&mut announced.by_id);
        }
        self.tell_device(&id, &by_id, false);
        if self.bluetooth_outputs.load(Ordering::Relaxed) {
            let mut told = by_id;
            if let Some(announced) = connection.announced {
                for plugin in &announced.by_name {
                    self.tell_one(plugin, hooks::Event::DeviceDisconnected(announced.name.clone()));
                }
                told.extend(announced.by_name);
            }
            if connection.device.is_audio() {
                self.tell_but(Hook::DeviceConnected, &told, || hooks::Event::DeviceDisconnected(connection.device.name));
            }
        }
        if let Some(plugin) = self.release(&id) {
            let keeps = self.controls.lock().iter().any(|o| o.plugin == plugin);
            let only = self.installed().iter().any(|i| i.manifest.id == plugin && only_for_devices(&i.manifest));
            if !keeps && only {
                crate::held(&self.workers).remove(&plugin);
            }
        }
    }

    /// `bytes` came on `link`: a characteristic's notification (`characteristic`), or what an RFCOMM
    /// channel received (its `characteristic` empty). Its plugin hears it, then is asked for its
    /// device's state.
    pub fn bluetooth_heard(&self, link: u64, characteristic: String, bytes: Vec<u8>) {
        let Some(heard) = self.radio.heard(link, &bytes) else { return };
        let Some(w) = self.live_worker(&heard.plugin) else { return };
        let (around, radio) = (self.around(), self.radio.clone());
        w.post(move |s, p| {
            // An RFCOMM channel's bytes a read took already were the answer it waited for.
            let (said, bytes) = match heard.rfcomm {
                Some(service) => (service, radio.take(link)),
                None => (characteristic, bytes),
            };
            if bytes.is_empty() {
                return Ok(());
            }
            if s.data().manifest.extends("hooks") {
                p.nori_plugin_hooks().call_on(&mut *s, &hooks::Event::Notified((heard.device.clone(), said, bytes)))?;
            }
            around.refresh(s, p, &heard.device)
        });
    }

    /// The app came to the front or left it (a client that has neither is always shown). Away, a device
    /// that loses its channel is left to whoever took it; back, nori looks again.
    pub fn app_shown(&self, shown: bool) {
        self.away.store(!shown, Ordering::Relaxed);
        if shown {
            self.look_for_devices();
        }
    }

    /// Asks the platform what is connected and offers what nobody controls again: a device may have
    /// connected unheard, or something else let go of one (another app on its channel) with nothing to say so.
    pub fn look_for_devices(&self) {
        if !*self.watching.lock().unwrap_or_else(PoisonError::into_inner) {
            return;
        }
        let Some(platform) = self.radio.platform() else { return };
        for d in platform.connected() {
            self.controls.fresh_tries(&d.id);
            self.controls.forgive(&d.id);
            self.arrived(d, false);
        }
    }

    /// The platform lost `link`: reads end, writes fail. A device can lose its channel and stay connected
    /// (headphones changing codec): whoever controlled it lets go and it is offered again.
    pub fn bluetooth_lost(&self, link: u64) {
        if let Some(device) = self.radio.lost(link) {
            self.lost_device(&device);
        }
    }

    /// The connected devices plugins control, in the order they connected, in `lang`.
    pub fn controlled(&self, lang: String) -> Vec<ControlledDevice> {
        let shown: Vec<(BtDevice, String, Reported)> = self.controls.lock().iter().map(|c| (c.device.clone(), c.plugin.clone(), c.reported.clone())).collect();
        if shown.is_empty() {
            return Vec::new();
        }
        let cards = self.cards(lang);
        shown
            .into_iter()
            .filter_map(|(d, plugin, r)| {
                let card = cards.iter().find(|c| c.id == plugin)?.clone();
                Some(ControlledDevice { id: d.id, name: d.name, level: r.battery.level(), battery: r.battery, noise: r.noise, noise_modes: r.modes, noise_cycle: r.cycle, card })
            })
            .collect()
    }

    /// Sets `device`'s noise control through the plugin controlling it.
    pub fn set_noise(&self, device: String, noise: Noise) {
        let Some(plugin) = self.controls.of(&device) else { return };
        let Some(w) = self.worker(&plugin) else { return };
        let around = self.around();
        w.post(move |s, p| {
            p.nori_plugin_device_control().call_set_noise(&mut *s, &device, noise_out(noise))?;
            around.refresh(s, p, &device)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_is_on_the_output_only_when_the_output_is_not_the_phones_own() {
        let device = |id: &str, name: &str| ControlledDevice {
            id: id.into(),
            name: name.into(),
            battery: Battery::default(),
            level: None,
            noise: None,
            noise_modes: vec![], noise_cycle: vec![],
            card: PluginCard {
                id: "p".into(),
                version: "1".into(),
                name: "p".into(),
                about: None,
                enabled: true,
                repo: None,
                held: false,
                stopped: None,
                points: vec![],
                overrides: vec![],
                net: vec![],
                server: false,
                any_host: None,
                bluetooth: true,
                usb: false,
                usb_writes: false,
                lan: false,
                pipes: vec![],
                pipes_asked: vec![],
                package_id: None,
                permissions: vec![],
                hooks: vec![],
                wakes: vec![],
                commands: vec![],
                cache_bytes: 0,
                asset_bytes: 0,
                rows: vec![],
            },
        };
        let one = || vec![device("AA", "soundcore Liberty 4 NC")];
        for (output, on) in [
            ("Bluetooth: soundcore Liberty 4 NC", true),
            ("Bluetooth: Other Buds", false),
            ("Phone speaker", false),
            ("Wired headphones", false),
        ] {
            assert_eq!(controlled_on_output(one(), output.to_string()).is_some(), on, "{output}");
        }
    }

    #[test]
    fn the_next_noise_mode_goes_round_those_the_device_offers() {
        use Noise::{Adaptive, Canceling, Off, Transparency};
        let three = || vec![Canceling, Off, Transparency];
        for (modes, now, next) in [
            (three(), Some(Canceling), Some(Off)),
            (three(), Some(Transparency), Some(Canceling)),
            (three(), None, Some(Canceling)),
            (three(), Some(Adaptive), Some(Canceling)),
            (vec![Off], Some(Off), Some(Off)),
            (vec![], Some(Off), None),
        ] {
            assert_eq!(next_noise(modes.clone(), now), next, "{modes:?} {now:?}");
        }
    }

    #[test]
    fn the_shown_level_is_the_single_battery_else_the_emptier_bud() {
        let b = |left, right, case, single| Battery { left, right, case, single };
        for (battery, level) in [
            (b(None, None, None, Some(80)), Some(80)),
            (b(Some(60), Some(40), Some(100), None), Some(40)),
            (b(Some(60), None, Some(100), None), Some(60)),
            (b(None, None, Some(100), None), None),
        ] {
            assert_eq!(battery.level(), level, "{battery:?}");
        }
    }

    #[test]
    fn a_device_controlled_is_not_offered_until_let_go() {
        let c = Controls::default();
        let d = BtDevice { id: "a".into(), name: "WH".into(), services: Vec::new(), vendor: None, product: None };
        assert!(c.take(&d, "one", 0));
        assert!(!c.start_offer("a"), "controlled");
        assert!(c.let_go("one"));
        assert!(c.start_offer("a"));
        assert!(!c.start_offer("a"), "an offer is under way");
        assert!(c.take(&d, "one", 0));
        assert!(c.let_go("one"));
        assert!(c.start_offer("a"), "taking it ended its offer");
    }

    #[test]
    fn a_device_is_the_first_handlers_and_reports_change_once() {
        let c = Controls::default();
        let d = BtDevice { id: "a".into(), name: "WH".into(), services: Vec::new(), vendor: None, product: None };
        assert!(c.take(&d, "one", 0) && !c.take(&d, "two", 0) && c.take(&d, "one", 0));
        assert_eq!(c.of("a").as_deref(), Some("one"));
        let r = Reported { battery: Battery { single: Some(5), ..Battery::default() }, noise: Some(Noise::Off), modes: vec![Noise::Off], cycle: vec![Noise::Off] };
        assert!(c.report("a", "one", r.clone()));
        assert!(!c.report("a", "one", r.clone()), "the same report again changes nothing");
        assert!(!c.report("a", "two", r), "only its controller reports");
    }
}
