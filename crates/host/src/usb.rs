//! Plugins' USB HID on a computer, over hidapi. A device is looked for only when a plugin asks, and only
//! the models its manifest names. Linux needs a udev rule before a user may open a DAC's `/dev/hidraw*`
//! (docs/developers/plugin-host.md); without it opening one is refused.

use std::ffi::CStr;
use std::sync::{Mutex, MutexGuard};

use hidapi::{DeviceInfo, HidApi, HidDevice, HidError};
use nori_plugins::{UsbDevice, UsbFailure, UsbHid, UsbModel};

/// The longest input report read.
const MOST_BYTES: usize = 1024;

#[derive(Default)]
pub struct HidPort {
    /// Made when a plugin first looks for a device. hidapi lists every HID device then (what each says it
    /// is, none opened), and only the models asked for after.
    api: Mutex<Option<HidApi>>,
    open: Mutex<Option<HidDevice>>,
}

// It would let another program on the computer stand in for a device.
#[cfg(all(feature = "fake-usb", not(debug_assertions)))]
compile_error!("fake-usb is for trying plugins in a debug build, never for a release");

/// The computer's USB, or a simulated device's in a build with `fake-usb`.
pub(crate) fn port() -> std::sync::Arc<dyn UsbHid> {
    #[cfg(feature = "fake-usb")]
    if let Ok(at) = std::env::var("NORI_FAKE_USB") {
        return std::sync::Arc::new(nori_plugins::testing::SocketUsb::new(at));
    }
    std::sync::Arc::new(HidPort::default())
}

fn failed(e: HidError) -> UsbFailure {
    match e {
        HidError::IoError { error } if error.kind() == std::io::ErrorKind::PermissionDenied => UsbFailure::Refused,
        HidError::IoError { error } if error.kind() == std::io::ErrorKind::NotFound => UsbFailure::NotFound,
        e => UsbFailure::Failed { detail: e.to_string() },
    }
}

/// The attached device's id: its path, with when it appeared on Linux, where a path is given out again.
fn id(path: &CStr) -> String {
    let path = path.to_string_lossy().into_owned();
    #[cfg(target_os = "linux")]
    if let Ok(m) = std::fs::metadata(&path) {
        use std::os::linux::fs::MetadataExt;
        return format!("{path}@{}.{}", m.st_ctime(), m.st_ctime_nsec());
    }
    path
}

/// Whether an interface that says it is these `usages` (page, usage) is one a plugin may speak to: no
/// keyboard, keypad, mouse or pointer, and no security key (FIDO).
fn reachable(usages: &[(u16, u16)]) -> bool {
    !usages.iter().any(|(page, usage)| matches!((page, usage), (0x01, 0x01 | 0x02 | 0x06 | 0x07) | (0x07, _) | (0xf1d0, _)))
}

/// Whether the USB device hidraw node `path` belongs to has an audio interface, as sysfs tells.
#[cfg(target_os = "linux")]
fn has_audio(path: &str) -> bool {
    // .../<usb device>/<usb interface>/<hid device>/hidraw/hidraw3
    let Some(node) = std::path::Path::new(path).file_name() else { return false };
    let Ok(hid) = std::fs::canonicalize(std::path::Path::new("/sys/class/hidraw").join(node).join("device")) else { return false };
    let Some(device) = hid.ancestors().nth(2) else { return false };
    let classes = std::fs::read_dir(device).into_iter().flatten().flatten();
    classes.filter_map(|e| std::fs::read_to_string(e.path().join("bInterfaceClass")).ok()).any(|c| c.trim() == "01")
}

impl HidPort {
    /// `f` over hidapi and its list of `models`' interfaces: an interface comes once for each thing it says
    /// it is (its usages).
    fn listed<R>(&self, models: &[UsbModel], f: impl FnOnce(&HidApi, Vec<&DeviceInfo>) -> Result<R, UsbFailure>) -> Result<R, UsbFailure> {
        let mut held = self.api.lock().unwrap_or_else(|e| e.into_inner());
        let api = match held.as_mut() {
            Some(api) => api,
            None => held.insert(HidApi::new().map_err(failed)?),
        };
        api.reset_devices().map_err(failed)?;
        // hidapi reads 0 as any.
        for m in models.iter().filter(|m| m.vendor != 0 && m.product != 0) {
            api.add_devices(m.vendor, m.product).map_err(failed)?;
        }
        f(api, api.device_list().collect())
    }

    fn device(&self) -> MutexGuard<'_, Option<HidDevice>> {
        self.open.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl UsbHid for HidPort {
    fn attached(&self, models: Vec<UsbModel>) -> Result<Vec<UsbDevice>, UsbFailure> {
        self.listed(&models, |_, listed| {
            let mut found: Vec<UsbDevice> = Vec::new();
            for d in listed {
                let model = models.iter().find(|m| (m.vendor, m.product, i32::from(m.interface)) == (d.vendor_id(), d.product_id(), d.interface_number()));
                let id = id(d.path());
                if let Some(model) = model.filter(|_| !found.iter().any(|f| f.id == id)) {
                    found.push(UsbDevice { id, model: *model, name: d.product_string().unwrap_or_default().to_string() });
                }
            }
            Ok(found)
        })
    }

    /// A computer has no prompt: opening tells.
    fn allowed(&self, _: String) -> Result<(), UsbFailure> {
        Ok(())
    }

    fn ask(&self, _: String) -> Result<(), UsbFailure> {
        Ok(())
    }

    fn open(&self, device: String, model: UsbModel) -> Result<(), UsbFailure> {
        let opened = self.listed(&[model], |api, listed| {
            let same: Vec<&DeviceInfo> = listed.into_iter().filter(|d| id(d.path()) == device && d.interface_number() == i32::from(model.interface)).collect();
            let info = same.first().ok_or(UsbFailure::NotFound)?;
            let usages: Vec<(u16, u16)> = same.iter().map(|d| (d.usage_page(), d.usage())).collect();
            // hidapi doesn't tell on macOS and Windows.
            #[cfg(target_os = "linux")]
            let audio = has_audio(&info.path().to_string_lossy());
            #[cfg(not(target_os = "linux"))]
            let audio = true;
            if !audio || !reachable(&usages) {
                return Err(UsbFailure::Refused);
            }
            info.open_device(api).map_err(failed)
        })?;
        *self.device() = Some(opened);
        Ok(())
    }

    // hidapi takes the report ID in the first byte, 0 for none, as the host hands it.
    fn send(&self, report: Vec<u8>) -> Result<(), UsbFailure> {
        let open = self.device();
        let sent = open.as_ref().ok_or(UsbFailure::NotFound)?.write(&report).map_err(failed)?;
        // Windows pads a short report to the device's length and counts the padding.
        if sent >= report.len() { Ok(()) } else { Err(UsbFailure::Failed { detail: format!("{sent} of {} bytes went", report.len()) }) }
    }

    fn receive(&self, timeout_ms: u32) -> Result<Vec<u8>, UsbFailure> {
        let open = self.device();
        let mut report = vec![0; MOST_BYTES];
        let n = open.as_ref().ok_or(UsbFailure::NotFound)?.read_timeout(&mut report, timeout_ms.min(i32::MAX as u32) as i32).map_err(failed)?;
        if n == 0 {
            return Err(UsbFailure::Timeout);
        }
        report.truncate(n);
        Ok(report)
    }

    fn get_report(&self, feature: bool, id: u8, size: u16) -> Result<Vec<u8>, UsbFailure> {
        let open = self.device();
        let device = open.as_ref().ok_or(UsbFailure::NotFound)?;
        let mut report = vec![0; usize::from(size)];
        *report.first_mut().ok_or(UsbFailure::Refused)? = id;
        let n = if feature {
            device.get_feature_report(&mut report).map_err(failed)?
        } else {
            #[cfg(not(target_os = "windows"))]
            {
                device.get_input_report(&mut report).map_err(failed)?
            }
            #[cfg(target_os = "windows")]
            return Err(UsbFailure::Unsupported);
        };
        report.truncate(n);
        Ok(report)
    }

    fn let_go(&self) {
        self.device().take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboards_mice_and_security_keys_are_out_of_reach() {
        // A DAC's volume buttons (consumer control) beside its vendor's own page.
        assert!(reachable(&[(0x0c, 0x01), (0xff00, 0x01)]));
        for other in [(0x01, 0x06), (0x01, 0x02), (0x01, 0x07), (0x07, 0x00), (0xf1d0, 0x01)] {
            assert!(!reachable(&[(0xff00, 0x01), other]), "{other:x?}");
        }
    }
}
