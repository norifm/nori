//! Remote control on the iPhone: Bonjour through the app (`NetService`, `iphone/App/Core/Bonjour.swift`) for
//! the account's nearby devices, and the list of devices the music can move to.

use std::ffi::{c_char, CString};
use std::sync::{Arc, Mutex};

use nori_core::remote::wire::Refusal;
use nori_core::remote::{Announcement, Discovery, Remote, RemoteDevice};
use nori_core::Param;
use serde_json::{json, Map, Value};

use crate::pages::owned;
use crate::session::{c_text, with_session};

/// Announces this device's door: `name`, `port` and its TXT record as a JSON object of strings; `name`
/// NULL withdraws it.
pub type AnnounceFn = unsafe extern "C" fn(name: *const c_char, port: u16, txt: *const c_char);
/// Looks for other doors while `on` is 1, reporting them to [`nori_ios_lan_found`] and [`nori_ios_lan_lost`].
pub type BrowseFn = unsafe extern "C" fn(on: i32);

/// The app's Bonjour. C callbacks carry no handle, so they live in a process-wide slot.
static HOOKS: Mutex<Option<(AnnounceFn, BrowseFn)>> = Mutex::new(None);

fn hooks() -> Option<(AnnounceFn, BrowseFn)> {
    *HOOKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the remote's mDNS goes. NULL clears it.
///
/// # Safety
/// Both, when set, are functions the process keeps while they stay set.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_on_bonjour(announce: Option<AnnounceFn>, browse: Option<BrowseFn>) {
    nori_core::door::door(|| {
        *HOOKS.lock().unwrap_or_else(|e| e.into_inner()) = announce.zip(browse);
    })
}

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', " ")).unwrap_or_default()
}

/// [`Discovery`] over the app's Bonjour.
pub(crate) struct Bonjour;

impl Discovery for Bonjour {
    fn announce(&self, door: Option<Announcement>) {
        let Some((announce, _)) = hooks() else { return };
        match door {
            Some(d) => {
                let txt: Map<String, Value> = d.txt.into_iter().map(|p| (p.key, Value::String(p.value))).collect();
                let (name, txt) = (c(&d.name), c(&Value::Object(txt).to_string()));
                // SAFETY: the strings live through the call; the app copies what it keeps.
                unsafe { announce(name.as_ptr(), d.port, txt.as_ptr()) };
            }
            // SAFETY: NULL is the withdrawal the hook expects.
            None => unsafe { announce(std::ptr::null(), 0, std::ptr::null()) },
        }
    }

    fn browse(&self, on: bool) {
        if let Some((_, browse)) = hooks() {
            // SAFETY: a plain call into the app.
            unsafe { browse(i32::from(on)) };
        }
    }
}

fn remote() -> Option<Arc<Remote>> {
    with_session(|s| s.remote()).flatten()
}

/// A door Bonjour resolved: service `service` at `port` on each of `hosts` (a JSON array of addresses),
/// its TXT record as a JSON object of strings.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_lan_found(service: *const c_char, hosts: *const c_char, port: u16, txt: *const c_char) {
    nori_core::door::door(|| {
        let txt: Map<String, Value> = serde_json::from_str(&c_text(txt)).unwrap_or_default();
        let txt = txt.into_iter().filter_map(|(key, v)| v.as_str().map(|v| Param { key, value: v.into() })).collect();
        let hosts: Vec<String> = serde_json::from_str(&c_text(hosts)).unwrap_or_default();
        if let Some(r) = remote() {
            r.lan_found(c_text(service), hosts, port, txt);
        }
    })
}

/// A door Bonjour saw go.
///
/// # Safety
/// `service` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_lan_lost(service: *const c_char) {
    nori_core::door::door(|| {
        if let Some(r) = remote() {
            r.lan_lost(c_text(service));
        }
    })
}

/// The devices list is in sight (`on` 1): the other devices are followed meanwhile.
#[no_mangle]
pub extern "C" fn nori_ios_remote_watch(on: i32) {
    nori_core::door::door(|| {
        if let Some(r) = remote() {
            r.watch(on != 0);
        }
    })
}

/// A refusal as the app words it: 0 none, 1 the queue changed there, 2 not allowed, 3 gone, 4 too many,
/// 5 another source, 6 files on one device, 7 the jam needs a newer nori there, 8 a jam on one network stays,
/// 9 it hosts another jam.
pub(crate) fn refusal_code(r: Option<Refusal>) -> u8 {
    match r {
        None => 0,
        Some(Refusal::Stale) => 1,
        Some(Refusal::NotAllowed) => 2,
        Some(Refusal::Unknown) => 3,
        Some(Refusal::TooMany) => 4,
        Some(Refusal::OtherSource) => 5,
        Some(Refusal::DeviceFiles) => 6,
        Some(Refusal::JamNeedsUpdate) => 7,
        Some(Refusal::JamStaysHere) => 8,
        Some(Refusal::HostsAJam) => 9,
    }
}

/// What the app calls each kind of device, to tell apart devices of one name (`remote::device_names`).
static KINDS: std::sync::Mutex<Option<nori_core::remote::KindWords>> = std::sync::Mutex::new(None);

pub(crate) fn call_kinds(words: nori_core::remote::KindWords) {
    *KINDS.lock().unwrap_or_else(|e| e.into_inner()) = Some(words);
}

pub(crate) fn kind_words() -> nori_core::remote::KindWords {
    KINDS.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or(nori_core::remote::KindWords { phone: "phone".into(), desktop: "computer".into(), terminal: "terminal".into(), guest: "guest".into(), tv: "TV".into() })
}

/// This device as the others list it.
pub(crate) fn me() -> nori_core::remote::RemoteMe {
    nori_core::remote::RemoteMe { name: crate::session::DEVICE_NAME.into(), kind: nori_core::remote::wire::DeviceKind::Phone }
}

/// What other devices cast to and this one does not, as last listed ([`nori_ios_remote_devices`]).
static REACHED: std::sync::Mutex<Vec<nori_core::remote::ReachedOutput>> = std::sync::Mutex::new(Vec::new());

/// Moves the music to `reached` number `at` of the last list, through the device that casts to it.
#[no_mangle]
pub extern "C" fn nori_ios_remote_cast_on(at: i32) {
    nori_core::door::door(|| {
        let output = usize::try_from(at).ok().and_then(|at| REACHED.lock().unwrap_or_else(|e| e.into_inner()).get(at).cloned());
        if let (Some(r), Some(output)) = (remote(), output) {
            r.cast_on(output);
        }
    })
}

fn device_json(d: &RemoteDevice, name: String, active: bool) -> Value {
    let state = d.state.as_ref();
    let song = d.now.as_ref();
    json!({
        "id": d.id, "name": name, "active": active, "nearby": d.nearby, "playing": state.is_some_and(|s| s.playing),
        "title": song.map(|e| e.title.as_str()), "artist": song.map(|e| e.artist.as_str()),
        "refused": refusal_code(d.refused), "kind": d.kind as u8,
    })
}

/// What the library waits for before any of its pages can be read: 0 nothing, 1 the device with its files,
/// 2 the jam's host to let this guest in.
#[no_mangle]
pub extern "C" fn nori_ios_library_waits() -> i32 {
    nori_core::door::door(|| {
        use nori_core::providers::LibraryWait;
        with_session(|s| match s.core.library_waits() {
            None => 0,
            Some(LibraryWait::Owner) => 1,
            Some(LibraryWait::Host) => 2,
        })
        .unwrap_or(0)
    })
}

/// Where the music can play, as JSON to free; NULL while remote control is off: `{"here": this iPhone plays,
/// "devices": [{"id", "name", "kind", "active", "playing", "title", "artist", "nearby", "refused"}], "reached":
/// [{"name", "look", "via"}], "refused": why the one playing turned the last command down}`, `kind` a `DeviceKind`.
#[no_mangle]
pub extern "C" fn nori_ios_remote_devices() -> *mut c_char {
    nori_core::door::door(|| {
        with_session(|s| {
            let r = s.remote()?;
            let active = s.elsewhere().map(|e| e.mirror.id);
            let listed = r.devices();
            let names = nori_core::remote::device_names(listed.clone(), me(), kind_words());
            let devices: Vec<Value> = listed.iter().zip(names).map(|(d, name)| device_json(d, name, active.as_ref() == Some(&d.id))).collect();
            let outputs = r.outputs();
            let reached: Vec<Value> = outputs.iter().map(|o| json!({ "name": o.output.name, "look": format!("{:?}", o.output.look), "via": o.via })).collect();
            *REACHED.lock().unwrap_or_else(|e| e.into_inner()) = outputs;
            let refused = refusal_code(r.active().and_then(|m| m.refused));
            let here = matches!(s.destination(), nori_core::destination::Destination::Here { .. });
            Some(owned(&json!({ "here": here, "devices": devices, "reached": reached, "refused": refused })))
        })
        .flatten()
        .unwrap_or(std::ptr::null_mut())
    })
}

/// Moves the music to device `id`, or to this iPhone (empty or NULL).
///
/// # Safety
/// `id` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_remote_pick(id: *const c_char) {
    nori_core::door::door(|| {
        let id = c_text(id);
        if let Some(r) = remote() {
            r.pick((!id.is_empty()).then_some(id));
        }
    })
}
