//! Pairing and profile sync for the iPod (nori-sync's `Syncing`), over nori-http's WebSockets and the
//! app's settings (`crate::app`). The iPod is reached as a phone is: while open or playing, its
//! keep-alive riding on the engine's wakes in the background. What sync tells the app comes as
//! `REPORT_SYNC`.

use std::ffi::c_char;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use nori_core::settings_store::Settings;
use nori_core::sync::{ActiveProfile, Came, Here, Nearby, NearbyAnnouncement, NearbyTxt, PairingView, ProfilesSynced, Reach, SyncClient, SyncEvent, SyncState, Syncing};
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
/// The notice Your devices owes after the update that left octo-fiesta's relay: `index` 1 devices pair
/// by code, 2 that and the server's relay can go (`nori_ios_moved_notice`).
pub const SYNC_MOVED: i32 = 3;

struct Told {
    data: PathBuf,
}

impl SyncClient for Told {
    fn here(&self) -> Here {
        nori_core::providers::Kinds::builtin().sync_here()
    }

    fn profiles(&self, synced: ProfilesSynced) {
        nori_host::sync::profiles_synced(&self.data, &synced);
        report(REPORT_SYNC, SYNC_PROFILES, (synced.active != ActiveProfile::Same) as i32, "");
    }

    fn event(&self, event: SyncEvent) {
        let said = match &event {
            SyncEvent::NewDevice { name } => json!({ "kind": "NewDevice", "name": name }),
            SyncEvent::DeviceLeft { name } => json!({ "kind": "DeviceLeft", "name": name }),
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
    let sync = Syncing::native(settings.clone(), sockets.clone(), Arc::new(Told { data: dir.into() }), Reach::Phone);
    sockets.tell(&sync);
    sync.nearby_with(Arc::new(Bonjour));
    let _ = SETTINGS.set(settings);
    let _ = SYNC.set(sync);
    Ok(())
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

/// The app came into sight or left it.
pub(crate) fn shown(on: bool) {
    if let Some(s) = SYNC.get() {
        s.foreground(on);
    }
}

/// Music started or stopped.
pub(crate) fn playing(on: bool) {
    if let Some(s) = SYNC.get() {
        s.playing(on);
    }
}

/// Whether this iPod is in a group.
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
    let devices: Vec<_> = sync.devices().iter().map(|d| json!({ "name": d.name, "online": d.online, "lastMs": d.last_ms })).collect();
    let nearby: Vec<_> = sync.nearby().iter().map(|d| json!({ "name": d.name, "link": d.link })).collect();
    let prefs = SETTINGS.get().and_then(|s| s.current()).unwrap_or_default();
    let paired = paired();
    let opens = format!("{:?}", nori_core::sync::pair_side(sync.pairing(), paired, prefs.servers.len() as u32));
    let offers: Vec<_> = sync.offers().iter().map(|o| json!({ "a": o.a, "b": o.b })).collect();
    let synced: Vec<String> = prefs.servers.iter().map(|p| p.id.clone()).filter(|id| sync.synced(id.clone())).collect();
    let mut v = json!({
        "state": state, "refused": refused, "retryMs": retry_ms, "devices": devices, "nearby": nearby, "paired": paired, "on": prefs.sync,
        "server": prefs.sync_server.unwrap_or_default(), "opens": opens, "gives": !prefs.servers.is_empty(), "keepsCopy": sync.keeps_copy(), "offers": offers, "synced": synced,
    });
    match sync.pairing() {
        PairingView::Code { link } => v["pairing"] = json!({ "code": link }),
        PairingView::Join { name, words } => v["pairing"] = json!({ "join": { "name": name, "words": words } }),
        PairingView::Waiting { name, .. } => v["pairing"] = json!({ "waiting": name }),
        PairingView::Confirm { confirmation: c } => v["pairing"] = json!({ "confirm": { "name": c.name, "profiles": c.profiles, "leaves": c.leaves, "words": c.words, "asksKeepCopy": c.asks_keep_copy } }),
        PairingView::Refused { reason: nori_core::sync::PairingRefused::Server { reason } } => v["pairing"] = json!({ "refused": "Server", "server": format!("{reason:?}") }),
        PairingView::Refused { reason } => v["pairing"] = json!({ "refused": format!("{reason:?}") }),
        other => v["pairing"] = format!("{other:?}").into(),
    }
    v.to_string()
}

/// Starts sync over the database under `data_dir`: nothing runs unless the iPod is paired with sync on.
/// `NULL` on success; otherwise an English error to free with `nori_ios_free`.
///
/// # Safety
/// `data_dir` is NUL-terminated UTF-8, or `NULL`.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_open(data_dir: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        match open(Path::new(&c_text(data_dir))) {
            Ok(()) => std::ptr::null_mut(),
            Err(e) => c(&e).into_raw(),
        }
    })
}

/// Where sync stands, as JSON: `{ state, refused, retryMs, devices: [{ name, online, lastMs }], nearby,
/// pairing, paired, on, server, opens, gives, keepsCopy, offers: [{ a, b }], synced: [id] }`; `opens` the side
/// a pairing screen opens on (`pair_side`), `gives` whether the iPod has profiles to give.
/// Free it with `nori_ios_free`; `NULL` before `nori_ios_sync_open`.
/// Asks, on a thread of its own, whether Your devices owes the notice after the update; a [`SYNC_MOVED`]
/// report says when it does, and asking counts as showing it.
#[no_mangle]
pub extern "C" fn nori_ios_moved_notice() {
    nori_core::door::door(|| {
        let Some((client, _)) = crate::session::server() else { return };
        nori_host::spawn("nori-ios-moved", move || {
            let Some(notice) = nori_core::transport::block_on(client.moved_notice()) else { return };
            client.moved_notice_seen();
            let code = match notice {
                nori_core::moved::MovedNotice::PairByCode => 1,
                nori_core::moved::MovedNotice::RelayLeft => 2,
            };
            report(REPORT_SYNC, SYNC_MOVED, code, "");
        });
    })
}

#[no_mangle]
pub extern "C" fn nori_ios_sync_state() -> *mut c_char {
    nori_core::door::door(|| {
        SYNC.get().map_or(std::ptr::null_mut(), |s| c(&state(s)).into_raw())
    })
}

/// Shows a code to pair this iPod into a group; `REPORT_SYNC` follows with it.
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
/// waiting to be paired that have a server account of this iPod's.
#[no_mangle]
pub extern "C" fn nori_ios_sync_look(on: i32) {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.pair_look(on != 0);
        }
    })
}

/// Announces a device waiting to be paired: `name` and its TXT record as a JSON object of strings;
/// `name` NULL withdraws it.
pub type PairAnnounceFn = unsafe extern "C" fn(name: *const c_char, txt: *const c_char);
/// Looks for devices waiting to be paired while `on` is 1, reporting them to
/// [`nori_ios_sync_nearby_found`] and [`nori_ios_sync_nearby_lost`].
pub type PairBrowseFn = unsafe extern "C" fn(on: i32);

/// The app's Bonjour for pairing. C callbacks carry no handle, so they live in a process-wide slot.
static PAIR_HOOKS: Mutex<Option<(PairAnnounceFn, PairBrowseFn)>> = Mutex::new(None);

fn pair_hooks() -> Option<(PairAnnounceFn, PairBrowseFn)> {
    *PAIR_HOOKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the nearby way of pairing goes. NULL clears it.
///
/// # Safety
/// Both, when set, are functions the process keeps while they stay set.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_on_nearby(announce: Option<PairAnnounceFn>, browse: Option<PairBrowseFn>) {
    nori_core::door::door(|| {
        *PAIR_HOOKS.lock().unwrap_or_else(|e| e.into_inner()) = announce.zip(browse);
    })
}

/// [`Nearby`] over the app's Bonjour.
struct Bonjour;

impl Nearby for Bonjour {
    fn announce(&self, waiting: Option<NearbyAnnouncement>) {
        let Some((announce, _)) = pair_hooks() else { return };
        match waiting {
            Some(w) => {
                let txt: serde_json::Map<String, serde_json::Value> = w.txt.into_iter().map(|t| (t.key, t.value.into())).collect();
                let (name, txt) = (c(&w.name), c(&serde_json::Value::Object(txt).to_string()));
                // SAFETY: the strings live through the call; the app copies what it keeps.
                unsafe { announce(name.as_ptr(), txt.as_ptr()) };
            }
            // SAFETY: NULL is the withdrawal the hook expects.
            None => unsafe { announce(std::ptr::null(), std::ptr::null()) },
        }
    }

    fn browse(&self, on: bool) {
        if let Some((_, browse)) = pair_hooks() {
            // SAFETY: a plain call into the app.
            unsafe { browse(i32::from(on)) };
        }
    }

    // No LAN door for pairing on the iPod: the device waiting is out of reach, and the pairing goes through the server.
    fn send(&self, service: String, _: Vec<Vec<u8>>) {
        if let Some(s) = SYNC.get() {
            s.nearby_unreachable(service);
        }
    }
}

/// Bonjour resolved `service`, a device waiting to be paired, with its TXT record as a JSON object of
/// strings.
///
/// # Safety
/// The strings are NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_nearby_found(service: *const c_char, txt: *const c_char) {
    nori_core::door::door(|| {
        let txt: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&c_text(txt)).unwrap_or_default();
        let txt = txt.into_iter().filter_map(|(key, v)| v.as_str().map(|v| NearbyTxt { key, value: v.into() })).collect();
        if let Some(s) = SYNC.get() {
            s.nearby_found(c_text(service), txt);
        }
    })
}

/// Bonjour saw a device waiting to be paired go.
///
/// # Safety
/// `service` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_nearby_lost(service: *const c_char) {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.nearby_lost(c_text(service));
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

/// Yes to joining the group whose device took this iPod's code.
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

/// Reset pairing: this iPod leaves its group for one of its own.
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

/// The sync server's address; blank for nori's own.
///
/// # Safety
/// `address` is NUL-terminated UTF-8, or NULL.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_sync_server(address: *const c_char) {
    nori_core::door::door(|| {
        let address = c_text(address).trim().to_string();
        change(|p| p.sync_server = Some(address).filter(|a| !a.is_empty()));
    })
}

/// What Reset pairing does, as JSON to free: `{ others, signedIn: [label] }`, the profiles whose sign-ins
/// the other devices hold, by name; `NULL` while not paired.
#[no_mangle]
pub extern "C" fn nori_ios_sync_reset_notice() -> *mut c_char {
    nori_core::door::door(|| {
        let Some(notice) = SYNC.get().and_then(|s| s.reset_notice()) else { return std::ptr::null_mut() };
        let servers = SETTINGS.get().and_then(|s| s.current()).unwrap_or_default().servers;
        let named: Vec<String> = notice.signed_in.iter().filter_map(|id| servers.iter().find(|p| p.id == *id)).map(|p| nori_core::settings::label(&p.name, &p.url)).collect();
        c(&json!({ "others": notice.others, "signedIn": named }).to_string()).into_raw()
    })
}

/// The sync or sync server setting changed.
#[no_mangle]
pub extern "C" fn nori_ios_sync_settings_changed() {
    nori_core::door::door(|| {
        if let Some(s) = SYNC.get() {
            s.settings_changed();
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
        assert_eq!(kept, want, "the database");
    }
}
