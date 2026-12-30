//! USB HID for plugins, only to the devices their manifest's filters match, over the platform's own
//! ([`UsbHid`]: Android's USB host, hidapi on a computer). What a plugin can't get around is here: one
//! device open at a time over every plugin, closed when the call that opened it ends or its plugin stops;
//! no report that doesn't start as one its manifest lists, and none that changes the device outside the step
//! of a confirmed save or the explicit settings action it belongs to ([`Session`]); and a pause between reports. The platform
//! refuses keyboards, mice and security keys, and what it can tell is no audio device. With no plugin declaring a filter nothing here runs, and the
//! platform is never asked.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use wasmtime::component::Resource;

use crate::manifest::{Manifest, UsbFilter};
use crate::runtime::nori::plugin::usb_hid as w;
use crate::runtime::{types, Host};
use crate::sockets::{error, table};
use crate::Plugins;

/// The longest report sent.
const MOST_BYTES: usize = 1024;
/// The least time between two reports sent: a plugin caught in a loop asks at most 200 times a second.
const APART: Duration = Duration::from_millis(5);
/// The longest one read waits. A plugin turned off waits for the read on its way at most this long.
const MOST_WAIT_MS: u32 = 1_000;

/// A HID interface of a model of USB device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct UsbModel {
    pub vendor: u16,
    pub product: u16,
    pub interface: u8,
}

/// An attached USB device.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct UsbDevice {
    /// The platform's id of it, another once it is plugged in again.
    pub id: String,
    pub model: UsbModel,
    pub name: String,
}

/// Why a USB call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error))]
pub enum UsbFailure {
    /// This platform has no USB host.
    Unsupported,
    /// It is gone, or has no such HID interface.
    NotFound,
    /// Not allowed: by the user, by the system, or because it is no audio device.
    Refused,
    Timeout,
    Failed { detail: String },
}

impl std::fmt::Display for UsbFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for UsbFailure {}

#[cfg(feature = "ffi")]
impl From<uniffi::UnexpectedUniFFICallbackError> for UsbFailure {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        UsbFailure::Failed { detail: e.reason }
    }
}

/// The platform's USB HID. The host opens one device at a time, and closes it before the next.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait UsbHid: Send + Sync {
    /// The attached devices of `models` that have its interface, and no others. Asks no permission.
    fn attached(&self, models: Vec<UsbModel>) -> Result<Vec<UsbDevice>, UsbFailure>;
    /// Whether nori may open `device` without asking: `Refused` while the user hasn't let it.
    fn allowed(&self, device: String) -> Result<(), UsbFailure>;
    /// Has the system ask the user to let nori open `device`, waiting for the answer: `Refused` unless they
    /// did. Only a tap of the user's comes here.
    fn ask(&self, device: String) -> Result<(), UsbFailure>;
    /// Opens `model`'s HID interface of `device`, never asking. Refuses a keyboard, mouse or security key,
    /// and where the system tells, any device with no audio interface.
    fn open(&self, device: String, model: UsbModel) -> Result<(), UsbFailure>;
    /// One output report to the open device, its report ID in the first byte.
    fn send(&self, report: Vec<u8>) -> Result<(), UsbFailure>;
    /// The open device's next input report.
    fn receive(&self, timeout_ms: u32) -> Result<Vec<u8>, UsbFailure>;
    /// A HID GET_REPORT over the control pipe. The first byte is the report ID.
    fn get_report(&self, feature: bool, id: u8, size: u16) -> Result<Vec<u8>, UsbFailure>;
    /// Closes the open device.
    fn let_go(&self);
}

/// The most reports that change a device one save sends.
const MOST_WRITES: usize = 64;

/// Which reports a session lets through beside those that only ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Read,
    /// Within `onboard-eq.write`: the filter's `writes`.
    Write,
    /// Within `onboard-eq.store`: one store, or an ordered sequence.
    Store,
    /// Only during a user tap of the USB settings action.
    Adjust,
}

/// nori's hold on the bus for one read or one save of an equalizer. The plugin's device stays open over its
/// calls until the session ends, and no other plugin opens one meanwhile.
struct Held {
    id: u64,
    plugin: String,
    step: Step,
    /// The unit a save may write to: none, the first opened.
    saves: bool,
    unit: Option<String>,
    wanted: nori_devices::onboard_eq::Wanted,
    written: usize,
    // Distinct store commands can persist different parts of a curve. Never repeat one.
    stores: usize,
}

/// The device open now.
struct Open {
    key: u64,
    plugin: String,
    device: String,
    filter: UsbFilter,
    sent: Option<Instant>,
    last_id: Option<u8>,
}

#[derive(Default)]
struct State {
    next: u64,
    open: Option<Open>,
    held: Option<Held>,
}

/// The platform's USB and the one device open. Its state is held over each report, so a stop returns once
/// the report on its way is over and the device closed.
#[derive(Default)]
pub(crate) struct Bus {
    platform: Mutex<Option<Arc<dyn UsbHid>>>,
    state: Mutex<State>,
}

impl Bus {
    pub(crate) fn platform(&self) -> Option<Arc<dyn UsbHid>> {
        self.platform.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Kept over a call to the client, whose throw may be a panic here.
    fn state(&self) -> MutexGuard<'_, State> {
        crate::held(&self.state)
    }

    /// The attached devices `m` reaches.
    fn attached(&self, m: &Manifest) -> Vec<UsbDevice> {
        if m.usb.is_empty() {
            return Vec::new();
        }
        let Some(platform) = self.platform() else { return Vec::new() };
        let mut found = platform.attached(m.usb.iter().map(|f| f.model).collect()).unwrap_or_default();
        found.retain(|d| m.usb_filter(d.model).is_some());
        found
    }

    /// Opens `device` for `plugin`, whose instance hasn't stopped (`live`, asked with the state held, as a
    /// stop closes).
    fn open(&self, plugin: &str, m: &Manifest, device: &str, live: impl FnOnce() -> bool) -> Result<u64, types::Error> {
        let platform = self.platform().ok_or_else(|| failed(UsbFailure::Unsupported))?;
        let found = self.attached(m).into_iter().find(|d| d.id == device);
        let filter = found.and_then(|d| m.usb_filter(d.model)).ok_or_else(|| error(types::ErrorKind::NotFound, format!("{device} is not an attached device it reaches")))?;
        let mut s = self.state();
        if !live() {
            return Err(stopped());
        }
        if let Some(h) = &s.held {
            if h.plugin != plugin || !(h.wanted)() {
                return Err(error(types::ErrorKind::Refused, "nori is with another device"));
            }
            if h.unit.as_ref().is_some_and(|u| u != device) {
                return Err(error(types::ErrorKind::NotFound, "another device than the one read before"));
            }
        }
        s.next += 1;
        let key = s.next;
        // Kept open between two calls of a session.
        if s.held.is_some() {
            if let Some(open) = s.open.as_mut().filter(|o| o.key == 0 && o.device == device) {
                open.key = key;
                return Ok(key);
            }
        }
        if s.open.is_some() {
            return Err(error(types::ErrorKind::Refused, "a USB device is open already"));
        }
        platform.allowed(device.to_string()).map_err(|f| match f {
            UsbFailure::Refused => error(types::ErrorKind::Refused, "the user hasn't allowed this USB device"),
            f => failed(f),
        })?;
        platform.open(device.to_string(), filter.model).map_err(failed)?;
        if let Some(h) = &mut s.held {
            h.unit = Some(device.into());
        }
        s.open = Some(Open { key, plugin: plugin.into(), device: device.into(), filter: filter.clone(), sent: None, last_id: None });
        Ok(key)
    }

    fn send(&self, key: u64, report: Vec<u8>) -> Result<(), types::Error> {
        let platform = self.platform().ok_or_else(|| failed(UsbFailure::Unsupported))?;
        let mut s = self.state();
        let State { open, held, .. } = &mut *s;
        let open = open.as_mut().filter(|o| o.key == key).ok_or_else(closed)?;
        if held.as_ref().is_some_and(|h| !(h.wanted)()) {
            return Err(error(types::ErrorKind::Refused, "nori has left the device"));
        }
        if report.len() > MOST_BYTES {
            return Err(error(types::ErrorKind::Refused, format!("a report has at most {MOST_BYTES} bytes")));
        }
        let among = |starts: &[crate::manifest::ReportStart]| starts.iter().any(|p| p.starts(&report));
        let changes = held.as_mut().filter(|h| {
            h.saves
                && match h.step {
                    Step::Read => false,
                    Step::Write => h.written < MOST_WRITES && among(&open.filter.writes),
                    Step::Store if open.filter.sequence => open.filter.stores.get(h.stores).is_some_and(|p| p.starts(&report)),
                    Step::Store => h.stores == 0 && among(&open.filter.stores),
                    Step::Adjust => h.written < 4 && among(&open.filter.controls),
                }
        });
        if let Some(h) = changes {
            h.written += 1;
            if h.step == Step::Store {
                h.stores += 1;
            }
        } else if !among(&open.filter.reads) {
            let start: Vec<String> = report.iter().take(8).map(|b| format!("{b:02x}")).collect();
            nori_model::alog::info(&format!("plugin {}: a USB report starting {} is none it may send now", open.plugin, start.join(" ")));
            return Err(error(types::ErrorKind::Refused, "the report starts as none its manifest lists for this step"));
        }
        if let Some(left) = open.sent.and_then(|at| APART.checked_sub(at.elapsed())) {
            std::thread::sleep(left);
        }
        open.sent = Some(Instant::now());
        let id = report.first().copied();
        open.last_id = None;
        platform.send(report).map_err(failed)?;
        open.last_id = id;
        Ok(())
    }

    fn get_report(&self, key: u64, feature: bool, id: u8, size: u16) -> Result<Vec<u8>, types::Error> {
        let platform = self.platform().ok_or_else(|| failed(UsbFailure::Unsupported))?;
        let mut s = self.state();
        if s.held.as_ref().is_some_and(|h| !(h.wanted)()) {
            return Err(closed());
        }
        let open = s.open.as_mut().filter(|o| o.key == key).ok_or_else(closed)?;
        if open.last_id != Some(id) || !(2..=MOST_BYTES).contains(&usize::from(size)) {
            return Err(error(types::ErrorKind::Refused, "invalid HID reply ID or size"));
        }
        if let Some(left) = open.sent.and_then(|at| APART.checked_sub(at.elapsed())) {
            std::thread::sleep(left);
        }
        open.sent = Some(Instant::now());
        let reply = platform.get_report(feature, id, size).map_err(failed)?;
        if reply.len() != usize::from(size) || reply.first() != Some(&id) {
            return Err(error(types::ErrorKind::Parse, "unexpected HID reply"));
        }
        Ok(reply)
    }

    fn receive(&self, key: u64, timeout_ms: u32) -> Result<Vec<u8>, types::Error> {
        let platform = self.platform().ok_or_else(|| failed(UsbFailure::Unsupported))?;
        let s = self.state();
        s.open.as_ref().filter(|o| o.key == key).ok_or_else(closed)?;
        platform.receive(timeout_ms.clamp(1, MOST_WAIT_MS)).map_err(failed)
    }

    fn close_in(&self, s: &mut State, which: impl FnOnce(&Open) -> bool) {
        if s.open.as_ref().is_some_and(which) {
            s.open = None;
            if let Some(platform) = self.platform() {
                platform.let_go();
            }
        }
    }

    /// The connection of `key` is let go, or every one of `plugin`'s as its call ends. Within a session the
    /// device itself stays open for the session's next call.
    fn unlink(&self, which: impl Fn(&Open) -> bool) {
        let mut s = self.state();
        if s.held.is_none() {
            self.close_in(&mut s, which);
        } else if let Some(open) = s.open.as_mut().filter(|o| which(o)) {
            open.key = 0;
        }
    }

    /// A call of `plugin`'s ended.
    pub(crate) fn call_ended(&self, plugin: &str) {
        self.unlink(|o| o.plugin == plugin);
    }

    /// `plugin` stopped: the device it had open closes, and a session with it sends nothing more. Returns
    /// once it has.
    pub(crate) fn let_go(&self, plugin: &str) {
        let mut s = self.state();
        if let Some(h) = s.held.as_mut().filter(|h| h.plugin == plugin) {
            h.wanted = Arc::new(|| false);
        }
        self.close_in(&mut s, |o| o.plugin == plugin);
    }

    /// Holds the bus for a session with `plugin`: a save, to `unit` alone, or a read. None while another
    /// session or call has a device open. `wanted` is asked before each report.
    pub(crate) fn hold(self: &Arc<Self>, plugin: &str, saves: bool, unit: Option<String>, wanted: nori_devices::onboard_eq::Wanted) -> Option<Session> {
        let mut s = self.state();
        if s.held.is_some() || s.open.is_some() {
            return None;
        }
        s.next += 1;
        let id = s.next;
        s.held = Some(Held { id, plugin: plugin.into(), step: Step::Read, saves, unit, wanted, written: 0, stores: 0 });
        Some(Session { bus: self.clone(), id })
    }
}

/// nori's hold on the bus ([`Bus::hold`]); the device closes as it ends.
pub(crate) struct Session {
    bus: Arc<Bus>,
    id: u64,
}

impl Session {
    fn with<R>(&self, f: impl FnOnce(&mut Held) -> R) -> Option<R> {
        self.bus.state().held.as_mut().filter(|h| h.id == self.id).map(f)
    }

    /// What the plugin's next call may send.
    pub(crate) fn step(&self, step: Step) {
        self.with(|h| h.step = step);
    }

    /// Whether a report that changes the device went out.
    pub(crate) fn wrote(&self) -> bool {
        self.with(|h| h.written > 0).unwrap_or(true)
    }

    /// The device opened in it.
    pub(crate) fn unit(&self) -> Option<String> {
        self.with(|h| h.unit.clone()).flatten()
    }

    /// The device left the bus as it stored: it is looked for again, by whatever id it has then. Nothing but
    /// reads goes to it from now on.
    pub(crate) fn relink(&self) {
        let mut s = self.bus.state();
        if let Some(h) = s.held.as_mut().filter(|h| h.id == self.id) {
            (h.unit, h.saves) = (None, false);
            self.bus.close_in(&mut s, |_| true);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let mut s = self.bus.state();
        if s.held.as_ref().is_some_and(|h| h.id == self.id) {
            s.held = None;
            self.bus.close_in(&mut s, |_| true);
        }
    }
}

/// A device a plugin opened; it closes when the plugin drops it.
pub struct Connection {
    key: u64,
    bus: Arc<Bus>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.bus.unlink(|o| o.key == self.key);
    }
}

fn stopped() -> types::Error {
    error(types::ErrorKind::Refused, "the plugin stopped")
}

fn closed() -> types::Error {
    error(types::ErrorKind::Refused, "the USB device is closed")
}

fn failed(f: UsbFailure) -> types::Error {
    let kind = match f {
        UsbFailure::Unsupported => types::ErrorKind::Unsupported,
        UsbFailure::NotFound => types::ErrorKind::NotFound,
        UsbFailure::Refused => types::ErrorKind::Refused,
        UsbFailure::Timeout => types::ErrorKind::Timeout,
        UsbFailure::Failed { .. } => types::ErrorKind::Network,
    };
    error(kind, f.to_string())
}

impl w::Host for Host {
    fn connected(&mut self) -> Vec<w::Device> {
        self.usb.attached(&self.manifest).into_iter().map(|d| w::Device { id: d.id, vendor: d.model.vendor, product: d.model.product, name: d.name }).collect()
    }
}

impl crate::runtime::nori::plugin::usb_reports::Host for Host {
    fn get_report(&mut self, c: Resource<Connection>, feature: bool, id: u8, size: u16) -> Result<Vec<u8>, types::Error> {
        let key = self.table.get(&c).map_err(table)?.key;
        self.mark.waiting(|| self.usb.get_report(key, feature, id, size))
    }

    fn verifying(&mut self, c: Resource<Connection>) -> bool {
        let Ok(connection) = self.table.get(&c) else { return false };
        let s = self.usb.state();
        s.open.as_ref().is_some_and(|o| o.key == connection.key) && s.held.as_ref().is_some_and(|h| h.written > 0 && h.step == Step::Read)
    }

    fn wait(&mut self, c: Resource<Connection>, ms: u32) -> Result<(), types::Error> {
        let key = self.table.get(&c).map_err(table)?.key;
        if ms > MOST_WAIT_MS || self.usb.state().open.as_ref().is_none_or(|o| o.key != key) {
            return Err(error(types::ErrorKind::Refused, "invalid HID wait"));
        }
        self.mark.waiting(|| std::thread::sleep(Duration::from_millis(ms.into())));
        Ok(())
    }
}

impl w::HostConnection for Host {
    fn open(&mut self, device: String) -> Result<Resource<Connection>, types::Error> {
        let key = self.mark.waiting(|| self.usb.open(&self.id, &self.manifest, &device, || !self.pipes.stopped()))?;
        self.table.push(Connection { key, bus: self.usb.clone() }).map_err(table)
    }

    fn send(&mut self, c: Resource<Connection>, report: Vec<u8>) -> Result<(), types::Error> {
        let key = self.table.get(&c).map_err(table)?.key;
        self.mark.waiting(|| self.usb.send(key, report))
    }

    fn receive(&mut self, c: Resource<Connection>, timeout_ms: u32) -> Result<Vec<u8>, types::Error> {
        let key = self.table.get(&c).map_err(table)?.key;
        self.mark.waiting(|| self.usb.receive(key, timeout_ms))
    }

    fn drop(&mut self, c: Resource<Connection>) -> wasmtime::Result<()> {
        self.table.delete(c)?;
        Ok(())
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Plugins {
    /// The platform's USB, which plugins' devices are reached through.
    pub fn use_usb(&self, platform: Arc<dyn UsbHid>) {
        *self.usb.platform.lock().unwrap_or_else(PoisonError::into_inner) = Some(platform);
    }

    /// The names of the attached devices running plugin `id` reaches that the user hasn't let nori open:
    /// its page offers to ask ([`Plugins::ask_usb`]). Lists USB devices, so not on the UI thread.
    pub fn usb_waiting(&self, id: String) -> Vec<String> {
        self.unallowed(&id).into_iter().map(|d| d.name).collect()
    }

    /// The user asked to allow plugin `id`'s devices: the system asks about each still waiting, and this
    /// returns once they answered. Whether nori may open every one now.
    pub fn ask_usb(&self, id: String) -> bool {
        let Some(platform) = self.usb.platform() else { return false };
        // Each asked, though one before it was refused.
        let answers: Vec<bool> = self.unallowed(&id).into_iter().map(|d| platform.ask(d.id).is_ok()).collect();
        answers.into_iter().all(|allowed| allowed)
    }
}

impl Plugins {
    pub(crate) fn unallowed(&self, id: &str) -> Vec<UsbDevice> {
        let Some(i) = self.running().into_iter().find(|i| i.manifest.id == id) else { return Vec::new() };
        let Some(platform) = self.usb.platform() else { return Vec::new() };
        self.usb.attached(&i.manifest).into_iter().filter(|d| platform.allowed(d.id.clone()).is_err()).collect()
    }
}
