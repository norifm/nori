//! Bluetooth for plugins, only to the devices their manifest's filter matches, over the platform's own
//! ([`Bluetooth`]: Android's `BluetoothSocket` and `BluetoothGatt`, BlueZ on Linux, IOBluetooth and
//! CoreBluetooth on macOS). Calls block on the plugin's own thread; what a device sends comes back
//! through [`crate::Plugins::bluetooth_heard`].

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use wasmtime::component::Resource;

use crate::runtime::nori::plugin::bluetooth as w;
use crate::runtime::{types, Host, Kept};

/// A Bluetooth device the platform has connected.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct BtDevice {
    /// The platform's id of it (its address).
    pub id: String,
    pub name: String,
    /// The service UUIDs it offers, lowercase.
    pub services: Vec<String>,
    pub vendor: Option<u16>,
    pub product: Option<u16>,
}

impl BtDevice {
    pub(crate) fn is_audio(&self) -> bool {
        // A2DP audio sink and hands-free.
        const AUDIO: [&str; 2] = ["0000110b-0000-1000-8000-00805f9b34fb", "0000111e-0000-1000-8000-00805f9b34fb"];
        self.services.iter().any(|s| AUDIO.iter().any(|a| s.eq_ignore_ascii_case(a)))
    }
}

/// Why a Bluetooth call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error))]
pub enum BtFailure {
    /// This platform, or this device, has no such thing.
    Unsupported,
    NotFound,
    /// Not allowed (Android's permission not granted).
    Refused,
    Timeout,
    Failed { detail: String },
}

impl std::fmt::Display for BtFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for BtFailure {}

/// What the platform threw (a permission taken back, a bad argument) is that call's failure.
#[cfg(feature = "ffi")]
impl From<uniffi::UnexpectedUniFFICallbackError> for BtFailure {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        BtFailure::Failed { detail: e.reason }
    }
}

/// The platform's Bluetooth. A link is a channel the host numbered; what comes on it the platform
/// hands to [`crate::Plugins::bluetooth_heard`], and a link it loses to [`crate::Plugins::bluetooth_lost`].
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait Bluetooth: Send + Sync {
    /// Reports devices connecting and going ([`crate::Plugins::bluetooth_connected`],
    /// [`crate::Plugins::bluetooth_disconnected`]) while on; off, it holds no listener.
    fn watch(&self, on: bool);
    fn connected(&self) -> Vec<BtDevice>;
    /// Opens `link`, an RFCOMM channel to `device`'s `service`.
    fn rfcomm(&self, link: u64, device: String, service: String) -> Result<(), BtFailure>;
    fn rfcomm_write(&self, link: u64, bytes: Vec<u8>) -> Result<(), BtFailure>;
    /// Opens `link`, a GATT connection to `device` with its services discovered.
    fn gatt(&self, link: u64, device: String) -> Result<(), BtFailure>;
    fn gatt_mtu(&self, link: u64) -> u16;
    fn gatt_services(&self, link: u64) -> Vec<String>;
    fn gatt_read(&self, link: u64, service: String, characteristic: String) -> Result<Vec<u8>, BtFailure>;
    fn gatt_write(&self, link: u64, service: String, characteristic: String, bytes: Vec<u8>, with_response: bool) -> Result<(), BtFailure>;
    fn gatt_notify(&self, link: u64, service: String, characteristic: String, on: bool) -> Result<(), BtFailure>;
    fn close(&self, link: u64);
}

/// The most bytes an RFCOMM channel keeps for the plugin; older ones go first.
const KEPT_MOST: usize = 64 << 10;
/// The longest one RFCOMM read waits.
const READ_LONGEST: Duration = Duration::from_secs(30);

pub(crate) enum LinkKind {
    Rfcomm { service: String },
    Gatt,
}

struct LinkState {
    plugin: String,
    device: String,
    kind: LinkKind,
    /// What came on an RFCOMM channel that no read has taken yet.
    waiting: VecDeque<u8>,
    lost: bool,
}

#[derive(Default)]
struct Links {
    next: u64,
    open: HashMap<u64, LinkState>,
}

/// What came on a link, for its plugin.
pub(crate) struct Heard {
    pub plugin: String,
    pub device: String,
    /// An RFCOMM channel's service, whose bytes are taken when the plugin hears them.
    pub rfcomm: Option<String>,
}

pub(crate) struct Connection {
    pub device: BtDevice,
    // Only a live arrival on a platform reporting outputs waits for an audio service.
    pending: Option<PendingOutput>,
    pub announced: Option<AnnouncedOutput>,
}

pub(crate) struct PendingOutput {
    pub client: bool,
    pub by_id: Vec<String>,
}

pub(crate) struct AnnouncedOutput {
    pub name: String,
    pub by_id: Vec<String>,
    pub by_name: Vec<String>,
}

/// What the host knows of Bluetooth: the platform, the devices connected and the links plugins hold.
#[derive(Default)]
pub(crate) struct Radio {
    platform: Mutex<Option<Arc<dyn Bluetooth>>>,
    connected: Mutex<Vec<Connection>>,
    links: Mutex<Links>,
    came: Condvar,
}

impl Radio {
    pub(crate) fn platform(&self) -> Option<Arc<dyn Bluetooth>> {
        self.platform.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn set_platform(&self, p: Arc<dyn Bluetooth>) {
        *self.platform.lock().unwrap_or_else(PoisonError::into_inner) = Some(p);
    }

    pub(crate) fn connected(&self) -> Vec<BtDevice> {
        self.connected.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|c| c.device.clone()).collect()
    }

    pub(crate) fn clear_connected(&self) {
        self.connected.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// A replacement with the same plugin id hasn't heard the old instance's hooks.
    pub(crate) fn forget_plugin(&self, id: &str) {
        for c in self.connected.lock().unwrap_or_else(PoisonError::into_inner).iter_mut() {
            if let Some(pending) = &mut c.pending {
                pending.by_id.retain(|p| p != id);
            }
            if let Some(output) = &mut c.announced {
                output.by_id.retain(|p| p != id);
                output.by_name.retain(|p| p != id);
            }
        }
    }

    /// A plugin may already be watching when the client starts listening.
    pub(crate) fn client_started_listening(&self) {
        for c in self.connected.lock().unwrap_or_else(PoisonError::into_inner).iter_mut() {
            if let Some(pending) = &mut c.pending {
                pending.client = false;
            }
        }
    }

    /// The device can arrive before BlueZ reports its audio UUIDs. Announce it only once.
    pub(crate) fn arrived(&self, device: BtDevice, came: bool, by_id: &[String], by_name: impl FnOnce(&[String]) -> Vec<String>) -> (bool, Option<PendingOutput>) {
        let mut connected = self.connected.lock().unwrap_or_else(PoisonError::into_inner);
        let (new, connection) = match connected.iter_mut().find(|c| c.device.id == device.id) {
            Some(c) => {
                c.device = device;
                (false, c)
            }
            None => {
                let pending = came.then(|| PendingOutput { client: true, by_id: by_id.to_vec() });
                (true, connected.push_mut(Connection { device, pending, announced: None }))
            }
        };
        let output = if connection.pending.is_some() && connection.device.is_audio() {
            // A rescan can find the audio service too. Keep it and later updates silent.
            connection.pending.take().filter(|_| came).inspect(|p| {
                connection.announced = Some(AnnouncedOutput { name: connection.device.name.clone(), by_name: by_name(&p.by_id), by_id: p.by_id.clone() });
            })
        } else {
            None
        };
        (new, output)
    }

    /// Device `id` went: its links are lost. Return its connection to pair the hooks.
    pub(crate) fn went(&self, id: &str) -> Option<Connection> {
        let connection = {
            let mut c = self.connected.lock().unwrap_or_else(PoisonError::into_inner);
            c.iter().position(|d| d.device.id == id).map(|at| c.remove(at))
        };
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        links.open.values_mut().filter(|l| l.device == id).for_each(|l| l.lost = true);
        self.came.notify_all();
        connection
    }

    fn open(&self, plugin: &str, device: &str, kind: LinkKind) -> u64 {
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        links.next += 1;
        let id = links.next;
        links.open.insert(id, LinkState { plugin: plugin.into(), device: device.into(), kind, waiting: VecDeque::new(), lost: false });
        id
    }

    fn close(&self, link: u64) {
        let had = self.links.lock().unwrap_or_else(PoisonError::into_inner).open.remove(&link).is_some();
        if let (true, Some(p)) = (had, self.platform()) {
            p.close(link);
        }
    }

    /// `bytes` came on `link`: an RFCOMM channel keeps them for a read. Whose link it is.
    pub(crate) fn heard(&self, link: u64, bytes: &[u8]) -> Option<Heard> {
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        let l = links.open.get_mut(&link)?;
        let rfcomm = match &l.kind {
            LinkKind::Rfcomm { service } => {
                l.waiting.extend(bytes);
                let over = l.waiting.len().saturating_sub(KEPT_MOST);
                l.waiting.drain(..over);
                self.came.notify_all();
                Some(service.clone())
            }
            LinkKind::Gatt => None,
        };
        Some(Heard { plugin: l.plugin.clone(), device: l.device.clone(), rfcomm })
    }

    /// What `link` has that no read took.
    pub(crate) fn take(&self, link: u64) -> Vec<u8> {
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        links.open.get_mut(&link).map(|l| l.waiting.drain(..).collect()).unwrap_or_default()
    }

    /// `link` is lost; the device it was to, while a plugin still holds it.
    pub(crate) fn lost(&self, link: u64) -> Option<String> {
        let device = self.links.lock().unwrap_or_else(PoisonError::into_inner).open.get_mut(&link).map(|l| {
            l.lost = true;
            l.device.clone()
        });
        self.came.notify_all();
        device
    }

    /// Up to `max` bytes of `link`, waiting at most `wait` for any; empty once it is lost.
    fn read(&self, link: u64, max: usize, wait: Duration) -> Result<Vec<u8>, types::Error> {
        let until = Instant::now() + wait.min(READ_LONGEST);
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let l = links.open.get_mut(&link).ok_or_else(|| error(types::ErrorKind::Other, "no such channel"))?;
            if !l.waiting.is_empty() {
                let n = max.min(l.waiting.len());
                return Ok(l.waiting.drain(..n).collect());
            }
            if l.lost {
                return Ok(Vec::new());
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(error(types::ErrorKind::Timeout, "timed out"));
            }
            links = self.came.wait_timeout(links, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// A channel a plugin holds; it closes when the plugin drops it or its instance goes.
pub struct Link {
    id: u64,
    radio: Arc<Radio>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.radio.close(self.id);
    }
}

pub struct Rfcomm(Link);
pub struct Gatt(Link);

fn error(kind: types::ErrorKind, detail: impl Into<String>) -> types::Error {
    types::Error { kind, detail: detail.into() }
}

fn failed(f: BtFailure) -> types::Error {
    let kind = match f {
        BtFailure::Unsupported => types::ErrorKind::Unsupported,
        BtFailure::NotFound => types::ErrorKind::NotFound,
        BtFailure::Refused => types::ErrorKind::Refused,
        BtFailure::Timeout => types::ErrorKind::Timeout,
        BtFailure::Failed { .. } => types::ErrorKind::Network,
    };
    error(kind, f.to_string())
}

/// `text` as a Bluetooth UUID (`0000180f-0000-1000-8000-00805f9b34fb`), lowercase: a plugin's other text
/// fails its own call and never reaches the platform.
fn uuid(text: &str) -> Result<String, types::Error> {
    let dashes = [8, 13, 18, 23];
    let canonical = text.len() == 36 && text.char_indices().all(|(i, c)| if dashes.contains(&i) { c == '-' } else { c.is_ascii_hexdigit() });
    if canonical {
        Ok(text.to_ascii_lowercase())
    } else {
        Err(error(types::ErrorKind::Parse, format!("{text:?} is not a UUID")))
    }
}

fn device_out(d: BtDevice) -> w::Device {
    w::Device { id: d.id, name: d.name, services: d.services, vendor: d.vendor, product: d.product }
}

impl Host {
    /// The platform, once `device` is connected and among those the plugin reaches.
    fn reach(&self, device: &str) -> Result<Arc<dyn Bluetooth>, types::Error> {
        let platform = self.radio.platform().ok_or_else(|| error(types::ErrorKind::Unsupported, "no Bluetooth here"))?;
        if !self.radio.connected().iter().any(|d| d.id == device && self.manifest.reaches_device(d)) {
            return Err(error(types::ErrorKind::NotFound, format!("{device} is not a connected device it reaches")));
        }
        Ok(platform)
    }

    fn link(&mut self, device: String, kind: LinkKind, open: impl FnOnce(&dyn Bluetooth, u64) -> Result<(), BtFailure>) -> Result<Link, types::Error> {
        let platform = self.reach(&device)?;
        let link = Link { id: self.radio.open(&self.id, &device, kind), radio: self.radio.clone() };
        open(&*platform, link.id).map_err(failed)?;
        Ok(link)
    }

    fn platform(&self) -> Result<Arc<dyn Bluetooth>, types::Error> {
        self.radio.platform().ok_or_else(|| error(types::ErrorKind::Unsupported, "no Bluetooth here"))
    }

    fn rfcomm_id(&self, r: &Resource<w::Rfcomm>) -> Result<u64, types::Error> {
        self.table.get(r).map(|r| r.0.id).map_err(|e| error(types::ErrorKind::Other, e.to_string()))
    }

    fn gatt_id(&self, g: &Resource<w::Gatt>) -> Result<u64, types::Error> {
        self.table.get(g).map(|g| g.0.id).map_err(|e| error(types::ErrorKind::Other, e.to_string()))
    }
}

impl Kept for w::Rfcomm {
    type Entry = Rfcomm;
}

impl Kept for w::Gatt {
    type Entry = Gatt;
}

impl w::Host for Host {
    fn connected(&mut self) -> Vec<w::Device> {
        self.radio.connected().into_iter().filter(|d| self.manifest.reaches_device(d)).map(device_out).collect()
    }
}

impl w::HostRfcomm for Host {
    fn open(&mut self, device: String, service: String) -> Result<Resource<w::Rfcomm>, types::Error> {
        let to = (device.clone(), uuid(&service)?);
        let link = self.link(device, LinkKind::Rfcomm { service: to.1.clone() }, |p, id| p.rfcomm(id, to.0, to.1))?;
        self.table.push(Rfcomm(link)).map_err(|e| error(types::ErrorKind::Other, e.to_string()))
    }

    fn read(&mut self, r: Resource<w::Rfcomm>, max: u32, timeout_ms: u32) -> Result<Vec<u8>, types::Error> {
        let id = self.rfcomm_id(&r)?;
        self.mark.waiting(|| self.radio.read(id, max as usize, Duration::from_millis(timeout_ms as u64)))
    }

    fn write(&mut self, r: Resource<w::Rfcomm>, bytes: Vec<u8>) -> Result<(), types::Error> {
        let id = self.rfcomm_id(&r)?;
        self.platform()?.rfcomm_write(id, bytes).map_err(failed)
    }

    fn drop(&mut self, r: Resource<w::Rfcomm>) -> wasmtime::Result<()> {
        self.table.delete(r)?;
        Ok(())
    }
}

impl w::HostGatt for Host {
    fn open(&mut self, device: String) -> Result<Resource<w::Gatt>, types::Error> {
        let to = device.clone();
        let link = self.link(device, LinkKind::Gatt, |p, id| p.gatt(id, to))?;
        self.table.push(Gatt(link)).map_err(|e| error(types::ErrorKind::Other, e.to_string()))
    }

    fn mtu(&mut self, g: Resource<w::Gatt>) -> u16 {
        match (self.gatt_id(&g), self.platform()) {
            (Ok(id), Ok(p)) => p.gatt_mtu(id),
            _ => 23,
        }
    }

    fn services(&mut self, g: Resource<w::Gatt>) -> Vec<String> {
        match (self.gatt_id(&g), self.platform()) {
            (Ok(id), Ok(p)) => p.gatt_services(id),
            _ => Vec::new(),
        }
    }

    fn read(&mut self, g: Resource<w::Gatt>, service: String, characteristic: String) -> Result<Vec<u8>, types::Error> {
        let id = self.gatt_id(&g)?;
        self.platform()?.gatt_read(id, uuid(&service)?, uuid(&characteristic)?).map_err(failed)
    }

    fn write(&mut self, g: Resource<w::Gatt>, service: String, characteristic: String, bytes: Vec<u8>, with_response: bool) -> Result<(), types::Error> {
        let id = self.gatt_id(&g)?;
        self.platform()?.gatt_write(id, uuid(&service)?, uuid(&characteristic)?, bytes, with_response).map_err(failed)
    }

    fn notify(&mut self, g: Resource<w::Gatt>, service: String, characteristic: String, on: bool) -> Result<(), types::Error> {
        let id = self.gatt_id(&g)?;
        self.platform()?.gatt_notify(id, uuid(&service)?, uuid(&characteristic)?, on).map_err(failed)
    }

    fn drop(&mut self, g: Resource<w::Gatt>) -> wasmtime::Result<()> {
        self.table.delete(g)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_uuid_reaches_the_platform() {
        assert_eq!(uuid("956C7B26-d49a-4ba8-b03f-b17d393cb6e2").unwrap(), "956c7b26-d49a-4ba8-b03f-b17d393cb6e2");
        for bad in ["", "180f", "956c7b26-d49a-4ba8-b03f-b17d393cb6e", "956c7b26xd49a-4ba8-b03f-b17d393cb6e2", "956c7b26-d49a-4ba8-b03f-b17d393cb6eg", "956c7b26-d49a-4ba8-b03f-b17d393cb6e2 "] {
            assert_eq!(uuid(bad).map_err(|e| e.kind), Err(types::ErrorKind::Parse), "{bad:?}");
        }
    }

    #[test]
    fn an_rfcomm_read_takes_what_came_and_ends_once_lost() {
        let radio = Radio::default();
        let link = radio.open("p", "d", LinkKind::Rfcomm { service: "s".into() });
        assert_eq!(radio.read(link, 8, Duration::ZERO).map_err(|e| e.kind), Err(types::ErrorKind::Timeout));
        radio.heard(link, b"hello");
        assert_eq!(radio.read(link, 3, Duration::ZERO).unwrap(), b"hel");
        assert_eq!(radio.take(link), b"lo");
        let bytes: Vec<u8> = (0..KEPT_MOST + 10).map(|i| i as u8).collect();
        radio.heard(link, &bytes);
        assert!(radio.take(link) == bytes[10..], "only the newest are kept");
        radio.lost(link);
        assert_eq!(radio.read(link, 8, Duration::from_secs(1)).unwrap(), b"", "the end of the channel");
    }
}
