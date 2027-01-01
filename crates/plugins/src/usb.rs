//! USB HID for plugins, only to the devices their manifest's filters match, over the platform's own
//! ([`UsbHid`]: Android's USB host, hidapi on a computer; builds for stores have none). The host enforces the
//! rules in docs/developers/plugin-host.md#usb-hid here, and the platform those on which devices may be
//! opened at all. With no plugin declaring a filter, the platform is never asked.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use wasmtime::component::Resource;

use crate::manifest::{Manifest, UsbFilter};
use crate::runtime::nori::plugin::usb_hid as w;
use crate::runtime::{types, Host, Kept};
use crate::sockets::{error, table};
use crate::Plugins;

/// The longest report sent.
const MOST_BYTES: usize = 1024;
/// The least time between two reports sent: a plugin caught in a loop asks at most 200 times a second.
const APART: Duration = Duration::from_millis(5);
/// The longest one read waits. Turning a plugin off waits for the read on its way at most this long.
const MOST_WAIT_MS: u32 = 1_000;
/// The most reports that change a device sent for one tap.
pub(crate) const MOST_WRITES: usize = 64;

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

/// The device open now.
struct Open {
    key: u64,
    plugin: String,
    filter: UsbFilter,
    /// When the last report went out.
    sent: Option<Instant>,
    /// The ID of the last report that went out: a control reply is asked for that one alone.
    last_id: Option<u8>,
}

impl Open {
    /// Waits until the next report may go out.
    fn pace(&mut self) {
        if let Some(left) = self.sent.and_then(|at| APART.checked_sub(at.elapsed())) {
            std::thread::sleep(left);
        }
        self.sent = Some(Instant::now());
    }
}

#[derive(Default)]
struct State {
    last_key: u64,
    open: Option<Open>,
}

impl State {
    fn open(&mut self, key: u64) -> Result<&mut Open, types::Error> {
        self.open.as_mut().filter(|o| o.key == key).ok_or_else(|| error(types::ErrorKind::Refused, "the USB device is closed"))
    }
}

/// The platform's USB and the one device open. Its state is held over each report, so a stop returns once
/// the report on its way is over and the device closed.
#[derive(Default)]
pub(crate) struct Bus {
    platform: Mutex<Option<Arc<dyn UsbHid>>>,
    state: Mutex<State>,
}

impl Bus {
    fn platform(&self) -> Result<Arc<dyn UsbHid>, types::Error> {
        crate::held(&self.platform).clone().ok_or_else(|| failed(UsbFailure::Unsupported))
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
        let Ok(platform) = self.platform() else { return Vec::new() };
        let mut found = platform.attached(m.usb.iter().map(|f| f.model).collect()).unwrap_or_default();
        found.retain(|d| m.usb_filter(d.model).is_some());
        found
    }

    /// Opens `device` for the plugin of `m`, unless its instance has stopped: asked with the state held, as a
    /// stop closes.
    fn open(&self, m: &Manifest, device: &str, stopped: impl FnOnce() -> bool) -> Result<u64, types::Error> {
        let platform = self.platform()?;
        let found = self.attached(m).into_iter().find(|d| d.id == device);
        let filter = found.and_then(|d| m.usb_filter(d.model)).ok_or_else(|| error(types::ErrorKind::NotFound, format!("{device} is not an attached device it reaches")))?;
        let mut s = self.state();
        if stopped() {
            return Err(error(types::ErrorKind::Refused, "the plugin stopped"));
        }
        if s.open.is_some() {
            return Err(error(types::ErrorKind::Refused, "a USB device is open already"));
        }
        platform.allowed(device.into()).map_err(|f| match f {
            UsbFailure::Refused => error(types::ErrorKind::Refused, "the user hasn't allowed this USB device"),
            f => failed(f),
        })?;
        platform.open(device.into(), filter.model).map_err(failed)?;
        s.last_key += 1;
        let key = s.last_key;
        s.open = Some(Open { key, plugin: m.id.clone(), filter: filter.clone(), sent: None, last_id: None });
        Ok(key)
    }

    /// Sends `report`. One that changes the device takes one of `writes_left`.
    fn send(&self, key: u64, report: Vec<u8>, writes_left: &mut usize) -> Result<(), types::Error> {
        let platform = self.platform()?;
        let mut s = self.state();
        let open = s.open(key)?;
        if report.len() > MOST_BYTES {
            return Err(error(types::ErrorKind::Refused, format!("a report has at most {MOST_BYTES} bytes")));
        }
        if !open.filter.reads.iter().any(|p| p.starts(&report)) {
            if *writes_left == 0 || !open.filter.writes.iter().any(|p| p.starts(&report)) {
                let start: Vec<String> = report.iter().take(8).map(|b| format!("{b:02x}")).collect();
                nori_model::alog::info(&format!("plugin {}: a USB report starting {} is none it may send now", open.plugin, start.join(" ")));
                return Err(error(types::ErrorKind::Refused, "the report starts as none its manifest lists for this call"));
            }
            *writes_left -= 1;
        }
        open.pace();
        open.last_id = None;
        let id = report.first().copied();
        platform.send(report).map_err(failed)?;
        open.last_id = id;
        Ok(())
    }

    fn receive(&self, key: u64, timeout_ms: u32) -> Result<Vec<u8>, types::Error> {
        let platform = self.platform()?;
        let mut s = self.state();
        s.open(key)?;
        platform.receive(timeout_ms.clamp(1, MOST_WAIT_MS)).map_err(failed)
    }

    fn get_report(&self, key: u64, feature: bool, id: u8, size: u16) -> Result<Vec<u8>, types::Error> {
        let platform = self.platform()?;
        let mut s = self.state();
        let open = s.open(key)?;
        if open.last_id != Some(id) || !(2..=MOST_BYTES).contains(&usize::from(size)) {
            return Err(error(types::ErrorKind::Refused, "invalid HID reply ID or size"));
        }
        open.pace();
        let reply = platform.get_report(feature, id, size).map_err(failed)?;
        if reply.len() != usize::from(size) || reply.first() != Some(&id) {
            return Err(error(types::ErrorKind::Parse, "unexpected HID reply"));
        }
        Ok(reply)
    }

    fn close(&self, which: impl FnOnce(&Open) -> bool) {
        let mut s = self.state();
        if s.open.as_ref().is_some_and(which) {
            s.open = None;
            if let Ok(platform) = self.platform() {
                platform.let_go();
            }
        }
    }

    /// Closes the device opened as `key`, if it still is.
    pub(crate) fn close_key(&self, key: u64) {
        self.close(|o| o.key == key);
    }

    /// `plugin` stopped: closes the device it has open. Returns once it is closed.
    pub(crate) fn let_go(&self, plugin: &str) {
        self.close(|o| o.plugin == plugin);
    }
}

/// A device a plugin opened; it closes when the plugin drops it.
pub struct Connection {
    key: u64,
    bus: Arc<Bus>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.bus.close_key(self.key);
    }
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

impl Kept for w::Connection {
    type Entry = Connection;
}

impl w::Host for Host {
    fn connected(&mut self) -> Vec<w::Device> {
        self.usb.attached(&self.manifest).into_iter().map(|d| w::Device { id: d.id, vendor: d.model.vendor, product: d.model.product, name: d.name }).collect()
    }
}

impl crate::runtime::nori::plugin::usb_reports::Host for Host {
    fn get_report(&mut self, c: Resource<w::Connection>, feature: bool, id: u8, size: u16) -> Result<Vec<u8>, types::Error> {
        let key = self.table.get(&c).map_err(table)?.key;
        self.mark.waiting(|| self.usb.get_report(key, feature, id, size))
    }

    fn wait(&mut self, c: Resource<w::Connection>, ms: u32) -> Result<(), types::Error> {
        let key = self.table.get(&c).map_err(table)?.key;
        self.usb.state().open(key)?;
        if ms > MOST_WAIT_MS {
            return Err(error(types::ErrorKind::Refused, format!("a wait takes at most {MOST_WAIT_MS} ms")));
        }
        self.mark.waiting(|| std::thread::sleep(Duration::from_millis(ms.into())));
        Ok(())
    }
}

impl w::HostConnection for Host {
    fn open(&mut self, device: String) -> Result<Resource<w::Connection>, types::Error> {
        let key = self.mark.waiting(|| self.usb.open(&self.manifest, &device, || self.pipes.stopped()))?;
        self.usb_open = Some(key);
        self.table.push(Connection { key, bus: self.usb.clone() }).map_err(table)
    }

    fn send(&mut self, c: Resource<w::Connection>, report: Vec<u8>) -> Result<(), types::Error> {
        let key = self.table.get(&c).map_err(table)?.key;
        self.mark.waiting(|| self.usb.send(key, report, &mut self.usb_writes))
    }

    fn receive(&mut self, c: Resource<w::Connection>, timeout_ms: u32) -> Result<Vec<u8>, types::Error> {
        let key = self.table.get(&c).map_err(table)?.key;
        self.mark.waiting(|| self.usb.receive(key, timeout_ms))
    }

    fn drop(&mut self, c: Resource<w::Connection>) -> wasmtime::Result<()> {
        self.table.delete(c)?;
        Ok(())
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Plugins {
    /// The platform's USB, which plugins' devices are reached through.
    pub fn use_usb(&self, platform: Arc<dyn UsbHid>) {
        *crate::held(&self.usb.platform) = Some(platform);
    }

    /// Whether running plugin `id` reaches an attached device that the user hasn't let nori open: its page
    /// offers to ask ([`Plugins::ask_usb`]). Lists USB devices, so not on the UI thread.
    pub fn usb_waiting(&self, id: String) -> bool {
        !self.unallowed(&id).is_empty()
    }

    /// The user asked to allow plugin `id`'s devices: the system asks about each still waiting, and this
    /// returns once they answered.
    pub fn ask_usb(&self, id: String) {
        let Ok(platform) = self.usb.platform() else { return };
        for d in self.unallowed(&id) {
            if let Err(e) = platform.ask(d.id) {
                nori_model::alog::info(&format!("plugin {id}: USB device {} not allowed: {e}", d.name));
            }
        }
    }
}

impl Plugins {
    fn unallowed(&self, id: &str) -> Vec<UsbDevice> {
        let Some(manifest) = self.running_manifest(id) else { return Vec::new() };
        let Ok(platform) = self.usb.platform() else { return Vec::new() };
        // A device can disappear between enumeration and the permission check.
        self.usb.attached(&manifest).into_iter().filter(|d| matches!(platform.allowed(d.id.clone()), Err(UsbFailure::Refused))).collect()
    }
}
