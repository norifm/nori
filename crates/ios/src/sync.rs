//! Pairing and profile sync for the iPhone (nori-sync's `Syncing`), over nori-http's WebSockets and the
//! app's settings (`crate::app`). The iPhone is reached as Android is: while open or playing, its
//! keep-alive riding on the engine's wakes in the background. What sync tells the app comes as
//! `REPORT_SYNC`.

use std::ffi::c_char;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use nori_core::settings_store::Settings;
use nori_core::sync::{ActiveProfile, Came, Here, Nearby, NearbyAnnouncement, NearbyService, NearbyTxt, PairingView, ProfilesSynced, Reach, SyncClient, SyncEvent, SyncState, Syncing};
use serde_json::json;

use crate::session::{c, c_text, report, REPORT_SYNC};

/// The process's sync and the settings it runs over: a C entry point has nothing to carry them.
static SYNC: OnceLock<Arc<Syncing>> = OnceLock::new();
static SETTINGS: OnceLock<Arc<Settings>> = OnceLock::new();

/// [`REPORT_SYNC`]'s flag: the state or the pairing changed (`text` is `nori_ios_sync_state`'s JSON).
pub const SYNC_CHANGED: i32 = 0;
/// Sync changed the saved profiles: `index` 1 when the profile in use changed or another took its place
/// (`nori_ios_reopen` opens it), 0 otherwise.
pub const SYNC_PROFILES: i32 = 1;
/// Something happened in the group, to word: `text` is `{ kind, name?, refused? }`, `kind` the
/// `SyncEvent` by name.
pub const SYNC_EVENT: i32 = 2;

struct Told {
    settings: Arc<Settings>,
    data: PathBuf,
}

impl SyncClient for Told {
    fn here(&self) -> Here {
        crate::kinds().sync_here(nori_core::remote::wire::DeviceKind::Phone)
    }

    fn profiles(&self, synced: ProfilesSynced) {
        nori_host::sync::profiles_synced(&self.data, &self.settings, &synced);
        report(REPORT_SYNC, SYNC_PROFILES, (synced.active != ActiveProfile::Same) as i32, "");
    }

    fn event(&self, event: SyncEvent) {
        let said = match &event {
            SyncEvent::NewDevice { name } => json!({ "kind": "NewDevice", "name": name }),
            SyncEvent::DeviceLeft { name } => json!({ "kind": "DeviceLeft", "name": name }),
            SyncEvent::Unpaired { name } => json!({ "kind": "Unpaired", "name": name }),
            SyncEvent::UpdateThis => json!({ "kind": "UpdateThis" }),
            SyncEvent::UpdateOther { name } => json!({ "kind": "UpdateOther", "name": name }),
            SyncEvent::Refused { reason } => json!({ "kind": "Refused", "refused": format!("{reason:?}") }),
            SyncEvent::Conflict { id, profile, kept, other } => json!({ "kind": "Conflict", "id": id, "profile": profile, "kept": kept, "other": other }),
            SyncEvent::RemovedWhileChanged { id, profile, removed, changed } => json!({ "kind": "RemovedWhileChanged", "id": id, "profile": profile, "removed": removed, "changed": changed }),
            SyncEvent::CertificateDropped { profile } => json!({ "kind": "CertificateDropped", "profile": profile }),
            SyncEvent::CopyTooLarge => json!({ "kind": "CopyTooLarge" }),
        };
        report(REPORT_SYNC, SYNC_EVENT, 0, &said.to_string());
    }

    fn changed(&self) {
        if let Some(s) = SYNC.get() {
            report(REPORT_SYNC, SYNC_CHANGED, 0, &state(s));
        }
    }
}

/// Sync over the database under `dir`, made once.
fn open(dir: &Path) -> Result<(), String> {
    let settings = crate::app::app(dir)?.settings.clone();
    let sockets = nori_http::WebSockets::new();
    let sync = Syncing::native(settings.clone(), sockets.clone(), Arc::new(Told { settings: settings.clone(), data: dir.into() }), Reach::Phone);
    sockets.tell(&sync);
    sync.nearby_with(Arc::new(Bonjour));
    let _ = SETTINGS.set(settings);
    install(&SYNC, sync);
    Ok(())
}

/// The scene may already be active by the time the startup worker gets here.
/// Publish first so subsequent scene changes also reach this phone.
fn install(slot: &OnceLock<Arc<Syncing>>, sync: Arc<Syncing>) {
    if slot.set(sync.clone()).is_ok() {
        follow_scene(&sync);
    }
}

/// The process's sync, once made: a session's remote control reaches my devices through it.
pub(crate) fn syncing() -> Option<Arc<Syncing>> {
    SYNC.get().cloned()
}

/// The engine of the session opened now carries sync's keep-alive on its wakes.
pub(crate) fn ride(engine: &nori_engine::Engine) {
    if let Some(s) = SYNC.get().cloned() {
        engine.on_wake(Some(Box::new(move || s.woke())));
    }
}

/// Apply the latest scene even if it changed while sync was opening or reporting back.
pub(crate) fn shown() {
    if let Some(sync) = SYNC.get() {
        follow_scene(sync);
    }
}

fn follow_scene(sync: &Syncing) {
    loop {
        let visible = crate::session::in_foreground();
        sync.foreground(visible);
        if crate::session::in_foreground() == visible {
            return;
        }
    }
}

/// A network came up.
pub(crate) fn network_back() {
    if let Some(s) = SYNC.get() {
        s.network_back();
    }
}

/// Music started or stopped.
pub(crate) fn playing(on: bool) {
    if let Some(s) = SYNC.get() {
        s.playing(on);
    }
}

/// The plugins the synced profiles play from that are not here.
pub(crate) fn needed_plugins() -> Vec<nori_core::sync::NeededPlugin> {
    SYNC.get().map(|s| s.needed_plugins()).unwrap_or_default()
}

/// The app's settings, once [`nori_ios_sync_open`] has them; with no profile open too.
pub(crate) fn settings() -> Option<Arc<Settings>> {
    SETTINGS.get().cloned()
}

/// Whether this iPhone is in a group.
pub(crate) fn paired() -> bool {
    SETTINGS.get().is_some_and(|s| nori_core::sync::paired(s))
}

fn state(sync: &Syncing) -> String {
    let (state, refused, retry_ms) = match sync.state() {
        SyncState::Offline { retry_ms } => ("Offline".to_string(), None, Some(retry_ms)),
        SyncState::Refused { refused, retry_ms } => ("Refused".into(), Some(format!("{refused:?}")), Some(retry_ms)),
        SyncState::Stopped { refused } => ("Stopped".into(), Some(format!("{refused:?}")), None),
        other => (format!("{other:?}"), None, None),
    };
    let me = crate::remote::me();
    let this = sync.this_device().map(|d| json!({ "device": d.device, "ownName": d.own_name, "chosenName": d.chosen_name }));
    let devices: Vec<_> = nori_core::remote::group_devices(sync.devices(), me.clone(), crate::remote::kind_words()).iter().map(|d| json!({ "device": d.device, "name": d.name, "ownName": d.own_name, "chosenName": d.chosen_name, "kind": d.kind as u8, "online": d.online, "lastMs": d.last_ms })).collect();
    let nearby: Vec<_> = sync.nearby().iter().map(|d| json!({ "name": d.name, "kind": d.kind as u8, "link": d.link })).collect();
    let jams: Vec<_> = sync.nearby_jams().iter().map(|j| json!({ "host": j.host, "link": j.link })).collect();
    let prefs = SETTINGS.get().and_then(|s| s.current()).unwrap_or_default();
    let paired = paired();
    let server = sync.server_in_use();
    let opens = format!("{:?}", nori_core::sync::pair_side(sync.pairing(), paired, prefs.servers.len() as u32));
    let offers: Vec<_> = sync.offers().iter().map(|o| json!({ "a": o.a, "b": o.b })).collect();
    let synced: Vec<String> = prefs.servers.iter().map(|p| p.id.clone()).filter(|id| sync.synced(id.clone())).collect();
    let mut v = json!({
        "state": state, "refused": refused, "retryMs": retry_ms, "name": me.name, "me": this, "devices": devices, "nearby": nearby, "nearbyJams": jams, "paired": paired, "on": prefs.sync,
        "ownServer": server.own, "serverFixed": server.fixed, "authKey": sync.auth_key(), "opens": opens, "keepsCopy": sync.keeps_copy(), "offers": offers, "synced": synced,
        "needed": sync.needed_plugins().iter().map(|p| json!({ "id": p.id, "file": p.repo.is_none() })).collect::<Vec<_>>(),
    });
    match sync.pairing() {
        PairingView::Code { link, short } => v["pairing"] = json!({ "code": link, "short": short }),
        PairingView::Merge { name, words, .. } => v["pairing"] = json!({ "join": { "name": name, "words": words, "merge": true } }),
        PairingView::Join { name, words } => v["pairing"] = json!({ "join": { "name": name, "words": words } }),
        PairingView::Merging { .. } => v["pairing"] = "Merging".into(),
        PairingView::Waiting { name, .. } => v["pairing"] = json!({ "waiting": name }),
        PairingView::Confirm { confirmation: c } => v["pairing"] = json!({ "confirm": { "name": c.name, "profiles": c.profiles, "leaves": c.leaves, "words": c.words, "asksKeepCopy": c.asks_keep_copy } }),
        PairingView::Refused { reason: nori_core::sync::PairingRefused::Server { reason } } => v["pairing"] = json!({ "refused": "Server", "server": format!("{reason:?}") }),
        PairingView::Refused { reason: nori_core::sync::PairingRefused::MissingKey { name } } => v["pairing"] = json!({ "refused": "MissingKey", "missingDevice": name }),
        // The sync server a typed code was looked for on.
        PairingView::Refused { reason: nori_core::sync::PairingRefused::NoDevice { server } } => v["pairing"] = json!({ "refused": "NoDevice", "syncServer": server }),
        PairingView::Refused { reason } => v["pairing"] = json!({ "refused": format!("{reason:?}") }),
        other => v["pairing"] = format!("{other:?}").into(),
    }
    v.to_string()
}

/// Starts sync over the database under `data_dir`, as the app starts: nothing runs unless the iPhone is
/// paired with sync on. A visitor's profile left from the last run goes.
/// `NULL` on success; otherwise an English error to free with `nori_ios_free`.
///
/// # Safety
/// `data_dir` is NUL-terminated UTF-8, or `NULL`.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_open(data_dir: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let data = c_text(data_dir);
        match open(Path::new(&data)) {
            Ok(()) => {
                if let Some(settings) = SETTINGS.get() {
                    if let Some(visitor) = nori_core::share::visit_over(settings) {
                        nori_host::forget_profile_later(Path::new(&data), visitor, settings.clone());
                    }
                }
                std::ptr::null_mut()
            }
            Err(e) => c(&e).into_raw(),
        }
    })
}

/// Whether to ask the user, once after the update that made devices pair, to pair this iPhone; 0 when not.
#[no_mangle]
pub extern "C" fn nori_ios_moved_notice() -> i32 {
    nori_core::door::door(|| SETTINGS.get().is_some_and(|s| s.moved_notice_due() && !paired()) as i32)
}

/// The user answered that.
#[no_mangle]
pub extern "C" fn nori_ios_moved_seen() {
    nori_core::door::door(|| {
        if let Some(settings) = SETTINGS.get() {
            settings.moved_notice_seen();
            settings.writer.flush();
        }
    })
}

/// Where sync stands, as JSON: `{ state, refused, retryMs, name, me: { device, ownName, chosenName }, devices: [{ device, name,
/// ownName, chosenName, kind, online, lastMs }], nearby,
/// pairing, paired, on, ownServer, serverFixed, authKey, opens, gives, keepsCopy, offers: [{ a, b }], synced: [id] }`; `opens` the side
/// a pairing screen opens on (`pair_side`), `me` this iPhone in its group (null while not paired), `gives` whether the iPhone has profiles to give.
/// Free it with `nori_ios_free`; `NULL` before `nori_ios_sync_open`.
#[no_mangle]
pub extern "C" fn nori_ios_sync_state() -> *mut c_char {
    nori_core::door::door(|| {
        SYNC.get().map_or(std::ptr::null_mut(), |s| c(&state(s)).into_raw())
    })
}

/// Shows a code to pair this iPhone into a group; `REPORT_SYNC` follows with it.
#[no_mangle]
pub extern "C" fn nori_ios_sync_code() {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.pair_show(crate::session::DEVICE_NAME.into());
        }
    })
}

/// Takes another device's pasted code. `NULL` when it reads; otherwise why not, to free with
/// `nori_ios_free`.
///
/// # Safety
/// `link` is NUL-terminated UTF-8, or `NULL`.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_take(link: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let Some(s) = SYNC.get() else { return c("sync is not open").into_raw() };
        match s.pair_take(c_text(link), Came::Link, crate::session::DEVICE_NAME.into()) {
            None => std::ptr::null_mut(),
            Some(r) => c(&format!("{r:?}")).into_raw(),
        }
    })
}

/// Takes the code of a device the pairing screen lists as nearby; the words are compared on both screens.
///
/// # Safety
/// `link` is NUL-terminated UTF-8, or `NULL`.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_take_nearby(link: *const c_char) {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.pair_take(c_text(link), Came::Nearby, crate::session::DEVICE_NAME.into());
        }
    })
}

/// The pairing screen opened (`on` 1) or closed: while open, `nearby` in the state lists the devices
/// waiting to be paired that have a server account of this iPhone's.
#[no_mangle]
pub extern "C" fn nori_ios_sync_look(on: i32) {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.pair_look(on != 0);
        }
    })
}

/// The devices sheet or Join a Jam opened (`on` 1) or closed: while either is open, `nearbyJams` in the
/// state lists the jams shown to people nearby beside the group's own. Join a Jam opens over the sheet.
#[no_mangle]
pub extern "C" fn nori_ios_sync_jam_look(on: i32) {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            static OPEN: std::sync::Mutex<u32> = std::sync::Mutex::new(0);
            // Held while it is told, so an opening and a closing at once end as the count does.
            let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
            *open = if on != 0 { *open + 1 } else { open.saturating_sub(1) };
            s.jam_look(*open > 0);
        }
    })
}

/// The Bonjour service a C call names: 0 a device waiting to be paired, 1 a jam shown nearby.
fn service_of(code: i32) -> Option<NearbyService> {
    match code {
        0 => Some(NearbyService::Pairing),
        1 => Some(NearbyService::Jam),
        _ => None,
    }
}

fn service_code(service: NearbyService) -> i32 {
    match service {
        NearbyService::Pairing => 0,
        NearbyService::Jam => 1,
    }
}

/// Announces `service` ([`service_of`]): `name`, `port` and its TXT record as a JSON object of strings;
/// `name` NULL withdraws it.
pub type NearbyAnnounceFn = unsafe extern "C" fn(service: i32, name: *const c_char, port: u16, txt: *const c_char);
/// Looks for `service`s while `on` is 1, reporting them to [`nori_ios_sync_nearby_found`] and
/// [`nori_ios_sync_nearby_lost`].
pub type NearbyBrowseFn = unsafe extern "C" fn(service: i32, on: i32);

/// The app's Bonjour for pairing and jams. C callbacks carry no handle, so they live in a process-wide
/// slot.
static NEARBY_HOOKS: Mutex<Option<(NearbyAnnounceFn, NearbyBrowseFn)>> = Mutex::new(None);

fn nearby_hooks() -> Option<(NearbyAnnounceFn, NearbyBrowseFn)> {
    *NEARBY_HOOKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the nearby way of pairing and nearby jams go. NULL clears it.
///
/// # Safety
/// Both, when set, are functions the process keeps while they stay set.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_on_nearby(announce: Option<NearbyAnnounceFn>, browse: Option<NearbyBrowseFn>) {
    nori_core::door::door(|| {
        *NEARBY_HOOKS.lock().unwrap_or_else(|e| e.into_inner()) = announce.zip(browse);
    })
}

/// [`Nearby`] over the app's Bonjour.
struct Bonjour;

impl Nearby for Bonjour {
    fn announce(&self, service: NearbyService, what: Option<NearbyAnnouncement>) {
        let Some((announce, _)) = nearby_hooks() else { return };
        let code = service_code(service);
        match what {
            Some(w) => {
                let txt: serde_json::Map<String, serde_json::Value> = w.txt.into_iter().map(|t| (t.key, t.value.into())).collect();
                let (name, txt) = (c(&w.name), c(&serde_json::Value::Object(txt).to_string()));
                // SAFETY: the strings live through the call; the app copies what it keeps.
                unsafe { announce(code, name.as_ptr(), w.port, txt.as_ptr()) };
            }
            // SAFETY: NULL is the withdrawal the hook expects.
            None => unsafe { announce(code, std::ptr::null(), 0, std::ptr::null()) },
        }
    }

    fn browse(&self, service: NearbyService, on: bool) {
        if let Some((_, browse)) = nearby_hooks() {
            // SAFETY: a plain call into the app.
            unsafe { browse(service_code(service), i32::from(on)) };
        }
    }
}

/// Bonjour resolved `name`, a `service` ([`service_of`]), at `hosts` (a JSON array of IPv4 addresses)
/// and `port`, with its TXT record as a JSON object of strings.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_nearby_found(service: i32, name: *const c_char, hosts: *const c_char, port: u16, txt: *const c_char) {
    nori_core::door::door(|| {
        let txt: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&c_text(txt)).unwrap_or_default();
        let txt = txt.into_iter().filter_map(|(key, v)| v.as_str().map(|v| NearbyTxt { key, value: v.into() })).collect();
        let hosts: Vec<String> = serde_json::from_str(&c_text(hosts)).unwrap_or_default();
        if let (Some(s), Some(service)) = (SYNC.get(), service_of(service)) {
            s.nearby_found(service, c_text(name), txt, hosts, port);
        }
    })
}

/// Bonjour saw `name`, a `service` ([`service_of`]), go.
///
/// # Safety
/// `name` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_nearby_lost(service: i32, name: *const c_char) {
    nori_core::door::door(|| {
        if let (Some(s), Some(service)) = (SYNC.get(), service_of(service)) {
            s.nearby_lost(service, c_text(name));
        }
    })
}

/// Takes the side of synced profile `id` that a conflict or a removal set aside.
///
/// # Safety
/// `id` is NUL-terminated UTF-8, or `NULL`.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_use_other(id: *const c_char) {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.use_other(c_text(id));
        }
    })
}

/// Approves the displayed group merge on this device.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_merge_groups(words: *const c_char) {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.pair_merge(c_text(words));
        }
    })
}

/// Yes to joining the group whose device took this iPhone's code.
#[no_mangle]
pub extern "C" fn nori_ios_sync_join() {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.pair_join();
        }
    })
}

/// Confirms the pairing asked; `keep` 1 keeps a copy on the server at a group's first pairing.
#[no_mangle]
pub extern "C" fn nori_ios_sync_confirm(keep: i32) {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.pair_confirm(keep != 0);
        }
    })
}

#[no_mangle]
pub extern "C" fn nori_ios_sync_cancel() {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.pair_cancel();
        }
    })
}

/// # Safety
/// `id` is NUL-terminated UTF-8, or `NULL`.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_remove_device(id: *const c_char) -> i32 {
    nori_core::door::door(|| i32::from(SYNC.get().is_some_and(|s| s.remove_device(c_text(id)))))
}

/// Calls device `id` of the group, this iPhone too, `name` on every device; blank, by its own name again.
/// 0 when it is not in the group.
///
/// # Safety
/// Both are NUL-terminated UTF-8, or `NULL`.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_rename_device(id: *const c_char, name: *const c_char) -> i32 {
    nori_core::door::door(|| i32::from(SYNC.get().is_some_and(|s| s.rename_device(c_text(id), c_text(name)))))
}

/// Reset pairing: this iPhone leaves its group for one of its own.
#[no_mangle]
pub extern "C" fn nori_ios_sync_reset() {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.reset();
        }
    })
}

/// Turns the group's kept copy on (1) or off.
#[no_mangle]
pub extern "C" fn nori_ios_sync_keep_copy(on: i32) {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.keep_copy(on != 0);
        }
    })
}

/// Makes saved profiles `a` and `b` one on every device (the core keeps the one in use).
///
/// # Safety
/// Both are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_merge(a: *const c_char, b: *const c_char) {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.merge(nori_core::sync::MergeOffer { a: c_text(a), b: c_text(b) });
        }
    })
}

/// Saved profiles `a` and `b` are not one: they are offered for merging no more.
///
/// # Safety
/// Both are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_keep_apart(a: *const c_char, b: *const c_char) {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.keep_apart(c_text(a), c_text(b));
        }
    })
}

/// Sync this profile turned off for saved profile `id`; with `elsewhere`, the other devices remove it too.
pub(crate) fn sync_off(id: &str, elsewhere: bool) {
    if let Some(s) = SYNC.get() {
        s.sync_off(id.to_string(), elsewhere);
    }
}

/// Whether saving `edited` gives a synced profile an address the other devices do not have, so the app asks
/// who uses it.
pub(crate) fn asks_address(edited: nori_core::settings::SavedServer) -> bool {
    SYNC.get().is_some_and(|s| s.asks_address(edited))
}

/// Sync's settings changed by `edit`, kept at once, and sync told.
fn change(edit: impl FnOnce(&mut nori_core::settings::StoredPrefs)) {
    let Some(settings) = SETTINGS.get() else { return };
    settings.change(|p| {
        let mut p = p.clone();
        edit(&mut p);
        p
    });
    settings.writer.flush();
    if let Some(s) = SYNC.get() {
        s.settings_changed();
    }
}

/// Use a sync server on (1) or off: off, nothing connects.
#[no_mangle]
pub extern "C" fn nori_ios_sync_on(on: i32) {
    nori_core::door::door(|| {
        change(|p| p.sync = on != 0);
    })
}

/// The sync server's address, as typed; blank for nori's. Zero when it is no address, and then nothing changed.
///
/// # Safety
/// `address` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_server(address: *const c_char) -> i32 {
    nori_core::door::door(|| {
        let address = c_text(address);
        let used = SYNC.get().is_some_and(|s| s.use_server(address));
        SETTINGS.get().iter().for_each(|s| s.writer.flush());
        used as i32
    })
}

/// The auth key of the sync server the settings name, as typed; blank forgets it. Zero when it is no whole key,
/// and then nothing changed.
///
/// # Safety
/// `key` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_auth_key(key: *const c_char) -> i32 {
    nori_core::door::door(|| {
        let key = c_text(key);
        SYNC.get().is_some_and(|s| s.set_auth_key(key, crate::session::DEVICE_NAME.into())) as i32
    })
}

/// The name of the device that unpaired this iPhone, to free; `NULL` once the notice is closed
/// ([`nori_ios_sync_unpaired_seen`]) or the iPhone paired again.
#[no_mangle]
pub extern "C" fn nori_ios_sync_unpaired_by() -> *mut c_char {
    nori_core::door::door(|| match SYNC.get().and_then(|s| s.unpaired_by()) {
        Some(name) => c(&name).into_raw(),
        None => std::ptr::null_mut(),
    })
}

/// The user closed the notice that another device unpaired this iPhone.
#[no_mangle]
pub extern "C" fn nori_ios_sync_unpaired_seen() {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.unpaired_seen();
        }
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;

    use nori_core::settings::SavedServer;
    use nori_engine::WavOutput;

    fn profile(id: &str) -> SavedServer {
        SavedServer { id: id.into(), url: format!("http://127.0.0.1:9/{id}"), user: "u".into(), ..SavedServer::default() }
    }

    #[test]
    fn sync_opening_after_the_scene_follows_its_visibility() {
        use super::{Reach, Settings, SyncState, Syncing, Told};
        use nori_sync::hub::{grouped, Hub, HubSockets};
        use std::sync::{Arc, OnceLock};

        let _one = crate::pages::ABI_IN_USE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = nori_testdir::TempDir::new("ios-sync-launch");
        let peer_dir = nori_testdir::TempDir::new("ios-sync-peer");
        let tasks = Arc::new(nori_tasks::Native::simulated("ios-sync-launch", 1_000_000).unwrap());
        let hub = Hub::on(tasks.clone());
        let [phone, peer] = [&dir, &peer_dir].map(|dir| {
            let settings = Settings::new();
            let mut prefs = settings.open(&nori_host::db_path(dir.path())).unwrap();
            prefs.sync = true;
            settings.put(prefs);
            settings
        });
        for sync in grouped(&hub, &tasks, &[&phone, &peer]) {
            sync.shutdown();
        }
        phone.writer.flush();

        // The scene reports its state before the startup worker installs sync.
        let launch = || {
            let sockets = HubSockets::new(&hub, Some(tasks.clone()));
            let told = Arc::new(Told { settings: phone.clone(), data: dir.path().into() });
            let runs = tasks.clone();
            let sync = Syncing::new(phone.clone(), sockets.clone(), told, Reach::Phone, Box::new(move || runs.clone()));
            sockets.tell(&sync);
            let slot = OnceLock::new();
            super::install(&slot, sync);
            tasks.settle();
            slot.into_inner().unwrap()
        };
        crate::session::nori_ios_background();
        let hidden = launch();
        assert_eq!(hidden.state(), SyncState::Resting);
        hidden.shutdown();
        crate::session::nori_ios_foreground();
        let visible = launch();
        assert_eq!(visible.state(), SyncState::Connected);
        visible.shutdown();
    }

    /// Another device removing a profile, then the open session renaming the one it plays: both stay.
    #[test]
    fn a_change_sync_makes_survives_the_sessions_next_write() {
        let _one = crate::pages::ABI_IN_USE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = nori_testdir::TempDir::new("ios-sync-settings");
        let saved = nori_core::settings_store::Settings::new();
        let prefs = saved.open(&nori_host::db_path(dir.path())).unwrap();
        saved.put(nori_core::settings::StoredPrefs { servers: vec![profile("test"), profile("other")], active_server_id: "test".into(), ..prefs });
        saved.writer.flush();
        drop(saved);
        let data = CString::new(dir.path().to_str().unwrap()).unwrap();
        assert!(unsafe { super::nori_ios_sync_open(data.as_ptr()) }.is_null());
        crate::session::start(dir.path(), profile("test"), Box::new(WavOutput::new(dir.path().join("heard.wav"), 2.0)), true, None).unwrap();

        super::change(|p| p.servers.retain(|s| s.id != "other"));
        let (id, name) = (CString::new("test").unwrap(), CString::new("Home").unwrap());
        unsafe { crate::account::nori_ios_rename_server(data.as_ptr(), id.as_ptr(), name.as_ptr()) };

        let names = |p: nori_core::settings::StoredPrefs| p.servers.into_iter().map(|s| (s.id, s.name)).collect::<Vec<_>>();
        let session = crate::session::with_session(|s| s.core.session.settings.current().unwrap()).unwrap();
        crate::session::close();
        let kept = crate::account::servers(dir.path()).unwrap();
        let kept: Vec<(String, String)> = kept.iter().map(|s| (s["id"].as_str().unwrap().into(), s["name"].as_str().unwrap().into())).collect();
        let want = vec![("test".to_string(), "Home".to_string())];
        assert_eq!(names(session), want, "the session's settings");
        assert_eq!(kept, want, "the profile list");
        // The list uses the same cached settings as the session. Read the database independently.
        let reopened = nori_core::settings_store::Settings::new().open(&nori_host::db_path(dir.path())).unwrap();
        assert_eq!(names(reopened), want, "the database");
    }
}
