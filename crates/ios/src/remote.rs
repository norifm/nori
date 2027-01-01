//! Remote control on the iPhone: Bonjour through the app (`NetService`, `iphone/App/Core/Bonjour.swift`) for
//! the account's nearby devices, and the list of devices the music can move to.

use std::ffi::c_char;
use std::sync::{Arc, Mutex};

use nori_core::remote::wire::Refusal;
use nori_core::remote::{Announcement, Discovery, Remote};
use nori_core::Param;
use serde_json::{json, Map, Value};

use crate::value::owned;
use crate::session::{c, c_text, with_session};

/// Announces this device's door: `name`, `port` and its TXT record, borrowed for the call; `name`
/// NULL withdraws it.
pub type AnnounceFn = unsafe extern "C" fn(name: *const c_char, port: u16, txt: *const serde_json::Value);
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

/// [`Discovery`] over the app's Bonjour.
pub(crate) struct Bonjour;

impl Discovery for Bonjour {
    fn announce(&self, door: Option<Announcement>) {
        let Some((announce, _)) = hooks() else { return };
        match door {
            Some(d) => {
                let txt: Map<String, Value> = d.txt.into_iter().map(|p| (p.key, Value::String(p.value))).collect();
                let (name, txt) = (c(&d.name), Value::Object(txt));
                // SAFETY: the name and TXT record live through the call.
                unsafe { announce(name.as_ptr(), d.port, &txt) };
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

/// Bonjour resolved the service at `port` on each address in `hosts`, with TXT record `txt`.
///
/// # Safety
/// The name is NUL-terminated UTF-8 or NULL. `hosts` and `txt` transfer owned input roots.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_lan_found(service: *const c_char, hosts: crate::value::Input, port: u16, txt: crate::value::Input) {
    nori_core::door::door(|| {
        let Ok(hosts) = crate::value::read::<Vec<String>>(hosts) else { return };
        let Ok(txt) = crate::value::read::<std::collections::BTreeMap<String, String>>(txt) else { return };
        let txt = txt.into_iter().map(|(key, value)| Param { key, value }).collect();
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
    KINDS.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or(nori_core::remote::KindWords { phone: "phone".into(), desktop: "computer".into(), terminal: "terminal".into(), guest: "guest".into(), tv: "TV".into(), browser: "browser".into() })
}

/// This device as the others list it, by the name chosen for it if any.
pub(crate) fn me() -> nori_core::remote::RemoteMe {
    let name = crate::sync::syncing().and_then(|s| s.this_device()).map_or_else(|| crate::session::DEVICE_NAME.into(), |d| d.name);
    nori_core::remote::RemoteMe { name, kind: nori_core::remote::wire::DeviceKind::Phone }
}

/// Discovery can change while a row fades out. Never cast by an old index.
///
/// # Safety
/// Both pointers are NUL-terminated strings for this call.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_remote_cast_on(plugin: *const c_char, id: *const c_char) {
    nori_core::door::door(|| {
        let (plugin, id) = (c_text(plugin), c_text(id));
        if let Some(r) = remote() {
            if let Some(output) = r.outputs().into_iter().find(|o| o.output.plugin == plugin && o.output.id == id) {
                r.cast_on(output);
            }
        }
    })
}

/// What the library waits for before any of its pages can be read: 0 nothing, 1 the device with its files,
/// 2 the jam's host to let this guest in,
/// 3 a profile to be added (a visitor's, who plays what a shared link carries).
#[no_mangle]
pub extern "C" fn nori_ios_library_waits() -> i32 {
    nori_core::door::door(|| {
        use nori_core::providers::LibraryWait;
        with_session(|s| match s.core.library_waits() {
            None => 0,
            Some(LibraryWait::Owner) => 1,
            Some(LibraryWait::Host) => 2,
            Some(LibraryWait::Profile) => 3,
        })
        .unwrap_or(0)
    })
}

/// One snapshot for the output sheet. Resolve indexes here so discovery cannot change a tap's target.
///
/// # Safety
/// `previous` transfers an owned input root, the keys shown before, or is NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_remote_devices(previous: crate::value::Input, expanded: i32) -> *mut Value {
    nori_core::door::door(|| {
        use nori_core::places::{places, PlaceKind, PlaceList};
        let order = crate::value::read(previous).unwrap_or_default();
        with_session(|s| {
            let remote = s.remote();
            let devices = remote.as_ref().map(|r| r.devices()).unwrap_or_default();
            let names = nori_core::remote::device_names(devices.clone(), me(), kind_words());
            let outputs = remote.as_ref().map(|r| r.outputs()).unwrap_or_default();
            let plugins = crate::phone::plugged();
            let cast = plugins.and_then(|p| p.host.cast());
            let targets = plugins.map(|p| p.host.cast_targets()).unwrap_or_default();
            let input = PlaceList {
                active: s.elsewhere().map(|e| e.mirror.id),
                linked: crate::sync::syncing().is_some_and(|s| !s.devices().is_empty()),
                devices: devices.iter().map(Into::into).collect(),
                reached: outputs.iter().map(Into::into).collect(),
                ..Default::default()
            }.outputs(cast.as_ref(), &targets);
            let result = places(s.destination(), input, order, expanded != 0);
            let rows: Vec<_> = result.rows.iter().map(|r| {
                let i = r.index as usize;
                let data = match r.kind {
                    PlaceKind::Device => {
                        let d = &devices[i];
                        json!({"id": d.id, "name": names[i], "type": d.kind as u8, "title": d.now.as_ref().map(|e| &e.title), "artist": d.now.as_ref().map(|e| &e.artist), "cover": d.now.as_ref().and_then(|e| e.cover_art.as_ref()),
                            "playing": d.state.as_ref().is_some_and(|s| s.playing), "page": d.page.map(|p| format!("{p:?}")), "refused": refusal_code(d.refused)})
                    }
                    PlaceKind::Reached => {
                        let o = &outputs[i];
                        json!({"name": o.output.name, "id": o.output.id, "plugin": o.output.plugin, "look": format!("{:?}", o.output.look), "via": o.via})
                    }
                    PlaceKind::Cast => cast.as_ref().map(|c| json!({"name": c.device, "look": format!("{:?}", c.look), "plugin": c.plugin})).unwrap_or_default(),
                    PlaceKind::Target => {
                        let t = &targets[i];
                        json!({"name": t.name, "look": format!("{:?}", t.look), "plugin": t.plugin, "id": t.id})
                    }
                    _ => Value::Null,
                };
                json!({"row": r, "data": data})
            }).collect();
            owned(json!({"rows": rows, "order": result.order, "more": result.more, "pair": result.pair}))
        }).unwrap_or(std::ptr::null_mut())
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

/// Leaves device `id`, controlled here, playing, and gives this iPhone its own queue back.
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_remote_disconnect(id: *const c_char) {
    nori_core::door::door(|| {
        let id = c_text(id);
        if let Some(r) = remote() {
            r.disconnect(id);
        }
    })
}

/// Controls device `id`, which goes on with what it plays.
///
/// # Safety
/// `id` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_remote_connect(id: *const c_char) {
    nori_core::door::door(|| {
        let id = c_text(id);
        if let Some(r) = remote() {
            r.connect(id);
        }
    })
}
