//! The web client's core, run in a Dedicated Worker. Built two ways (web/build.sh): `core.wasm`, the
//! core and its databases alone, which signs in and reads the library; and `player.wasm` (the `engine`
//! feature), which runs the session every client shares (`nori_host`) with the engine driven by the
//! worker, and takes over from the first on the first Play. Pages and playback reports cross the
//! worker as transferable MessagePack buffers.

#![cfg(all(target_arch = "wasm32", target_os = "unknown"))]

mod companions;
mod eq;
mod fetch;
mod files;
mod opfs;
mod pages;
#[cfg(feature = "engine")]
mod later;
#[cfg(feature = "engine")]
mod play;
#[cfg(feature = "engine")]
mod stream;
mod sign_in;
mod support;
mod sync;

use std::sync::Arc;

use nori_core::client::Client;
#[cfg(not(feature = "engine"))]
use nori_core::browse::ProfileRules;
use nori_core::settings::SavedServer;
use nori_core::settings_pages::{self, SettingsClient, SettingsPage};
use nori_core::settings_store::Settings;
use nori_core::transport::NetError;
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;

use fetch::Fetch;

/// Page fields are named because the web client reads them as objects.
fn packed(value: &impl serde::Serialize) -> Vec<u8> {
    nori_pack::to_vec_named(value).expect("web records serialize")
}

fn unpack<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, JsValue> {
    nori_pack::from_slice(bytes).map_err(error)
}

/// Enum values by name, for the page to word.
fn names<T: std::fmt::Debug>(items: impl IntoIterator<Item = T>) -> Vec<String> {
    items.into_iter().map(|i| format!("{i:?}")).collect()
}

/// The arrow of a list's order.
fn way_name(way: nori_core::browse::SortDirection) -> &'static str {
    use nori_core::browse::SortDirection;
    match way {
        SortDirection::Ascending => "up",
        SortDirection::Descending => "down",
        SortDirection::Shuffled => "",
    }
}

fn send_bytes(callback: &js_sys::Function, bytes: &[u8]) {
    let _ = callback.call1(&JsValue::NULL, &js_sys::Uint8Array::from(bytes));
}

fn error(e: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&e.to_string())
}

fn net_failure(e: &NetError) -> Value {
    match e {
        NetError::Transport { kind, detail } => json!({ "kind": "transport", "failureKind": format!("{kind:?}"), "detail": detail }),
        NetError::Http { status } => json!({ "kind": "http", "status": status, "detail": e.to_string() }),
        NetError::Api { code, reason } => json!({ "kind": "api", "apiCode": code, "detail": reason }),
        NetError::PlaylistReadOnly => json!({ "kind": "playlistReadOnly" }),
        NetError::PlaylistChanged => json!({ "kind": "playlistChanged" }),
        NetError::LibraryUnconfirmed => json!({ "kind": "libraryUnconfirmed" }),
        NetError::Parse { reason } => json!({ "kind": "parse", "detail": reason }),
        NetError::Db { reason } => json!({ "kind": "storage", "detail": reason }),
        NetError::LocalScan { reason } => json!({ "kind": "localScan", "detail": reason }),
    }
}

fn net_error(e: NetError) -> JsValue {
    error_value(net_failure(&e))
}

/// Saved `profile` did not open, for `why` (the core's kind: `storage`, `repairing`, `noProvider`, else
/// `other` with what was `said`). The page shows it, named, with Try Again and the other profiles.
fn unopened(profile: &SavedServer, why: nori_core::Unopened, said: impl std::fmt::Display) -> JsValue {
    let kind = match why {
        nori_core::Unopened::Storage => "storage",
        nori_core::Unopened::Repairing => "repairing",
        nori_core::Unopened::NoProvider => "noProvider",
        nori_core::Unopened::Other => "other",
    };
    error_value(json!({ "kind": kind, "detail": said.to_string(), "unopened": nori_core::settings::label(&profile.name, &profile.url) }))
}

fn error_value(value: Value) -> JsValue {
    js_sys::Uint8Array::from(packed(&value).as_slice()).into()
}

/// The databases: the app's settings and every profile's, in one file as on the other clients.
fn db() -> String {
    nori_core::db::DB_FILE.into()
}

/// A plugin here, as `plugin_offers` is told of it.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginHere {
    id: String,
    version: String,
    held: bool,
    from_file: bool,
}

/// What the welcome's page asks of it (`Nori::welcome`).
#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum WelcomeAsk {
    Read,
    Toggled { source: String },
    Continue,
    Added { source: String },
    Back,
}

/// What `plugin_found` searches of an offer.
#[derive(serde::Deserialize)]
struct PluginNamed {
    id: String,
    name: String,
    about: Option<String>,
}

/// A panic, said to the page before the module aborts (`{ panicked }`), for the crash's report: where and
/// what, as the other clients' logs say it.
fn said_panic(info: &std::panic::PanicHookInfo) {
    let what = info.payload().downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_default();
    let at = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
    let said = format!("Rust panic at {at}: {what}");
    web_sys::console::error_1(&said.as_str().into());
    let message = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&message, &"panicked".into(), &said.into());
    let post = js_sys::Reflect::get(&js_sys::global(), &"postMessage".into()).ok().and_then(|f| f.dyn_into::<js_sys::Function>().ok());
    if let Some(post) = post {
        let _ = post.call1(&js_sys::global(), &message);
    }
}

#[wasm_bindgen]
pub struct Nori {
    /// The app's queue session over its settings.
    app: Arc<nori_core::queue::Session>,
    /// Pairing and profile sync: nothing runs unless this browser is paired with sync on.
    sync: Arc<nori_core::sync::Syncing>,
    /// The databases are kept in the origin's private file system, not in memory.
    stored: bool,
    /// The search box's: what it holds and the answers it has had.
    search: Arc<nori_core::search::SearchSession>,
    /// The folder a local profile reads, as the page handed it this visit.
    files: Arc<files::WebFiles>,
    /// A folder selection made during the opening scan must check the index again after it finishes.
    /// Each profile has its own lock so a slow server cannot hold up the next profile.
    indexing: std::cell::RefCell<std::rc::Rc<futures_util::lock::Mutex<()>>>,
    /// What the page's plugins add to Home and Search.
    companions: companions::PagePlugins,
    #[cfg(not(feature = "engine"))]
    client: std::cell::RefCell<Option<Arc<Client>>>,
    #[cfg(not(feature = "engine"))]
    ruled: Arc<Ruled>,
    #[cfg(feature = "engine")]
    live: play::Live,
    /// A sign-in whose code the page is showing, until that page closes.
    checking: std::cell::RefCell<Option<futures_util::future::AbortHandle>>,
    /// The first run's welcome: where the music is picked and signed in.
    welcome: std::cell::RefCell<nori_core::providers::flow::WelcomeFlow>,
    /// The queue Home offers (`offer::Offered`).
    offered: std::cell::RefCell<nori_core::offer::Offered>,
    /// Find indexes keyed by the page's list revision.
    filters: std::cell::RefCell<std::collections::VecDeque<(u32, Arc<nori_core::pages::TextIndex>)>>,
    /// Each album grid's pages, by the grid's number; the oldest fall off.
    grids: std::cell::RefCell<std::collections::VecDeque<(u32, nori_core::paged::Paged<u32>)>>,
}

/// What this browser is called to the other devices: in a jam, under remote control and in its group.
pub(crate) fn device_name() -> String {
    let get = |of: &JsValue, key: &str| js_sys::Reflect::get(of, &key.into()).ok();
    let user_agent = get(&js_sys::global(), "navigator").and_then(|n| get(&n, "userAgent")).and_then(|a| a.as_string());
    nori_core::remote::browser_name(&user_agent.unwrap_or_default())
}

/// Whose servers refuse their login ([`nori_core::browse::ProfileRules::signed_out`]), as the page is told it.
pub(crate) fn signed_out(rules: &nori_core::browse::ProfileRules) -> Value {
    json!({ "kind": "signedOut", "profiles": rules.signed_out, "needsAccount": rules.needs_account })
}

/// Tells the page that the open profile's rules changed.
#[cfg(not(feature = "engine"))]
struct Ruled(nori_tasks::OneThread<js_sys::Function>);

#[cfg(not(feature = "engine"))]
impl nori_core::browse::RulesShown for Ruled {
    fn rules(&self, rules: ProfileRules) {
        send_bytes(&self.0.0, &packed(&signed_out(&rules)));
    }
}

/// Album grids whose pages are kept.
const KEPT_GRIDS: usize = 8;

#[wasm_bindgen]
impl Nori {
    /// Opens the databases in the origin's private file system (OPFS, through SQLite's
    /// sync-access-handle pool, which needs a Dedicated Worker); in memory where it cannot. `tell` gets
    /// the session's reports as MessagePack; `wake` schedules the engine's next turn; `hear` is given the ends of songs for the
    /// rhythm model, which answers with `end_read`, and `spell` songs for the words of their lyrics, answered with
    /// `words_placed`.
    pub async fn open(tell: js_sys::Function, wake: js_sys::Function, hear: js_sys::Function, spell: js_sys::Function) -> Result<Nori, JsValue> {
        nori_core::set_app_version(env!("CARGO_PKG_VERSION").into());
        std::panic::set_hook(Box::new(said_panic));
        let kept = sqlite_wasm_vfs::sahpool::install::<sqlite_wasm_rs::WasmOsCallback>(&Default::default(), true).await;
        if let Ok(pool) = &kept {
            // The pool holds a fixed number of files: room for a repair's new file and journal, the
            // damaged file and log set aside, beside SQLite's own.
            if let Err(e) = pool.reserve_minimum_capacity(pool.list().len() as u32 + 6).await {
                web_sys::console::warn_1(&format!("no room to repair the databases: {e}").into());
            }
        }
        if let Err(e) = &kept {
            web_sys::console::warn_1(&format!("the databases stay in memory: {e}").into());
        }
        let settings = Settings::new();
        let stored = kept.is_ok();
        match kept {
            Ok(pool) => settings.open_in(&db(), Arc::new(opfs::Opfs::new(pool))),
            Err(_) => settings.open(""),
        }
        .map_err(error)?;
        let sync = sync::syncing(settings.clone(), tell.clone());
        let companions = companions::PagePlugins::new(tell.clone());
        let app = Arc::new(nori_core::queue::Session::new(settings));
        #[cfg(not(feature = "engine"))]
        let _ = (wake, hear, spell);
        Ok(Nori {
            sync,
            #[cfg(feature = "engine")]
            live: play::Live::new(tell, wake, hear, spell),
            app,
            stored,
            search: nori_core::search::SearchSession::new(),
            files: Arc::default(),
            indexing: Default::default(),
            companions,
            #[cfg(not(feature = "engine"))]
            client: Default::default(),
            #[cfg(not(feature = "engine"))]
            ruled: Arc::new(Ruled(nori_tasks::OneThread(tell))),
            checking: Default::default(),
            welcome: Default::default(),
            offered: Default::default(),
            filters: Default::default(),
            grids: Default::default(),
        })
    }

    #[wasm_bindgen(getter)]
    pub fn stored(&self) -> bool {
        self.stored
    }

    /// Where sync stands (`sync::state`); `kinds` as for `devices`.
    pub fn sync_state(&self, kinds: &[u8]) -> Vec<u8> {
        sync::state(&self.sync, &self.app.settings, sync::kind_words(kinds))
    }

    /// `text` as a QR code (a jam's invite, a pairing code): `{ size, dark }`, `dark` a string of `1` and `0`
    /// row by row; null when too long.
    pub fn qr(&self, text: String) -> Vec<u8> {
        nori_core::remote::qr_code(text).map_or_else(|| packed(&()), |q| packed(&json!({ "size": q.size, "dark": q.dark.iter().map(|&d| if d { '1' } else { '0' }).collect::<String>() })))
    }

    /// Whether to ask the user, once after the update that made devices pair, to pair this browser.
    pub fn moved_notice(&self) -> bool {
        self.client().is_some_and(|client| client.moved_notice())
    }

    /// The user answered that notice.
    pub fn moved_notice_seen(&self) {
        self.app.settings.moved_notice_seen();
    }

    /// Use a sync server on or off: off, nothing connects.
    pub fn sync_on(&self, on: bool) {
        self.app.settings.change(|p| nori_core::settings::StoredPrefs { sync: on, ..p.clone() });
        self.sync.settings_changed();
    }

    /// Follow the web host's public address until this browser pairs or chooses its own.
    /// A blank address after a previous default means the user switched back to nori.
    pub fn sync_default(&self, address: String) {
        const HOST: &str = "web_sync_default";
        let settings = &self.app.settings;
        if nori_core::sync::paired(settings) {
            return;
        }
        let current = settings.with_prefs(|p| p.sync_server.clone()).flatten();
        let address = nori_core::current_relay(&address);
        if current.as_deref() != Some(address) && current.as_deref() == settings.app_value(HOST).as_deref().map(nori_core::current_relay) {
            self.sync_server(address.into());
            settings.keep_app_value(HOST, address.into());
        }
    }

    /// The sync server's address; blank for nori's. False when it is no address.
    pub fn sync_server(&self, address: String) -> bool {
        self.sync.use_server(address)
    }

    /// The user's own sync server and its auth key as typed: `{ address, key }`, whether each reads.
    pub fn sync_own_server(&self, address: String, key: String) -> Vec<u8> {
        let typed = self.sync.use_own_server(address, key, device_name());
        packed(&json!({ "address": typed.address, "key": typed.key }))
    }

    /// Shows a code to pair this browser into a group; `sync_state` then holds it.
    pub fn sync_code(&self) {
        self.sync.pair_show(device_name());
    }

    /// Takes another device's code, pasted; why it was refused at once, if it was.
    pub fn sync_take(&self, link: String) -> Option<String> {
        self.sync.pair_take(link, nori_core::sync::Came::Link, device_name()).map(|r| format!("{r:?}"))
    }

    /// The user confirmed the pairing `sync_state` asked about; `keep` keeps a copy at a first pairing.
    pub fn sync_confirm(&self, keep: bool) {
        self.sync.pair_confirm(keep);
    }

    pub fn sync_merge_groups(&self, words: String) {
        self.sync.pair_merge(words);
    }

    /// The user said yes to joining the group whose device took this browser's code.
    pub fn sync_join(&self) {
        self.sync.pair_join();
    }

    /// Takes the side of synced profile `id` that a conflict or a removal set aside.
    pub fn sync_use_other(&self, id: String) {
        self.sync.use_other(id);
    }

    pub fn sync_cancel(&self) {
        self.sync.pair_cancel();
    }

    pub fn sync_remove_device(&self, device: String) -> bool {
        self.sync.remove_device(device)
    }

    /// Calls `device`, this browser too, `name` on every device of the group; blank, by its own name again.
    pub fn sync_rename_device(&self, device: String, name: String) -> bool {
        self.sync.rename_device(device, name)
    }

    /// Reset pairing: this browser leaves its group for one of its own.
    pub fn sync_reset(&self) {
        self.sync.reset();
    }

    /// The user closed the notice that another device unpaired this browser (`unpairedBy`).
    pub fn sync_unpaired_seen(&self) {
        self.sync.unpaired_seen();
    }

    /// Turns the group's kept copy on or off.
    pub fn sync_keep_copy(&self, on: bool) {
        self.sync.keep_copy(on);
    }

    /// What Reset pairing does, for its confirmation: `{ others }`; null while not paired.
    pub fn sync_reset_notice(&self) -> Option<Vec<u8>> {
        let notice = self.sync.reset_notice()?;
        Some(packed(&json!({ "others": notice.others })))
    }

    /// Makes profiles `a` and `b` one on every device (the core keeps the one open).
    pub fn sync_merge(&self, a: String, b: String) {
        self.sync.merge(nori_core::sync::MergeOffer { a, b });
    }

    /// Profiles `a` and `b` are not one.
    pub fn sync_keep_apart(&self, a: String, b: String) {
        self.sync.keep_apart(a, b);
    }

    /// Whether saved profile `id` moved to `url` asks which devices are to use that address.
    pub fn sync_asks_address(&self, id: String, url: String) -> Result<bool, JsValue> {
        Ok(self.sync.asks_address(SavedServer { url, ..self.saved(&id)? }))
    }

    /// Sync this profile on or off for profile `id`; off with `elsewhere`, the other devices remove it too.
    pub fn sync_profile(&self, id: String, on: bool, elsewhere: bool) -> Result<(), JsValue> {
        if !on {
            self.sync.sync_off(id.clone(), elsewhere);
        }
        self.profile_changed(&id, |p| SavedServer { sync_off: !on, ..p })
    }

    /// What repairing the damaged databases did as they opened, as MessagePack `{ lost, saved }` (`lost`: the
    /// `UserData` names), until `repair_said`; null when nothing was repaired.
    pub fn repair(&self) -> Option<Vec<u8>> {
        self.app.settings.repair().map(|r| packed(&r))
    }

    /// The page has said what `repair` did.
    pub fn repair_said(&self) {
        self.app.settings.repair_said();
    }

    /// The kinds of profile a browser opens: a server's, and the files of a folder picked.
    fn kinds(&self) -> Arc<nori_core::providers::Kinds> {
        let kinds = nori_core::providers::Kinds::with_companions(Arc::new(self.companions.clone()));
        kinds.set_files(self.files.clone());
        kinds
    }

    /// The files of the folder local profile `id` reads, as the page walked it: `[{ path, size, modified,
    /// file }]`, `path` from the folder's name on, `modified` in Unix ms, `file` the `File`.
    pub fn local_files(&self, id: String, #[wasm_bindgen(unchecked_param_type = "{ path: string; size: number; modified: number; file: File }[]")] files: js_sys::Array) -> Result<(), JsValue> {
        self.files.hand(id, &files)
    }

    /// The open profile's (or a merged local source's) id when it reads a folder whose files the page has
    /// not handed this visit (its songs play once the folder is allowed or picked again); else null.
    pub fn local_waits(&self) -> Option<String> {
        let prefs = self.app.settings.current().unwrap_or_default();
        let active = prefs.active_server()?;
        let elsewhere = self.sync.libraries_elsewhere();
        std::iter::once(active)
            .chain(nori_core::settings::group_members_in(&prefs.servers, active))
            .find(|p| p.kind == nori_core::settings::ServerKind::Local && !elsewhere.contains(&p.id) && !self.files.handed(&p.id))
            .map(|p| p.id.clone())
    }

    /// Adds local profile `id` (`new_profile_id`) of a folder called `name`, the active one from now on.
    /// Its library is read by `sync_index` once its files are handed (`local_files`).
    pub async fn add_local(&self, id: String, name: String) -> Result<(), JsValue> {
        let form = SavedServer { id, kind: nori_core::settings::ServerKind::Local, name, ..Default::default() };
        let profile = nori_core::providers::log_in(&self.kinds(), Arc::new(Fetch(())), &self.app.settings, form, nori_core::settings::SignIn::Added).await.map_err(net_error)?;
        self.enter(profile)
    }

    /// Saved profile `id` changed (its form saved, or it joined the group open): the session open takes it in
    /// place where it reaches it, playing on (the host's `Handle::profile_saved`); with none open, the
    /// profile in use it reaches opens.
    fn profile_saved(&self, id: &str) -> Result<(), JsValue> {
        if self.saved_in_session(id) {
            return Ok(());
        }
        let Some(prefs) = self.app.settings.current() else { return Ok(()) };
        let in_use = prefs.active_server().cloned();
        let list = nori_core::settings::ServerList { servers: prefs.servers, active_server_id: prefs.active_server_id };
        match in_use.filter(|_| nori_core::settings::in_use_holds(list, id.to_string())) {
            Some(active) => self.enter(active),
            None => Ok(()),
        }
    }

    /// A new profile's id.
    pub fn new_profile_id(&self) -> String {
        nori_core::settings::new_server_id()
    }

    /// A cover's address the browser could not load: whether to load it again (`Client::cover_failed`).
    pub async fn cover_failed(&self, url: String) -> bool {
        match self.client() {
            Some(c) => c.cover_failed(&url).await,
            None => false,
        }
    }

    /// The profiles page's rows, top to bottom (`profile_rows`): each group a folder, its members under it,
    /// as `{ picks, icons, list: [{ id, kind, label, user, host, icon, letter, picture, own, on, unavailable,
    /// syncOff, moves, members, group, called, under, noUser }], saved }`. `moves` when it has a place to move to
    /// (`profile_places`); `members` the members a group's line names as `{ label, kind }` (`group_line`;
    /// null: none, they are its name), each called as among them (`member_label`; empty: its kind names it);
    /// a member's `group` the group it is under, `called` what it is called there, `under` the line under
    /// that, `noUser` when that line is its provider's words for no account (`member_under`). `saved`:
    /// every saved profile's row, for the marks and the one in use.
    pub fn profiles(&self) -> Vec<u8> {
        use nori_core::settings::{group_line_in, group_members_in, member_label_in, member_under_in, profile_icons};
        let prefs = self.app.settings.current().unwrap_or_default();
        let find = |id: &str| prefs.servers.iter().find(|s| s.id == id);
        let kinds = self.kinds();
        let elsewhere = self.sync.libraries_elsewhere();
        let row_of = |p: &SavedServer| {
            let mut row = profile_row(p, &prefs.active_server_id);
            // A plugin's profile, synced here, which a browser cannot play.
            row["unavailable"] = Value::Bool(kinds.profile_wait(p) == Some(nori_core::providers::ProfileWait::NoPlugins));
            row["syncOff"] = Value::Bool(p.sync_off);
            if elsewhere.contains(&p.id) {
                row["elsewhere"] = Value::Bool(true);
            }
            if nori_core::remote::is_guest_key(&p.api_key) {
                row["guest"] = Value::Bool(true);
            }
            if nori_core::remote::is_visitor_key(&p.api_key) {
                row["visitor"] = Value::Bool(true);
            }
            row
        };
        let libraries = nori_core::settings::library_profiles(prefs.servers.clone());
        let list: Vec<Value> = nori_core::settings::profile_rows(&prefs.servers, &[])
            .iter()
            .filter_map(|r| {
                let p = find(&r.id)?;
                let mut row = row_of(p);
                row["listed"] = Value::Bool(libraries.iter().any(|s| s.id == p.id));
                row["moves"] = Value::Bool(!nori_core::providers::profile_places_in(&prefs.servers, &p.id).is_empty());
                row["members"] = group_line_in(&prefs.servers, p)
                    .map(|line| line.iter().map(|m| json!({ "label": or_plugin(member_label_in(line.iter().copied(), m), m), "kind": m.kind.id() })).collect::<Vec<_>>())
                    .into();
                if let Some(group) = r.group.as_deref().and_then(find) {
                    let members = group_members_in(&prefs.servers, group);
                    row["group"] = Value::String(group.id.clone());
                    row["called"] = Value::String(member_label_in(members.iter().copied(), p));
                    match member_under_in(members, p) {
                        nori_core::settings::MemberUnder::Text { text } => row["under"] = Value::String(text),
                        nori_core::settings::MemberUnder::NoUser => row["noUser"] = Value::Bool(true),
                        nori_core::settings::MemberUnder::Nothing => {}
                    }
                }
                Some(row)
            })
            .collect();
        let icons = names(profile_icons());
        let saved: Vec<Value> = prefs.servers.iter().map(row_of).collect();
        let marks = prefs.source_marks_shown();
        packed(&json!({ "picks": self.changes_profile(), "icons": icons, "list": list, "saved": saved, "marks": marks, "playlists": self.rules().playlists }))
    }

    /// Saved profile `id`'s row.
    pub fn profile(&self, id: String) -> Result<Vec<u8>, JsValue> {
        use nori_core::settings::{group_playback_choices, ServerKind};
        let profile = self.saved(&id)?;
        let mut row = profile_row(&profile, "");
        if profile.kind == ServerKind::Group {
            // The browser cannot open native provider plugins. A synced one cannot count
            // as the group's last usable library here.
            let opens = |s: &SavedServer| !matches!(s.kind, ServerKind::Plugin { .. });
            let (candidates, choices) = self.app.settings.prefs(|p| {
                let candidates: Vec<Value> = nori_core::providers::group_candidates(p.servers.clone(), id)
                    .iter().filter(|s| opens(s)).map(|s| profile_row(s, &p.active_server_id)).collect();
                // Keep synced plugin members visible for moving and editing. Only the
                // profiles available here may change role or keep the library usable.
                let local = group_playback_choices(p.servers.iter().filter(|s| opens(s)).cloned().collect(), profile.clone());
                let mut all = group_playback_choices(p.servers.clone(), profile);
                for choice in &mut all {
                    choice.enabled &= local.iter().any(|m| m.id == choice.id && (choice.on || m.enabled));
                }
                (candidates, all)
            });
            row["candidates"] = candidates.into();
            row["playback"] = choices.into_iter().map(|m| json!({ "id": m.id, "label": m.label, "kind": m.kind.id(), "on": m.on, "enabled": m.enabled })).collect();
        }
        Ok(packed(&row))
    }

    /// Reopen only when changing the group in use.
    pub fn group_playback_only(&self, id: String, member: String, on: bool) -> Result<bool, JsValue> {
        self.may_change()?;
        let changed = self.app.settings.profiles_change(|list| nori_core::settings::servers_playback_only(list, id.clone(), member, on))
            .map_err(error)?.ok_or_else(|| error("group membership changed"))?;
        match changed.change.prefs.active_server().filter(|p| p.id == id) {
            Some(active) => self.enter(active.clone()).map(|()| true),
            None => Ok(false),
        }
    }

    /// A new group called `name`, an empty folder after the profiles.
    pub fn group_new(&self, name: String) -> Result<(), JsValue> {
        self.may_change()?;
        let mut prefs = self.app.settings.current().unwrap_or_default();
        prefs.servers.push(nori_core::settings::group_new(name.trim().to_string(), Vec::new()));
        self.app.settings.put(prefs);
        Ok(())
    }

    /// The active server's music libraries, when it has more than one and this profile may pick them
    /// (`SettingsPart::ServerOptions`): `[{ id, name, on, tapped }]`, `tapped` the `musicFolders`
    /// setting value switching that library stores (`folder_switches`). Empty otherwise.
    pub async fn music_folders(&self) -> Result<Vec<u8>, JsValue> {
        if !self.changes_profile() {
            return Ok(packed(&[(); 0]));
        }
        let Some(client) = self.client() else { return Ok(packed(&[(); 0])) };
        let folders = match client.read_now(nori_core::cache_policy::Read::MusicFolders).await {
            Ok(nori_core::cache_policy::Page::Folders { v }) if v.len() > 1 => v,
            _ => return Ok(packed(&[(); 0])),
        };
        let shown = self.app.settings.prefs(|p| p.active_server().map(|s| s.music_folder_ids.clone()).unwrap_or_default());
        let switches = nori_core::settings::folder_switches(shown, folders.iter().map(|f| f.id.clone()).collect());
        let out: Vec<Value> = folders
            .into_iter()
            .zip(switches)
            .map(|(f, s)| json!({ "id": f.id, "name": f.name, "on": s.on, "tapped": s.tapped }))
            .collect();
        Ok(packed(&out))
    }

    /// Saved profile `id` shows `icon` (a `ProfileIcon` by name, as `profiles` lists them, or `Picture`) on
    /// its circle; any but its picture lets the picture go.
    pub fn profile_icon(&self, id: String, icon: String) -> Result<(), JsValue> {
        use nori_core::settings::ProfileIcon;
        let icon = ProfileIcon::ALL.into_iter().chain([ProfileIcon::Picture]).find(|i| format!("{i:?}") == icon).ok_or_else(|| error(format!("no profile icon {icon}")))?;
        self.profile_changed(&id, |p| nori_core::settings::profile_with_icon(p, icon))
    }

    /// The picture file `bytes` picked for saved profile `id`'s circle, made square
    /// (`nori_covers::square_picture`): `[name, png]`, the page keeping the PNG under that name in the
    /// origin's private files before `profile_picture` shows it. A file it can't take fails as `{ kind:
    /// "picture", failureKind }`, the `PictureError`.
    #[wasm_bindgen(unchecked_return_type = "[string, Uint8Array<ArrayBuffer>]")]
    pub fn picture_made(&self, id: String, bytes: Vec<u8>) -> Result<js_sys::Array, JsValue> {
        self.may_change()?;
        let png = nori_covers::square_picture(&bytes).map_err(|e| error_value(json!({ "kind": "picture", "failureKind": format!("{e:?}") })))?;
        let name = nori_core::pictures::picture_name(&id);
        self.sync.hand_picture(name.clone(), png.clone());
        Ok(js_sys::Array::of2(&JsValue::from_str(&name), &js_sys::Uint8Array::from(png.as_slice())))
    }

    pub fn playlist_cover_allowed(&self, playlist: &[u8]) -> Result<bool, JsValue> {
        Ok(self.require_client()?.playlist_cover_allowed(unpack(playlist)?))
    }

    #[wasm_bindgen(unchecked_return_type = "Uint8Array<ArrayBuffer>")]
    pub fn playlist_picture(&self, bytes: Vec<u8>) -> Result<Vec<u8>, JsValue> {
        nori_covers::picture::playlist_picture(bytes).map_err(|e| error_value(json!({ "kind": "picture", "failureKind": format!("{e:?}") })))
    }

    pub async fn save_playlist(&self, playlist: &[u8], name: String, cover: Option<Vec<u8>>) -> Result<(), JsValue> {
        let client = self.require_client()?;
        let playlist = unpack(playlist)?;
        client.playlist_change(playlist, nori_core::sources::PlaylistChange::Details { name, cover }).await.map(drop).map_err(net_error)
    }

    /// How far the page reads a picked picture file (nori-covers' `picture_read_most`).
    pub fn picture_read_most(&self) -> u32 {
        nori_covers::picture_read_most()
    }

    /// Saved profile `id` shows picture `name` on its circle, kept by the page (`picture_made`).
    pub fn profile_picture(&self, id: String, name: String) -> Result<(), JsValue> {
        self.profile_changed(&id, |p| nori_core::settings::profile_with_picture(p, name))
    }

    /// Picture `name`'s PNG as it came with a synced profile, which the page has no file of; else undefined.
    pub fn synced_picture(&self, name: String) -> Option<Vec<u8>> {
        self.sync.synced_picture(name)
    }

    /// The pictures the page is to hand (`hand_picture`): kept in the origin's private files, and not with the
    /// other devices yet.
    pub fn pictures_unsent(&self) -> Vec<String> {
        self.sync.pictures_unsent()
    }

    pub fn hand_picture(&self, name: String, png: Vec<u8>) {
        self.sync.hand_picture(name, png);
    }

    /// Which of the pictures `names`, kept in the origin's private files, no saved profile shows: the page
    /// removes them as it starts. None while the settings may not be the saved ones (kept in memory, or
    /// lost by a repair), which may lack profiles that show them.
    pub fn pictures_unused(&self, names: Vec<String>) -> Vec<String> {
        match self.app.settings.saved_servers().filter(|_| self.stored) {
            Some(servers) => nori_core::pictures::unused_pictures(names, &servers),
            None => Vec::new(),
        }
    }

    /// What dropping saved profile `id` on each profile listed does, as `{ <its id>: "Into" | "NewGroup" }`;
    /// one it can't be dropped on is left out (`providers::profile_drop`).
    pub fn profile_drops(&self, id: String) -> Vec<u8> {
        let drops = self.app.settings.prefs(|p| {
            nori_core::settings::listed(&p.servers).filter_map(|onto| {
                let action = nori_core::providers::profile_drop_in(&p.servers, &id, &onto.id)?;
                Some((onto.id.clone(), Value::String(format!("{action:?}"))))
            }).collect()
        });
        packed(&Value::Object(drops))
    }

    /// Where saved profile `id`'s Move to group offers to put it, as `[{ group, before, profile }]`: each
    /// group it can go into, its row, then `group` null for no group where it is in one
    /// (`providers::profile_places`).
    pub fn profile_places(&self, id: String) -> Vec<u8> {
        let places: Vec<Value> = self.app.settings.prefs(|p| {
            nori_core::providers::profile_places_in(&p.servers, &id).iter().map(|to| {
                let mut v = place_json(to);
                v["profile"] = place_group(to).and_then(|g| p.servers.iter().find(|s| s.id == g)).map(|g| profile_row(g, "")).into();
                v
            }).collect()
        });
        packed(&places)
    }

    /// Reordering within a role uses its visible index, even when other roles are interleaved.
    pub fn group_member_place(&self, group: String, member: String, index: u32) -> Vec<u8> {
        let servers = self.app.settings.prefs(|p| p.servers.clone());
        packed(&nori_core::settings::group_member_place(servers, group, member, index).as_ref().map(place_json))
    }

    /// Where saved profile `id`, held on the profiles page whose folders `folded` are shut with `above` of
    /// its other rows over it, `under` once under the whole list, is let go (`providers::profile_slot`), as
    /// `{ group, before }`; null for one not saved.
    pub fn profile_slot(&self, id: String, folded: Vec<String>, above: u32, under: bool) -> Vec<u8> {
        let slot = self.app.settings.prefs(|p| nori_core::providers::profile_slot_in(&p.servers, &folded, &id, above, under));
        packed(&slot.map(|s| place_json(&s.to)))
    }

    /// The groups putting saved profile `id` at `to` (`{ group, before }`) leaves with no member, as their
    /// rows: the user agrees to their removal first (`settings::profile_place_empties`). Empty when every
    /// group keeps one.
    pub fn profile_place_empties(&self, id: String, to: &[u8]) -> Result<Vec<u8>, JsValue> {
        let servers = self.app.settings.prefs(|p| p.servers.clone());
        let rows: Vec<Value> = nori_core::settings::profile_place_empties(servers, id, place(to)?).iter().map(|g| profile_row(g, "")).collect();
        Ok(packed(&rows))
    }

    /// Saved profile `id` put at `to` (`{ group, before }`), and the groups it empties, those in `agreed`,
    /// removed with it; "Unmoved" when nothing moved. The profile open as the move leaves it
    /// (`settings::in_use_after`): "Same" on the page it was moved from, a group in use that goes opens the
    /// next ("Opened"), as `profile_remove` says, or none is left ("None").
    pub fn profile_place(&self, id: String, to: &[u8], agreed: Vec<String>) -> Result<String, JsValue> {
        use nori_core::settings::{in_use_after, InUseAfter, ServerList};
        self.may_change()?;
        // Written before what the groups kept is forgotten; a failed write moves nothing.
        let Some(changed) = self.app.settings.profile_place(id.clone(), place(to)?, agreed.clone()).map_err(error)? else { return Ok("Unmoved".into()) };
        let (before, prefs) = (changed.before, changed.change.prefs);
        let in_use = before.active_server_id.clone();
        let after = in_use_after(before, ServerList { servers: prefs.servers.clone(), active_server_id: prefs.active_server_id.clone() }, id.clone(), agreed.clone());
        let next = prefs.active_server().cloned();
        if after == InUseAfter::Went {
            self.leave_for(next.as_ref());
        }
        for group in agreed {
            nori_core::db::db_forget_server(db(), group).map_err(error)?;
        }
        match (after, next) {
            (InUseAfter::Went, Some(p)) => return self.enter(p).map(|_| "Opened".into()),
            (InUseAfter::Went, None) => return Ok("None".into()),
            (InUseAfter::Reopens, _) => {
                if let Some(p) = self.app.settings.current().and_then(|p| p.active_server().cloned()).filter(|p| p.id == in_use) {
                    self.enter(p)?;
                }
            }
            (InUseAfter::Joined, _) => self.profile_saved(&id)?,
            (InUseAfter::Same, _) => {}
        }
        Ok("Same".into())
    }

    /// Saved profiles `onto` and `id`, in no group, as a new group called `name` in `onto`'s place.
    pub fn profiles_grouped(&self, onto: String, id: String, name: String) -> Result<(), JsValue> {
        self.may_change()?;
        self.app.settings.profiles_change(|list| Some(nori_core::settings::servers_grouped(list, onto, id, name.trim().to_string()))).map_err(error)?;
        Ok(())
    }

    /// Saved profile `id` renamed; blank, it is called after its address again.
    pub fn profile_rename(&self, id: String, name: String) -> Result<(), JsValue> {
        self.profile_changed(&id, |p| SavedServer { name: name.trim().to_string(), ..p })
    }

    /// Opens saved profile `id`, the one in use from now on.
    pub fn profile_open(&self, id: String) -> Result<(), JsValue> {
        let prefs = self.app.settings.current().unwrap_or_default();
        let profile = self.saved(&id)?;
        self.app.settings.put(nori_core::providers::profile_activated(prefs, profile.clone()));
        self.enter(profile)
    }

    /// What saved profile `id`'s form shows to edit: `{ name, url, user, password, jamUser, jamPassword }`.
    pub fn profile_form(&self, id: String) -> Result<Vec<u8>, JsValue> {
        let p = self.saved(&id)?;
        Ok(packed(&json!({ "name": p.name, "url": p.url, "user": p.user, "password": p.password, "jamUser": p.jam_user, "jamPassword": p.jam_password })))
    }

    /// Signs in to saved profile `id` with its address, user and password changed and keeps it
    /// (`providers::log_in`): what is in use stays in use, taking the change where it reaches it.
    /// An address the other devices do not have (`sync_asks_address`) is only this browser's with `own_address`.
    #[allow(clippy::too_many_arguments, reason = "the profile form fields passed by the web client")]
    pub async fn profile_edit(&self, id: String, name: String, url: String, user: String, password: String, own_address: bool, jam_user: Option<String>, jam_password: Option<String>) -> Result<(), JsValue> {
        self.may_change()?;
        let saved = self.saved(&id)?;
        let jam_user = jam_user.unwrap_or_else(|| saved.jam_user.clone());
        let jam_password = jam_password.unwrap_or_else(|| saved.jam_password.clone());
        if saved.jam_user == jam_user && saved.jam_password == jam_password && saved.url == url && saved.user == user && saved.password == password && saved.name != name {
            return self.profile_rename(id, name);
        }
        let form = SavedServer { name, url, user, password, own_address, jam_user, jam_password, ..saved };
        let profile = nori_core::providers::log_in(&self.kinds(), Arc::new(Fetch(())), &self.app.settings, form, nori_core::settings::SignIn::Edited).await.map_err(net_error)?;
        self.profile_saved(&profile.id)
    }

    /// Removes saved profile `id` and its rows in the database; removing the one open opens the next
    /// (`settings::servers_removed`), and removing a member of the group open opens the group again
    /// without it (`settings::in_use_remade`). What is open after: "None" when no profile is left (the
    /// next start signs in), "Opened" for a profile opened by the removal, "Same" for the one open before.
    pub fn profile_remove(&self, id: String) -> Result<String, JsValue> {
        use nori_core::settings::{in_use_remade, ServerList};
        self.may_change()?;
        // Written before what it kept is forgotten; a failed write removes nothing.
        let Some(changed) = self.app.settings.profile_remove(id.clone()).map_err(error)? else { return Ok("Same".into()) };
        let (before, prefs) = (changed.before, changed.change.prefs);
        let was_open = before.active_server_id != prefs.active_server_id;
        let remade = in_use_remade(before, ServerList { servers: prefs.servers.clone(), active_server_id: prefs.active_server_id.clone() });
        let next = prefs.active_server().cloned();
        if was_open {
            self.leave_for(next.as_ref());
        }
        nori_core::db::db_forget_server(db(), id).map_err(error)?;
        match next {
            Some(p) if remade => self.enter(p).map(|_| "Opened".into()),
            Some(_) => Ok("Same".into()),
            None => Ok("None".into()),
        }
    }

    /// Saved profile `id`, changed by `change` and kept; a jam guest's is its host's.
    fn profile_changed(&self, id: &str, change: impl FnOnce(SavedServer) -> SavedServer) -> Result<(), JsValue> {
        self.may_change()?;
        let changed = self.app.settings.profiles_change(|list| {
            let profile = list.servers.iter().find(|s| s.id == id).cloned()?;
            Some(nori_core::settings::servers_updated(list, change(profile)))
        });
        changed.map_err(error)?.map(|_| ()).ok_or_else(|| error(format!("no profile {id}")))
    }

    /// Fails for a jam's guest, whose profiles are its host's to change.
    fn may_change(&self) -> Result<(), JsValue> {
        if self.changes_profile() {
            Ok(())
        } else {
            Err(error("a jam's guest changes no profile"))
        }
    }

    fn saved(&self, id: &str) -> Result<SavedServer, JsValue> {
        self.app.settings.prefs(|p| p.servers.iter().find(|s| s.id == id).cloned()).ok_or_else(|| error(format!("no profile {id}")))
    }

    /// Where saved profile `id`'s plays go, as `{ itself, list: [{ id, kind, user, host, on }] }`: `itself`
    /// `{ on }` for its own server, first, or null where its rules have it take none; then its scrobbling
    /// accounts, `kind` as the settings store it, `host` the address's, empty for the kind's own service.
    pub fn scrobblers(&self, id: String) -> Result<Vec<u8>, JsValue> {
        let p = self.saved(&id)?;
        // The open profile's rules as its session has them; another's as the core reads the saved profile.
        let takes = if self.active().is_some_and(|a| a.id == p.id) { self.rules().scrobbles } else { self.kinds().rules_of(p.clone(), false).scrobbles };
        let list: Vec<Value> =
            p.scrobblers.iter().map(|a| json!({ "id": a.id, "kind": a.kind.id(), "user": a.user, "host": nori_core::settings::label("", &a.url), "on": a.on })).collect();
        Ok(packed(&json!({ "itself": takes.then(|| json!({ "on": !p.scrobble_off })), "list": list })))
    }

    /// Group `id`'s items showing the member each comes from, or not.
    pub fn sources_show(&self, id: String, on: bool) -> Result<(), JsValue> {
        self.profile_changed(&id, |p| nori_core::settings::profile_sources_shown(p, on))
    }

    /// Saved profile `id`'s own server told what plays, or not.
    pub fn scrobble_itself_switch(&self, id: String, on: bool) -> Result<(), JsValue> {
        self.profile_changed(&id, |p| nori_core::settings::profile_scrobble_switched(p, on))
    }

    /// Saved profile `id`'s scrobbling account `account` turned on or off.
    pub fn scrobbler_switch(&self, id: String, account: String, on: bool) -> Result<(), JsValue> {
        self.profile_changed(&id, |mut p| {
            p.scrobblers.iter_mut().filter(|a| a.id == account).for_each(|a| a.on = on);
            p
        })
    }

    /// Saved profile `id` without its scrobbling account `account`.
    pub fn scrobbler_remove(&self, id: String, account: String) -> Result<(), JsValue> {
        self.profile_changed(&id, |p| nori_core::settings::profile_scrobbler_removed(p, account))
    }

    /// The kinds of scrobbling account a profile can add, with the fields each asks
    /// (`nori_core::scrobblers::scrobbler_kinds_value`).
    pub fn scrobbler_kinds(&self) -> Vec<u8> {
        packed(&nori_core::scrobblers::scrobbler_kinds_value())
    }

    /// A token to allow on a `kind` scrobbling service's page, with `fields` as [`Self::scrobbler_add`]
    /// takes them, as `{ token, page }` (`Client::scrobbler_approval`).
    pub async fn scrobbler_approval(&self, kind: String, fields: &[u8]) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        let fields: serde_json::Value = unpack(fields)?;
        let form = nori_core::scrobblers::ScrobblerForm::from_fields(&kind, &fields, "").ok_or_else(|| error("no such scrobbler"))?;
        let a = client.scrobbler_approval(form).await.map_err(error)?;
        Ok(packed(&json!({ "token": a.token, "page": a.page })))
    }

    /// Signs in to a `kind` scrobbling account with `fields`, `{ id: typed }` by the field ids
    /// [`Self::scrobbler_kinds`] gives, and the token `approved` on its page where it signs in there;
    /// keeps it in saved profile `id` (`Client::sign_in_scrobbler`, which reaches only the service).
    pub async fn scrobbler_add(&self, id: String, kind: String, fields: &[u8], approved: String) -> Result<(), JsValue> {
        let client = self.require_client()?;
        let fields: serde_json::Value = unpack(fields)?;
        let form = nori_core::scrobblers::ScrobblerForm::from_fields(&kind, &fields, &approved).ok_or_else(|| error("no such scrobbler"))?;
        let account = client.sign_in_scrobbler(form).await.map_err(error)?;
        self.profile_changed(&id, |p| nori_core::settings::profile_scrobbler_put(p, account))
    }

    fn require_client(&self) -> Result<Arc<Client>, JsValue> {
        self.client().ok_or_else(|| error("not signed in"))
    }

    fn active(&self) -> Option<SavedServer> {
        self.app.settings.prefs(|p| p.active_server().cloned())
    }

    /// Whether the profile open may be changed here: a jam guest's is its host's.
    fn changes_profile(&self) -> bool {
        self.rules().settings.contains(&settings_pages::SettingsPart::ServerOptions)
    }

    /// Signs in to `url` and keeps the profile, the active one from now on (`providers::log_in`).
    pub async fn login(&self, url: String, user: String, password: String, kind: Option<String>) -> Result<(), JsValue> {
        use nori_core::settings::ServerKind;
        let kind = match kind.as_deref() {
            None | Some("subsonic") => ServerKind::Subsonic,
            Some("jellyfin") => ServerKind::Jellyfin,
            Some(_) => return Err(error("unknown server kind")),
        };
        let form = SavedServer { id: nori_core::settings::new_server_id(), kind, name: user.clone(), url, user, password, ..Default::default() };
        let profile = nori_core::providers::log_in(&self.kinds(), Arc::new(Fetch(())), &self.app.settings, form, nori_core::settings::SignIn::Added).await.map_err(net_error)?;
        self.enter(profile)
    }

    /// Whether the install has no profile yet: its first run, with the welcome (`welcome`) and then the
    /// questions (`setup`).
    pub fn first_run(&self) -> bool {
        self.app.settings.prefs(|p| p.servers.iter().all(|s| nori_core::remote::is_passing_key(&s.api_key)))
    }

    /// Opens a visitor's profile to play nori link `link` with (`nori_core::share::visit`); false where the
    /// link carries nothing to play so.
    pub fn visit(&self, link: String) -> Result<bool, JsValue> {
        let Some(visitor) = nori_core::share::visit(&self.app.settings, &link) else { return Ok(false) };
        self.enter(visitor).map(|_| true)
    }

    /// Ends a visit: a visitor's profile left in use is dropped, and what it played with it.
    pub fn visit_over(&self) {
        if self.active().is_some_and(|p| nori_core::remote::is_visitor_key(&p.api_key)) {
            self.leave_for(None);
            if let Some(visitor) = nori_core::share::visit_over(&self.app.settings) {
                let _ = nori_core::db::db_forget_server(db(), visitor);
            }
        }
    }

    /// Takes the welcome's `ask` (`{ kind, source }`: `read`, `toggled`, `continue`, `added`, `back`; a
    /// source by its kind's id, as `ServerKind::id`; a browser offers only its own kinds) as `WelcomeFlow`
    /// does: `{ sources, page, picked, added, then }`, `page` and `then` by name (`WelcomePage`,
    /// `WelcomeDo`), `sources` what a browser offers in order (`welcome_choices`), `picked` and `added`
    /// the kinds' ids. Once the questions are due the welcome starts over.
    pub fn welcome(&self, ask: &[u8]) -> Result<Vec<u8>, JsValue> {
        use nori_core::providers::flow::{WelcomeDo, WelcomeEvent, WelcomePage, WelcomeSource};
        use nori_core::settings::ServerKind;
        let ask: WelcomeAsk = unpack(ask)?;
        let kind = |id: &str| ServerKind::from_id(id).ok_or_else(|| error(format!("no source {id}")));
        let event = match ask {
            WelcomeAsk::Read => None,
            WelcomeAsk::Toggled { source } => Some(WelcomeEvent::Toggled { source: WelcomeSource::Kind { kind: kind(&source)? } }),
            WelcomeAsk::Continue => Some(WelcomeEvent::Continue),
            WelcomeAsk::Added { source } => Some(WelcomeEvent::Added { kind: kind(&source)? }),
            WelcomeAsk::Back => Some(WelcomeEvent::Back),
        };
        let mut flow = self.welcome.borrow_mut();
        let then = event.map_or(WelcomeDo::Nothing, |e| flow.on(e));
        let page = match flow.page {
            WelcomePage::Picking => "picking",
            WelcomePage::Installing { .. } => "installing",
            WelcomePage::SigningIn => "signingIn",
            WelcomePage::Done => "done",
        };
        let then_name = match then {
            WelcomeDo::Nothing => "nothing",
            WelcomeDo::Install { .. } => "install",
            WelcomeDo::Questions => "questions",
        };
        let ids = |sources: &[WelcomeSource]| sources.iter().filter_map(|s| if let WelcomeSource::Kind { kind } = s { Some(kind.id().to_string()) } else { None }).collect::<Vec<_>>();
        let sources = nori_core::providers::flow::welcome_choices(self.kinds().providers().into_iter().map(|p| p.kind).collect(), Vec::new()).library;
        let added: Vec<&str> = flow.added.iter().map(ServerKind::id).collect();
        let answer = packed(&json!({ "sources": ids(&sources), "page": page, "picked": ids(&flow.picked), "added": added, "then": then_name }));
        if then == WelcomeDo::Questions {
            *flow = Default::default();
        }
        Ok(answer)
    }

    /// The first run's questions in order, each with its answers (`setup_steps`, `setup_answers`):
    /// `[{ step, answers }]` by name. A browser streams over no mobile data of its own; `preset`: the
    /// settings the host set beforehand (`NORI_SETTINGS`), comma-separated, whose questions go unasked.
    pub fn setup_steps(&self, preset: String) -> Vec<u8> {
        use nori_core::setup::{setup_answers, setup_steps, setup_unset};
        let preset: Vec<&str> = preset.split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
        let pairs = !nori_core::sync::paired(&self.app.settings);
        let steps: Vec<Value> = setup_unset(setup_steps(false, pairs), &preset)
            .into_iter()
            .map(|s| json!({ "step": format!("{s:?}"), "answers": names(setup_answers(s)) }))
            .collect();
        packed(&steps)
    }

    /// The covers the first run's AutoMix question plays (`setup_covers`), each as WebP.
    #[wasm_bindgen(unchecked_return_type = "Uint8Array<ArrayBuffer>[]")]
    pub fn setup_covers(&self) -> js_sys::Array {
        nori_core::setup::setup_covers().iter().map(|c| js_sys::Uint8Array::from(c.as_slice())).collect()
    }

    /// Sets what first-run answer `answer` (by name, as `setup_steps` lists it) stands for, each setting as
    /// [`Nori::setting`] does.
    pub fn setup_answer(&self, answer: String) -> Result<(), JsValue> {
        use nori_core::setup::{setup_answers, setup_settings, setup_steps};
        let answer = setup_steps(true, false).into_iter().flat_map(setup_answers).find(|a| format!("{a:?}") == answer).ok_or_else(|| error(format!("no answer {answer}")))?;
        for pick in setup_settings(answer) {
            if !self.setting(pick.name.clone(), pick.value) {
                return Err(error(format!("no setting {}", pick.name)));
            }
        }
        Ok(())
    }

    /// Opens the profile signed in last; false when there is none.
    pub fn resume(&self) -> Result<bool, JsValue> {
        match self.active() {
            Some(p) => self.enter(p).map(|_| true),
            None => Ok(false),
        }
    }

    /// Signs out: no profile is open, and the next start asks to sign in. The profile's data stays.
    pub fn logout(&self) {
        self.leave_for(None);
        let mut prefs = self.app.settings.current().unwrap_or_default();
        prefs.servers.retain(|s| !nori_core::remote::is_passing_key(&s.api_key));
        prefs.active_server_id.clear();
        self.app.settings.put(prefs);
    }

    /// Saves the session and closes it, for another tab to take the databases over.
    pub fn close(&self) {
        self.leave();
    }

    /// The listening stats' choices (`pages::stats_choices`), as MessagePack.
    pub fn stats_choices(&self) -> Vec<u8> {
        packed(&pages::stats_choices())
    }

    /// The listening stats of `source`'s plays in `period`, charted at this browser's time zone; with `sync`
    /// the server account's new plays are asked for first (`pages::stats`), as MessagePack.
    pub async fn stats(&self, period: String, source: String, sync: bool) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        let tz_offset_ms = (-js_sys::Date::new_0().get_timezone_offset() * 60_000.0) as i32;
        pages::stats(&client, &period, &source, sync, tz_offset_ms).await.map(|v| packed(&v)).map_err(error)
    }

    /// Forgets what this browser played (`Core::history_clear`).
    pub fn history_clear(&self) -> Result<(), JsValue> {
        self.require_client()?.core().history_clear().map_err(error)
    }


    /// The saved profile open now: what a page's read is of. Null before one opens.
    pub fn open_profile(&self) -> Option<String> {
        self.app.settings.current().map(|p| p.active_server_id).filter(|id| !id.is_empty())
    }

    /// Asks the server for a change to the library (`{ kind, ... }`, see `pages::Change`): playlists made,
    /// renamed, filled, reordered or deleted, and hearts. Kept for later when offline.
    pub async fn change(&self, change: &[u8]) -> Result<(), JsValue> {
        let client = self.require_client()?;
        let change = unpack::<pages::Change>(change)?;
        #[cfg(feature = "engine")]
        if let pages::Change::Star { what, id, source, on } = &change {
            if what == "song" && self.star_there(&nori_core::ItemKey { source: source.clone(), id: id.clone() }, *on) {
                return Ok(());
            }
        }
        pages::change(&client, change).await
    }

    /// The public Spotify playlist or album `link` names, read whole (`Client::playlist_link_read`):
    /// `{ kind: "notAList" | "unreadable" }`, or `{ kind: "list", list: { name, songs }, cut }`.
    pub async fn playlist_link_read(&self, link: String) -> Result<Vec<u8>, JsValue> {
        use nori_core::m3u::LinkRead;
        Ok(packed(&match self.require_client()?.playlist_link_read(link).await.map_err(net_error)? {
            LinkRead::NotAList => json!({ "kind": "notAList" }),
            LinkRead::Unreadable => json!({ "kind": "unreadable" }),
            LinkRead::List { list, cut } => json!({ "kind": "list", "list": list, "cut": cut }),
        }))
    }

    /// The link the share sheet makes to the `kind` (`Song`, `Album`, `Playlist`) `id` of `source` named
    /// `name` (`Client::share`): with `in_nori` one that opens in nori, else the source's public link, open
    /// for `lasts` (`Day`, `Week`, `Month`, `Year`), `downloadable` or not.
    #[allow(clippy::too_many_arguments)]
    pub async fn share(&self, source: Option<String>, kind: String, id: String, name: String, lasts: String, downloadable: bool, in_nori: bool) -> Result<String, JsValue> {
        let client = self.require_client()?;
        let kind = serde_json::from_value(Value::String(kind)).map_err(error)?;
        let lasts = serde_json::from_value(Value::String(lasts)).map_err(error)?;
        client.share(source, kind, id, name, nori_core::share::ShareSet { lasts, downloadable, in_nori }).await.map_err(net_error)
    }

    /// Whether the share sheet makes links that open in nori, as it was last left (`Client::share_in_nori`).
    pub fn share_in_nori(&self) -> bool {
        self.client().is_none_or(|c| c.share_in_nori())
    }

    /// Nori link `link` as the installed app takes it (`nori_core::share::app_link`); None for a link that is none.
    pub fn shared_app(&self, link: String) -> Option<String> {
        nori_core::share::app_link(&link)
    }

    /// Where nori link `link` leads (`Client::shared_at`), nowhere here with no profile open:
    /// `{ at: "here", kind, id, source }` or `{ at: "elsewhere", name, public }`; None for a link that is none.
    pub async fn shared_at(&self, link: String) -> Option<Vec<u8>> {
        use nori_core::share::SharedAt;
        let at = match self.client() {
            Some(client) => client.shared_at(link).await,
            None => nori_core::share::shared_elsewhere(&link),
        }?;
        Some(packed(&match at {
            SharedAt::Here { source, kind, id, .. } => json!({ "at": "here", "kind": kind, "id": id, "source": source }),
            SharedAt::Elsewhere { name, public } => json!({ "at": "elsewhere", "name": name, "public": public }),
        }))
    }

    /// The songs of this profile a page of `songs` (entries, as a read gave them) from `from` on
    /// name (`Client::playlist_link_match`): `{ found: [song | null], next }`.
    pub async fn playlist_link_match(&self, songs: &[u8], from: u32) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        let songs = unpack(songs)?;
        let page = client.clone().playlist_link_match(songs, from).await.map_err(net_error)?;
        let found: Vec<_> = page.found.iter().map(|s| s.as_ref().map(|s| pages::SongRow(client.core(), s))).collect();
        Ok(packed(&json!({ "found": found, "next": page.next })))
    }

    /// What may stand in for `entry`'s song, searched by `query`
    /// (`Client::playlist_import_candidates`): its songs.
    pub async fn playlist_import_candidates(&self, entry: &[u8], query: String) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        let entry = unpack(entry)?;
        let songs = client.clone().playlist_import_candidates(entry, query).await.map_err(net_error)?;
        Ok(packed(&pages::Rows(client.core(), &songs)))
    }

    /// Build the file only when the user asks to save it.
    pub async fn playlist_m3u(&self, playlist: &[u8]) -> Result<String, JsValue> {
        let client = self.require_client()?;
        let playlist: nori_core::Playlist = unpack(playlist)?;
        let at = nori_core::sources::playlist_at(&playlist);
        let songs = client.playlist_songs_at(playlist.id.clone(), at).await.map_err(net_error)?;
        nori_core::m3u::export(&playlist, &songs).ok_or_else(|| error("invalid local playlist"))
    }

    /// Imported `playlist` (as a page read it) synced from its link (`Client::playlist_import_update`):
    /// `{ kind: "done", added, removed, ask: [{ at, entry }] }`, or `{ kind: "unreadable" | "busy" }`.
    pub async fn playlist_import_update(&self, playlist: &[u8]) -> Result<Vec<u8>, JsValue> {
        use nori_core::imported::ImportUpdated;
        let client = self.require_client()?;
        let playlist = unpack(playlist)?;
        Ok(packed(&match client.playlist_import_update(playlist).await.map_err(net_error)? {
            ImportUpdated::Done { added, removed, ask } => json!({ "kind": "done", "added": added, "removed": removed, "ask": ask }),
            ImportUpdated::Unreadable => json!({ "kind": "unreadable" }),
            ImportUpdated::Busy => json!({ "kind": "busy" }),
        }))
    }

    /// The page came into sight: imported playlists not synced for a day are (`Client::imports_update_due`).
    /// How many changed.
    pub async fn imports_update_due(&self) -> u32 {
        match self.client() {
            Some(client) => client.imports_update_due().await,
            None => 0,
        }
    }

    /// The lists in a picked file `name` (`m3u::playlist_file_read`): `[{ name, songs }]`.
    pub fn playlist_file_read(&self, name: Option<String>, bytes: Vec<u8>) -> Vec<u8> {
        packed(&nori_core::m3u::playlist_file_read(name, bytes))
    }

    /// About how many seconds looking for the rest of a list's songs takes (`m3u::import_seconds_left`).
    pub fn import_seconds_left(&self, looked: u32, total: u32, spent_ms: f64) -> Option<u32> {
        nori_core::m3u::import_seconds_left(looked, total, spent_ms as u64)
    }

    /// What to search for `entry`'s song (`m3u::import_query`).
    pub fn import_query(&self, entry: &[u8]) -> Result<String, JsValue> {
        Ok(nori_core::m3u::import_query(unpack(entry)?))
    }

    /// Reads a page (`{ kind, ... }`, see `pages::Ask`).
    pub async fn read(&self, ask: Vec<u8>) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        pages::read(&client, &ask, None).await
    }

    /// [`Self::read`], calling `shown` with each page as it comes, what is kept of it first; empty
    /// when the last of them is the answer.
    pub async fn read_showing(&self, ask: Vec<u8>, shown: js_sys::Function) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        pages::read(&client, &ask, Some(&shown)).await
    }

    /// The seals of `items` (`[{ id, source, record }]`, as a page read them) of `kind` (`song`, `album`,
    /// `artist`) as the core has them now (`pages::seals`): one byte per item, in their order. A list asks once the
    /// marks moved elsewhere after its read (said as `starred`).
    pub fn seals(&self, kind: String, items: Vec<u8>) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        pages::seals(&client, &kind, &items)
    }

    /// Where `songs` (`[{ id, source }]`) can be added (`Client::playlist_choices`): `[{ playlist,
    /// adds, holds }]`, each playlist as a page reads it, `adds` the indices of missing songs,
    /// `holds` how many it has.
    pub async fn playlist_choices(&self, songs: &[u8]) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        let songs: Vec<nori_core::Song> = unpack(songs)?;
        #[derive(serde::Serialize)]
        struct Choice {
            playlist: Value,
            adds: Vec<u32>,
            holds: u32,
        }
        let choices = client.playlist_choices_for(&songs).await.map_err(error)?;
        let rows = choices.into_iter().map(|c| Choice {
            playlist: pages::playlist(&client, &c.playlist), adds: c.adds, holds: c.holds,
        }).collect::<Vec<_>>();
        Ok(packed(&rows))
    }

    /// The next page of album grid `list` in `sort`'s order (with `favorites`, the starred albums, whole, or
    /// narrowed by `filter_bytes`). Only the continuation flag follows the rows. None when a read is in flight or the
    /// grid is complete. `first` reads the grid from its first page again. A page that failed is read again with the next call.
    /// `scope_bytes`: the genre or the decade a page's grid is locked to (`browse::scoped`).
    /// What is kept of the page goes to `shown` first.
    #[allow(clippy::too_many_arguments, reason = "each part of the grid's ask, as the page passes it")]
    pub async fn album_page_showing(&self, list: u32, sort: String, favorites: bool, first: bool, filter_bytes: Option<Vec<u8>>, reversed: bool, scope_bytes: Option<Vec<u8>>, shown: js_sys::Function) -> Result<Option<bool>, JsValue> {
        let client = self.require_client()?;
        let filter = library_filter(filter_bytes)?.unwrap_or_default();
        let filter = match library_filter(scope_bytes)? {
            Some(scope) => nori_core::browse::scoped(scope, filter),
            None => filter,
        };
        let offset = {
            let mut grids = self.grids.borrow_mut();
            if first {
                grids.retain(|(l, _)| *l != list);
                grids.push_back((list, nori_core::paged::Paged::new(0)));
                while grids.len() > KEPT_GRIDS {
                    grids.pop_front();
                }
            }
            match grids.iter_mut().find(|(l, _)| *l == list).and_then(|(_, p)| p.ask()) {
                Some(offset) => offset,
                None => return Ok(None),
            }
        };
        let mut each = |v: &Value| send_bytes(&shown, &packed(v));
        let read = pages::album_page(&client, sort, reversed, favorites, offset, filter, &mut each).await;
        let mut grids = self.grids.borrow_mut();
        let pages = grids.iter_mut().find(|(l, _)| *l == list).map(|(_, p)| p);
        match read {
            Ok((v, next)) => {
                let more = pages.is_some_and(|p| {
                    p.answered(&offset, next);
                    p.more()
                });
                Ok((!v.is_null()).then_some(more))
            }
            Err(e) => {
                if let Some(p) = pages {
                    p.failed(&offset);
                }
                Err(e)
            }
        }
    }

    /// Fills the offline index when the profile (or a merged source) keeps one and it is empty or behind the
    /// server's library (`Client::sync_due`), and reads a library of files again. Returns whether the open
    /// profile's index changed. A second request waits for the current scan before checking what is still due.
    pub async fn sync_index(&self) -> Result<bool, JsValue> {
        let indexing = self.indexing.borrow().clone();
        let _scan = indexing.lock().await;
        if !std::rc::Rc::ptr_eq(&indexing, &self.indexing.borrow()) {
            return Ok(false);
        }
        let Some(client) = self.client() else { return Ok(false) };
        if client.syncing() && !client.core().any_rescans() {
            return Ok(false);
        }
        let due = client.core().any_empty_index() || client.sync_due().await;
        if !due {
            return Ok(false);
        }
        let before = client.core().index_version();
        client.sync_automatic(false).await.map_err(net_error)?;
        Ok(std::rc::Rc::ptr_eq(&indexing, &self.indexing.borrow()) && client.core().index_version() != before)
    }

    /// The search box now holds `text`: what it shows, the offline index's answer at once
    /// (`pages::search_view`).
    pub fn search_typed(&self, text: String) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        let view = self.search.typed_with_index(client.core().clone(), text);
        Ok(pages::search_view(&client, view))
    }

    /// The server's answer to `query` as the box shows it (`search_typed`); null when the box holds
    /// another query by then.
    pub async fn search_ask(&self, query: String) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        Ok(match self.search.answer(client.clone(), query, |_| {}).await {
            Some(view) => pages::search_view(&client, view),
            None => packed(&()),
        })
    }

    /// The first matches on the same worker call as the final view.
    pub async fn search_showing(&self, query: String, shown: js_sys::Function) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        let part = |view| send_bytes(&shown, &pages::search_view(&client, view));
        Ok(match self.search.answer(client.clone(), query, part).await {
            Some(view) => pages::search_view(&client, view),
            None => packed(&()),
        })
    }

    /// The server's next page of `kind` (`songs` or `albums`) for the search shown: the view with its
    /// loading row on `shown`, then with the page added; null while there is no more to read or the box
    /// holds another query by then.
    pub async fn search_more_showing(&self, kind: String, shown: js_sys::Function) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        let kind = serde_json::from_value(Value::String(kind)).map_err(error)?;
        let part = |view| send_bytes(&shown, &pages::search_view(&client, view));
        Ok(match self.search.more_each(client.clone(), kind, |after| nori_tasks::Tasks::sleep(&nori_tasks::Local, after), part).await {
            Some(view) => pages::search_view(&client, view),
            None => packed(&()),
        })
    }

    /// The kind chip `kind` picked (`songs`, `albums`, `artists`, `playlists`; null for All): the view as
    /// `search_typed` gives it.
    pub fn search_pick(&self, kind: Option<String>) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        let kind = kind.map(|k| serde_json::from_value(Value::String(k))).transpose().map_err(error)?;
        Ok(pages::search_view(&client, self.search.pick(kind)))
    }

    /// The results with the Library switch set to `on`.
    pub fn search_library_only(&self, on: bool) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        Ok(pages::search_view(&client, self.search.library_only(on)))
    }

    /// Keeps `query` in the recent searches: it was sent, or a result of it was acted on.
    pub fn search_remember(&self, query: String) -> Result<(), JsValue> {
        self.require_client()?.core().search_remember_recent(query.trim().to_string()).map(drop).map_err(error)
    }

    /// The recent searches, newest first.
    pub fn search_history(&self) -> Result<Vec<String>, JsValue> {
        self.require_client()?.core().search_history().map_err(error)
    }

    /// The recent searches forgotten.
    pub fn search_forget(&self) -> Result<(), JsValue> {
        self.require_client()?.core().search_forget().map_err(error)
    }

    /// How long live search waits for `query` before asking the server, ms.
    pub fn search_delay(&self, query: &str) -> f64 {
        nori_core::search::live_delay_ms(query, nori_core::search::LIVE_SEARCH_DELAY_MS) as f64
    }

    /// The queue another device or app left on the server, offered while nothing plays here
    /// (`Client::queue_offer`; `playing` and `shown`, the song the player shows, are the player's), kept
    /// while it stands (`offer::Offered`): `{ songs, index, positionMs }` (the songs as a page reads
    /// them), or null.
    pub async fn queue_offer(&self, playing: bool, shown: Option<String>) -> Result<Vec<u8>, JsValue> {
        let shown = shown.as_deref().map(nori_core::ItemKey::from_text);
        let client = self.require_client()?;
        let found = client.queue_offer(playing, shown.clone()).await.map_err(error)?;
        Ok(self.offered(&client, found, shown, playing))
    }

    /// [`Nori::queue_offer`] as the server last answered, without asking it: at once.
    pub fn queue_offer_kept(&self, playing: bool, shown: Option<String>) -> Result<Vec<u8>, JsValue> {
        let shown = shown.as_deref().map(nori_core::ItemKey::from_text);
        let client = self.require_client()?;
        let found = client.queue_offer_kept(playing, shown.clone()).map_err(error)?;
        Ok(self.offered(&client, found, shown, playing))
    }

    /// `found` kept as the offer while it stands, as [`Nori::queue_offer`] gives it.
    fn offered(&self, client: &nori_core::client::Client, found: Option<nori_core::library::QueueOffer>, shown: Option<nori_core::ItemKey>, playing: bool) -> Vec<u8> {
        let mut offered = self.offered.borrow_mut();
        let Some(o) = offered.found(found, shown, playing) else { return packed(&()) };
        packed(&json!({ "songs": pages::Rows(client.core(), &o.songs), "index": o.index, "positionMs": o.position_ms }))
    }

    /// The player shows `here` and is `playing` or not: whether the offer still stands; one that does
    /// not is let go.
    pub fn queue_offer_still(&self, here: Option<String>, playing: bool) -> bool {
        self.offered.borrow_mut().still(here.as_deref().map(nori_core::ItemKey::from_text), playing)
    }

    /// The offer was taken up or turned down: that queue is not offered again (`Client::queue_offer_done`).
    pub fn queue_offer_close(&self) {
        let (Some(o), Some(client)) = (self.offered.borrow_mut().close(), self.client()) else { return };
        client.queue_offer_done(o);
    }

    /// The bytes of a cover only this worker can read, by its address: a jam's, asked of its host, or the one
    /// a local profile's music file holds.
    pub async fn held_cover(&self, address: String) -> Option<Vec<u8>> {
        if let Some(bytes) = self.files.picture(&address) {
            return Some(bytes);
        }
        self.client()?.jam_cover(&address).await
    }

    /// Cover `id`'s address for `px` square.
    pub fn cover(&self, id: String, px: u32) -> String {
        self.client().map_or_else(String::new, |c| pages::cover(c.core(), &id, px))
    }

    /// The colors the page wears on a date in the browser's zone, from the season and appearance
    /// settings: `{ season (the calendar's now),
    /// dark, page, surface, ink, ink2, idle, hair, outline, accent, on, onAccent, still, tiles }`, the colors each a
    /// `#rrggbb`; `still` when the Motion setting asks for less than full motion; `tiles` the four seasons'
    /// `{ season, page, accent }` in the appearance worn (Night's, not black, in Midnight).
    /// `system_dark`: the browser's color scheme, followed while the appearance is System.
    pub fn theme(&self, month: u32, day: u32, zone: String, system_dark: bool) -> Vec<u8> {
        use nori_look::theme::{roles, season_now, southern, SEASONS};
        let prefs = self.app.settings.effective().unwrap_or_default();
        let (palette, dark) = nori_core::settings::theme_palette(&prefs, system_dark, month, day, southern(&zone));
        let r = roles(palette);
        let now = season_now(month, day, southern(&zone));
        let name = |s: nori_look::theme::Season| format!("{s:?}").to_uppercase();
        let hex = |c: u32| format!("#{:06x}", c & 0xFF_FFFF);
        let tiles: Vec<Value> = SEASONS
            .iter()
            .map(|&s| {
                let p = s.palette(dark);
                json!({ "season": name(s), "page": hex(p.page), "accent": hex(p.accent) })
            })
            .collect();
        packed(&json!({
            "season": name(now.season), "dark": dark, "page": hex(palette.page), "surface": hex(palette.surface), "ink": hex(palette.ink),
            "ink2": hex(r.on_surface_variant), "idle": hex(nori_look::theme::idle_icon(palette.ink, palette.page)), "hair": hex(r.outline_variant), "outline": hex(r.outline),
            "accent": hex(palette.accent), "on": hex(palette.on), "onAccent": hex(r.on_primary),
            "still": prefs.motion != nori_core::settings::Motion::Full, "playlistNotes": prefs.playlist_notes, "tiles": tiles,
            "usage": nori_look::theme::usage_accents(nori_core::settings::season_of(prefs.season), month, day, southern(&zone), dark).into_iter().map(hex).collect::<Vec<_>>(),
        }))
    }

    /// The page colors and sleeve fade as MessagePack, the player's dyed backdrop and the artist's undyed
    /// backdrop. Each backdrop is a square of RGBA pixels with side `washSide`. All three are null
    /// when the appearance disables cover colors. The date, zone and `system_dark` are as for [`Nori::theme`].
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(unchecked_return_type = "[Uint8Array, Uint8ClampedArray | null, Uint8ClampedArray | null] | [null, null, null]")]
    pub fn cover_look(&self, rgba: Vec<u8>, w: u32, h: u32, month: u32, day: u32, zone: String, system_dark: bool) -> js_sys::Array {
        use nori_look::dress;
        let prefs = self.app.settings.current().unwrap_or_default();
        if !prefs.theme.covers_tint_pages() {
            return js_sys::Array::of3(&JsValue::NULL, &JsValue::NULL, &JsValue::NULL);
        }
        let argb: Vec<u32> = rgba.as_chunks::<4>().0.iter().map(|&[r, g, b, a]| u32::from_be_bytes([a, r, g, b])).collect();
        let c = nori_look::cover::derive(&argb, w.max(1) as usize, h.max(1) as usize, false);
        let south = nori_look::theme::southern(&zone);
        let paper = |dark| nori_core::settings::season_palette(prefs.season, prefs.theme, dark, month, day, south);
        let page = dress::page(c.edge, c.background, c.on, c.accent, c.wash_edge);
        let dye = nori_look::theme::Dye::new(page[dress::EDGE], paper(false), paper(true), prefs.theme.is_dark(system_dark));
        let t = dress::dyed(&page, &dye);
        let hex = |argb: u32| format!("#{:06x}{:02x}", argb & 0xFF_FFFF, argb >> 24);
        let side = c.wash.as_ref().map_or(0, |w| (w.len() as f64).sqrt() as u32);
        let colors = json!({
            "page": hex(t[dress::BACKGROUND]), "surface": hex(t[dress::SURFACE_CONTAINER]), "ink": hex(t[dress::ON]),
            "ink2": hex(t[dress::ON_VARIANT]), "idle": hex(t[dress::IDLE_ICON]), "outline": hex(t[dress::ON_35]), "hair": hex(t[dress::OUTLINE_VARIANT]),
            "accent": hex(t[dress::ACCENT]), "onAccent": hex(t[dress::ON_PRIMARY]),
            "melt": nori_look::cover::FADE_SHARE, "washSide": side,
        });
        let rgba = |dyed: bool| {
            c.wash.as_ref().map_or(JsValue::NULL, |w| {
                let mut w = w.clone();
                if dyed {
                    dye.dye_wash(&mut w);
                }
                let bytes: Vec<u8> = w.iter().flat_map(|&p| { let [a, r, g, b] = p.to_be_bytes(); [r, g, b, a] }).collect();
                js_sys::Uint8ClampedArray::from(bytes.as_slice()).into()
            })
        };
        js_sys::Array::of3(&js_sys::Uint8Array::from(packed(&colors).as_slice()), &rgba(true), &rgba(false))
    }

    /// The cover a page wears the colors of, after `kept_cover` worn for `kept_item`, now that it shows `cover`
    /// for `item` (`nori_look::cover::page_tint`): a record's page keeps its first cover.
    pub fn page_tint(&self, kept_item: Option<String>, kept_cover: Option<String>, item: Option<String>, cover: Option<String>) -> Option<String> {
        nori_look::cover::page_tint(Some(nori_look::cover::PageTint { item: kept_item, cover: kept_cover }), item, cover).cover
    }

    /// The album grid's menu and selected direction, including a sort named by the route.
    pub fn album_order(&self, named: String, pick: Option<String>) -> Result<Vec<u8>, JsValue> {
        use nori_core::browse::{album_sorts, AlbumOrder};
        let sorts = album_sorts();
        let indexed = self.rules().indexed;
        let mut prefs = self.app.settings.current().unwrap_or_default();
        let mut order = AlbumOrder::saved(prefs.list_prefs.clone(), indexed);
        if let Some(&sort) = sorts.iter().find(|s| s.name() == named) {
            if sort != order.sort {
                order = order.picked(sort, indexed);
            }
        }
        if let Some(name) = pick {
            let &sort = sorts.iter().find(|s| s.name() == name).ok_or_else(|| error(format!("no album order {name}")))?;
            order = order.picked(sort, indexed);
            for kept in order.kept() {
                prefs.list_prefs.insert(kept.key, kept.value);
            }
            self.app.settings.put(prefs);
        }
        let way = way_name(order.way(order.sort));
        Ok(packed(&json!({ "names": sorts.iter().map(|s| s.name()).collect::<Vec<_>>(), "name": order.sort.name(), "reversed": order.reversed, "way": way })))
    }

    /// Metadata filter values available in the offline index for Albums (`albums`) or Songs (`!albums`); in
    /// `scope_bytes`, a genre's or a decade's page's (`Core::library_facets_in`).
    pub fn library_facets(&self, albums: bool, scope_bytes: Option<Vec<u8>>) -> Result<Vec<u8>, JsValue> {
        let scope = library_filter(scope_bytes)?;
        let facets = match self.client() {
            Some(c) => c.core().filter_choices(albums, scope).map_err(error)?,
            None => Vec::new(),
        };
        Ok(packed(&facets))
    }

    /// Read the menu and the current order together. Picking the current order turns it around.
    pub fn collection_order(&self, section: &str, pick: Option<String>) -> Result<Vec<u8>, JsValue> {
        use nori_core::browse::{sort_way, SortMenu};
        let menu = match section {
            "songs" => SortMenu::SONGS,
            "artists" => SortMenu::ARTISTS,
            "library" => SortMenu::LIBRARY,
            "playlists" => SortMenu::PLAYLISTS,
            "genres" => SortMenu::GENRES,
            _ => return Err(error(format!("no collection {section}"))),
        };
        let mut prefs = self.app.settings.current().unwrap_or_default();
        let now = if let Some(name) = pick {
            let picked = menu.pick(&mut prefs.list_prefs, &name).ok_or_else(|| error(format!("no {section} order {name}")))?;
            self.app.settings.put(prefs);
            picked
        } else {
            menu.saved(&prefs.list_prefs)
        };
        let (name, direction) = menu.all[now.order as usize];
        let way = way_name(sort_way(direction, now.reversed));
        let all: Vec<_> = menu.all.iter().map(|s| s.0).collect();
        Ok(packed(&json!({ "name": name, "reversed": now.reversed, "way": way, "all": all })))
    }

    /// The decades list's order while it runs the other way or not (`reversed`, the page's own state: nothing
    /// is kept), as [`Self::collection_order`] gives one: `{ name, reversed, way, all }`. With `pick`, the
    /// order after that tap (`browse::sort_picked`): the one order turned around. Read the list with
    /// `{ kind: "decades", sort: name, reversed }`.
    pub fn decade_order(&self, reversed: bool, pick: Option<String>) -> Result<Vec<u8>, JsValue> {
        use nori_core::browse::{decade_sort_direction, decade_sorts, sort_picked, sort_way, DecadeSort, SortDirection, SortPick};
        let sorts = decade_sorts();
        let (mut sort, mut reversed) = (sorts[0], reversed);
        if let Some(picked) = pick {
            let at = sorts.iter().position(|s| s.name() == picked).ok_or_else(|| error(format!("no decades order {picked}")))?;
            let now = SortPick { order: 0, reversed };
            sort = sorts[at];
            reversed = sort_picked(now, at as u32, decade_sort_direction(sort) != SortDirection::Shuffled).reversed;
        }
        let way = way_name(sort_way(decade_sort_direction(sort), reversed));
        let all: Vec<_> = sorts.into_iter().map(DecadeSort::name).collect();
        Ok(packed(&json!({ "name": sort.name(), "reversed": reversed, "way": way, "all": all })))
    }

    /// Whether `name` and `url`, as typed, make a radio station (`browse::radio_can_add`).
    pub fn station_ready(&self, name: String, url: String) -> bool {
        nori_core::browse::radio_can_add(name, url.trim().into())
    }

    /// Positions of the decades that Find `query` keeps (`browse::decade_matches`), in their order: `starts`
    /// (each decade's first year) and `labels` (the name the page shows for each, as `W.decade`).
    pub fn matching_decades(&self, starts: &[u8], labels: &[u8], query: String) -> Result<Vec<u8>, JsValue> {
        let starts: Vec<u32> = unpack(starts)?;
        let labels: Vec<String> = unpack(labels)?;
        let kept: Vec<u32> = (0..starts.len()).filter(|&i| nori_core::browse::decade_matches(starts[i], labels.get(i).map_or("", String::as_str), &query)).map(|i| i as u32).collect();
        Ok(packed(&kept))
    }

    /// The views a genre's or a decade's page holding `summary` (`{ albums, artists, songs }` as its read
    /// gives it) offers (`browse::songs_views`; none: its songs alone), and the one it shows
    /// (`browse::songs_view_shown`): the one left on any such page, else its songs. With `pick`, that one,
    /// kept for the next time (`browse::songs_view_kept`). `{ views, shown }`.
    pub fn songs_view(&self, summary: &[u8], pick: Option<String>) -> Result<Vec<u8>, JsValue> {
        use nori_core::browse::{songs_view_kept, songs_view_saved, songs_view_shown, songs_views, ScopeSummary};
        #[derive(serde::Deserialize)]
        struct Counts {
            albums: u32,
            artists: u32,
            songs: u32,
        }
        let Counts { albums, artists, songs } = unpack(summary)?;
        let summary = ScopeSummary { albums, artists, songs, ..Default::default() };
        let mut prefs = self.app.settings.current().unwrap_or_default();
        let saved = match pick {
            Some(name) => {
                let view = songs_view(&name)?;
                let kept = songs_view_kept(view);
                prefs.list_prefs.insert(kept.key, kept.value);
                self.app.settings.put(prefs);
                view
            }
            None => songs_view_saved(prefs.list_prefs),
        };
        let views: Vec<&str> = songs_views(&summary).iter().map(|v| v.name()).collect();
        Ok(packed(&json!({ "views": views, "shown": songs_view_shown(saved, &summary).name() })))
    }

    /// A genre's or a decade's page (`page` as its read asks for it: `{ kind: "genre", name }` or `{ kind:
    /// "decade", start }`) as it opens with an offline index, before its read: what its lists are locked to
    /// (`browse::genre_scope`, `decade_scope`) and the view such pages were left on (`browse::songs_view_saved`),
    /// so it stands as it will rather than as an album's page until its answer. `null` without an index: it
    /// lists its songs alone.
    pub fn scope_opening(&self, page: &[u8]) -> Result<Vec<u8>, JsValue> {
        #[derive(serde::Deserialize)]
        #[serde(tag = "kind", rename_all = "lowercase")]
        enum Page {
            Genre { name: String },
            Decade { start: u32 },
        }
        if self.client().is_none() || !self.rules().indexed {
            return Ok(packed(&()));
        }
        let scope = match unpack(page)? {
            Page::Genre { name } => nori_core::browse::genre_scope(name),
            Page::Decade { start } => nori_core::browse::decade_scope(start),
        };
        let shown = nori_core::browse::songs_view_saved(self.app.settings.current().unwrap_or_default().list_prefs);
        Ok(packed(&json!({ "scope": scope, "shown": shown.name() })))
    }

    /// Fold the open picker's labels once, then only the text typed into it.
    pub fn choice_keys(&self, labels: Vec<String>) -> Vec<String> {
        labels.iter().map(|s| nori_core::browse::choice_key(s)).collect()
    }

    /// Whether a filter's value picker of `labels` offers a search (`browse::filter_search_offered`), and the
    /// values `query` keeps, by position (`browse::filter_value_matches`): `{ offered, kept }`.
    pub fn filter_values(&self, labels: Vec<String>, query: String) -> Vec<u8> {
        let offered = nori_core::browse::filter_search_offered(labels.len() as u32);
        packed(&json!({ "offered": offered, "kept": nori_core::browse::matching_choices(labels, &query) }))
    }

    /// Whether a list of `songs` songs offers a filter (`pages::filter_offered`).
    pub fn filter_offered(&self, songs: u32, filtering: bool) -> bool {
        nori_core::pages::filter_offered(songs, filtering)
    }

    /// Where each artist's shelf starts among `albums` (in the Artist order: `browse::artist_rows`).
    pub fn artist_rows(&self, albums: &[u8]) -> Result<Vec<u8>, JsValue> {
        let albums: Vec<nori_core::Album> = unpack(albums)?;
        Ok(packed(&nori_core::browse::artist_rows(albums)))
    }

    /// The rows `filter` keeps, by position. The page sends `rows` (each a list of fields) once per list. A
    /// replacement worker or an evicted list asks for them again by returning None.
    pub fn filter_rows(&self, id: u32, rows: Option<Vec<u8>>, filter: String) -> Result<Option<Vec<u8>>, JsValue> {
        let uploaded = rows.map(|rows| unpack(&rows).map(nori_core::pages::TextIndex::new)).transpose()?;
        let mut filters = self.filters.borrow_mut();
        let held = filters.iter().position(|(key, _)| *key == id).and_then(|at| filters.remove(at));
        let Some(index) = uploaded.or(held.map(|(_, index)| index)) else { return Ok(None) };
        let kept = packed(&index.matching(&filter));
        filters.push_back((id, index));
        // Enough for the six shelves on All, with room for a page transition.
        if filters.len() > 8 {
            filters.pop_front();
        }
        Ok(Some(kept))
    }

    pub fn filter_drop(&self, id: u32) {
        self.filters.borrow_mut().retain(|(key, _)| *key != id);
    }

    /// The rows to read for Home, each with how it is drawn (`browse::home_shapes`). Renew the random draws of
    /// an earlier session or day.
    pub fn home_rows(&self) -> Vec<u8> {
        let Some(client) = self.client() else { return packed(&[(); 0]) };
        client.random_draws_renewed();
        let rows = client.home_rows();
        let shapes = nori_core::browse::home_shapes(rows.clone());
        packed(&names(rows).into_iter().zip(names(shapes)).collect::<Vec<_>>())
    }

    /// The shelf when offset is omitted, otherwise a page of the full row.
    pub async fn home_row_page_showing(&self, row: String, offset: Option<u32>, shown: js_sys::Function) -> Result<Option<bool>, JsValue> {
        let client = self.require_client()?;
        let row = client.home_rows().into_iter().find(|r| format!("{r:?}") == row).ok_or_else(|| error(format!("no home row {row}")))?;
        pages::home_row_page(&client, row, offset, |bytes| send_bytes(&shown, bytes)).await
    }

    /// Home's "For you" (`pages::mixes`), on the season's paper for the date, zone and `system_dark` as
    /// for [`Nori::theme`]: at once with `warm` false, brought up to date with it true.
    pub async fn mixes(&self, warm: bool, month: u32, day: u32, zone: String, system_dark: bool) -> Vec<u8> {
        let prefs = self.app.settings.current().unwrap_or_default();
        let Some(client) = self.client().filter(|_| self.rules().mixes) else { return packed(&[(); 0]) };
        let south = nori_look::theme::southern(&zone);
        let paper = |dark| nori_core::settings::season_palette(prefs.season, prefs.theme, dark, month, day, south);
        let papers = pages::Papers { light: paper(false), dark: paper(true), dark_theme: prefs.theme.is_dark(system_dark) };
        pages::mixes(&client, warm, prefs.taste_model, &papers).await
    }

    /// Mix `id`'s page (`pages::mix`), `shown` handed it as it is stored first.
    pub async fn mix_page_showing(&self, id: String, shown: js_sys::Function) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        pages::mix(&client, id, |bytes| send_bytes(&shown, bytes)).await
    }

    /// Draws mix `id` again, whose page is to be read anew after.
    pub async fn mix_redraw(&self, id: String) {
        if let Some(client) = self.client() {
            client.mix_ensure(id, true).await;
        }
    }

    /// What the profile plays from, as a bug report says it (`Core::source_report`); empty before one is open.
    pub fn source_report(&self) -> String {
        self.client().map(|c| c.core().source_report()).unwrap_or_default()
    }

    /// A new bug report about `crash`, a worker's before this one, in the `browser` (its user agent)
    /// (`report::crash_issue_link`).
    pub fn crash_issue_link(&self, browser: String, crash: String) -> String {
        let version = format!("{} (web)", env!("CARGO_PKG_VERSION"));
        nori_core::report::crash_issue_link(version, format!("Web on {browser}"), self.source_report(), crash)
    }

    /// The Library page's sections a browser has, in their order (`browse::library_sections_shown`), by
    /// name: its chips (All first where the page has it) and its places (`Favourites`, `History`).
    pub fn library_sections(&self) -> Vec<u8> {
        use nori_core::settings::LibrarySection::*;
        let shown = nori_core::browse::library_sections_shown(self.rules().sections);
        let places = [History].into_iter().filter(|s| self.rules().sections.contains(s));
        let drawn = shown.into_iter().filter(|s| matches!(s, All | Albums | Artists | Songs | Playlists | Genres | Decades | Folders | Radio | Favourites)).chain(places);
        packed(&names(drawn))
    }

    /// What the queue's head offers, in order (`menus::queue_actions`), by name, for a queue of which `songs`
    /// songs can go into a playlist and `upcoming` follow the one playing; `guest`: a jam guest's.
    pub fn queue_actions(&self, songs: u32, upcoming: u32, guest: bool) -> Vec<u8> {
        packed(&names(nori_core::menus::queue_actions(songs, upcoming, self.rules().playlists, guest)))
    }

    /// What the head of a page's song list offers, in order (`menus::page_actions`), by name, for `kind`
    /// (`Album`, `Artist`, `Playlist`) with `songs` songs; `id`: the artist's or the playlist's; `imported`: the
    /// playlist follows the link it was imported from; `shareable`: the page is a server's album or playlist,
    /// which the server may share. A browser keeps no downloads.
    pub fn page_actions(&self, kind: String, songs: u32, id: Option<String>, imported: Option<bool>, shareable: Option<bool>) -> Result<Vec<u8>, JsValue> {
        use nori_core::menus::{artist_mix_offered, page_actions, playlist_page, PageKind};
        let kind = match kind.as_str() {
            "Album" => PageKind::Album,
            "Artist" => PageKind::Artist,
            "Playlist" => playlist_page(id.as_deref().unwrap_or_default(), imported.unwrap_or(false)),
            _ => return Err(error(format!("no page {kind}"))),
        };
        let rules = self.rules();
        let mix = kind == PageKind::Artist && id.is_some_and(|id| artist_mix_offered(&rules, &id));
        let shares = rules.share_pages && shareable.unwrap_or(false);
        Ok(packed(&names(page_actions(kind, songs, 0, 0, false, mix, shares))))
    }

    /// The core's motion (`stage::stage`): `{ quickLoadMs, sheenMs, moveMs, moveEase, fadeMs, fadeOutMs,
    /// pageMs, pageEase, pageShift }`. How soon a reading page's placeholders show and one pass of their
    /// shimmer; a move from rest; something appearing, and going; a change of page. Eases are a cubic
    /// Bézier's control points.
    pub fn motion(&self) -> Vec<u8> {
        let s = nori_core::stage::stage();
        packed(&json!({
            "quickLoadMs": s.quick_load_ms,
            "sheenMs": s.sheen_ms,
            "moveMs": s.move_ms,
            "moveEase": s.move_ease,
            "fadeMs": s.fade_ms,
            "fadeOutMs": s.fade_out_ms,
            "pageMs": s.page_ms,
            "pageEase": s.page_ease,
            "pageShift": s.page_shift,
        }))
    }

    /// What page `page` (a `sketch::Reading` by name) shows while it reads, its head shown already when
    /// `known` (`sketch::sketch`): `[{ part, art }]`, each by name.
    pub fn sketch(&self, page: String, known: bool) -> Result<Vec<u8>, JsValue> {
        use nori_core::sketch::{sketch, Sketch};
        let part = |s: Sketch| {
            let (part, art) = match s {
                Sketch::Head { art } => ("Head", art),
                Sketch::Shelf { art } => ("Shelf", art),
                Sketch::Grid { art } => ("Grid", art),
                Sketch::Rows { art } => ("Rows", art),
            };
            json!({ "part": part, "art": format!("{art:?}") })
        };
        Ok(packed(&sketch(reading(&page)?, known).into_iter().map(part).collect::<Vec<_>>()))
    }

    /// What row `index` of a playlist of `songs` songs offers to change, in order (`menus::playlist_edits`),
    /// by name; nothing unless the account may change it, and no moves unless its rows show in its own order
    /// (`own_order`).
    pub fn playlist_edits(&self, index: u32, songs: u32, editable: bool, own_order: bool) -> Vec<u8> {
        packed(&names(nori_core::menus::playlist_edits(index, songs, editable, own_order)))
    }

    /// The order `playlist`'s songs show in (`browse::playlist_song_order_saved`), and with `pick` that order
    /// picked (the same again turned around: `browse::playlist_song_order_picked`) and kept for the playlist.
    /// `songs` is its own list, each song with the fields its read gave. `{ name, reversed, own, way,
    /// all, places }`: `places` the rows of `songs` in the order shown, `all` the orders offered, by name.
    pub fn playlist_song_order(&self, playlist: &[u8], songs: &[u8], pick: Option<String>) -> Result<Vec<u8>, JsValue> {
        use nori_core::browse::{playlist_song_order_kept, playlist_song_order_picked, playlist_song_order_saved, playlist_song_sort_direction, playlist_songs_ordered, sort_way, PlaylistSongSort};
        let playlist: nori_core::Playlist = unpack(playlist)?;
        let songs: Vec<nori_core::Song> = unpack(songs)?;
        let mut prefs = self.app.settings.current().unwrap_or_default();
        let mut order = playlist_song_order_saved(prefs.list_prefs.clone(), playlist.clone());
        if let Some(name) = pick {
            let sort = PlaylistSongSort::of_name(&name).ok_or_else(|| error(format!("no playlist order {name}")))?;
            order = playlist_song_order_picked(order, sort);
            let kept = playlist_song_order_kept(playlist, order);
            prefs.list_prefs.insert(kept.key, kept.value);
            self.app.settings.put(prefs);
        }
        let way = way_name(sort_way(playlist_song_sort_direction(order.sort), order.reversed));
        let shown = playlist_songs_ordered(songs, order);
        let all: Vec<_> = shown.sorts.iter().map(|s| s.name()).collect();
        Ok(packed(&json!({ "name": order.sort.name(), "reversed": order.reversed, "own": order.is_own(), "way": way, "all": all, "places": shown.places })))
    }

    /// The language the page speaks, the setting resolved against the browser's `system_locale`
    /// (`Language::resolve`), with its plural categories by count (`settings::plural_table`, lowercase):
    /// `{ tag, plurals }`.
    pub fn language(&self, system_locale: String) -> Vec<u8> {
        use nori_core::settings::{plural_table, PluralCategory};
        let tag = self.app.settings.current().unwrap_or_default().language.resolve(&system_locale);
        let plurals: Vec<&str> = plural_table(tag)
            .into_iter()
            .map(|c| match c {
                PluralCategory::One => "one",
                PluralCategory::Few => "few",
                PluralCategory::Many => "many",
                PluralCategory::Other => "other",
            })
            .collect();
        packed(&json!({ "tag": tag, "plurals": plurals }))
    }

    /// The settings `names` (comma separated) as `{ name: value }`.
    pub fn settings(&self, names: String) -> Vec<u8> {
        let prefs = self.app.settings.current().unwrap_or_default();
        let v: serde_json::Map<String, Value> = names.split(',').filter_map(|n| Some((n.to_string(), Value::String(nori_core::settings_model::value_of(&prefs, n)?)))).collect();
        packed(&Value::Object(v))
    }

    /// The settings pages a browser has for the profile open, by name (`settings_pages`).
    pub fn settings_pages(&self) -> Vec<u8> {
        let pages = settings_pages::pages(SettingsClient::Web, &self.rules().settings);
        packed(&names(pages))
    }

    /// About's facts: the version, and what the web client is made of that is not nori's, by group (`core`,
    /// `web`, `data`): `{ version, credits: [{ group, list: [{ name, what, copyright, licence, file }] }] }`,
    /// `file` naming the license text bundled with the page (null for a service).
    pub fn about(&self) -> Vec<u8> {
        use nori_core::credits::{client_credits, core_credits, data_credits, CreditClient::Web};
        let list = |credits: Vec<nori_core::credits::Credit>| -> Vec<Value> {
            credits.into_iter().map(|c| json!({ "name": c.name, "what": c.what, "copyright": c.copyright, "licence": c.licence, "file": c.file })).collect()
        };
        let groups = [("core", core_credits(Web)), ("web", client_credits(Web)), ("data", data_credits(Web))];
        packed(&json!({
            "version": env!("CARGO_PKG_VERSION"),
            "credits": groups.into_iter().map(|(group, credits)| json!({ "group": group, "list": list(credits) })).collect::<Vec<_>>(),
        }))
    }

    /// The plugins nori's own repo lists, each with what stops it in a browser (`web_fit`; `proxied`: this
    /// page's server carries a plugin's requests), how it stands against `installed` (`[{ id, version,
    /// held, fromFile }]`) and its versions of this API, newest first: `[{ id, name, about, icon, readme,
    /// source, category, versions: [{ version, released, url, sha256, key, signature }], state, waiting, fit }]`.
    pub async fn plugin_offers(&self, proxied: bool, installed: &[u8]) -> Result<Vec<u8>, JsValue> {
        let installed: Vec<PluginHere> = unpack(installed)?;
        let from = nori_plugin_index::OFFICIAL;
        let at = |url: &str| nori_plugin_index::resolved(from, url);
        let answer = fetch::fetch(nori_core::transport::Exchange { url: nori_plugin_index::OFFICIAL.into(), timeout_ms: 15_000, ..Default::default() }).await.map_err(error)?;
        if !(200..=299).contains(&answer.status) {
            return Err(error(format!("HTTP {}", answer.status)));
        }
        let index = nori_plugin_index::parse(&answer.body).map_err(error)?;
        let offers: Vec<Value> = index
            .plugins
            .iter()
            .map(|l| {
                let mut versions: Vec<_> = l.versions.iter().filter(|v| nori_plugin_index::section::runs(v.api)).collect();
                versions.sort_by_cached_key(|v| std::cmp::Reverse(nori_plugin_index::version_numbers(&v.version)));
                let here = installed.iter().find(|h| h.id == l.id);
                let update = here.is_some_and(|h| !h.from_file && versions.first().is_some_and(|v| nori_plugin_index::older(&h.version, &v.version)));
                let state = match (here, update) {
                    (None, _) => "New",
                    (_, true) => "Update",
                    _ => "Installed",
                };
                let listed: Vec<Value> = versions
                    .iter()
                    .map(|v| json!({ "version": v.version, "released": v.released, "url": at(&v.url), "sha256": v.sha256.to_ascii_lowercase(), "key": v.key, "signature": v.signature }))
                    .collect();
                let category = nori_plugin_index::section::CATEGORIES[nori_plugin_index::section::category_named(l.category.as_deref()) as usize];
                json!({ "id": l.id, "name": l.name, "about": l.about, "icon": l.icon.as_deref().map(at), "readme": l.readme.as_deref().map(at), "source": l.source, "category": category, "versions": listed, "state": state, "waiting": update && here.is_some_and(|h| !h.held), "fit": nori_plugin_index::web_fit(l, proxied) })
            })
            .collect();
        Ok(packed(&offers))
    }

    /// The plugins' categories in the order a client shows their pages (`section::CATEGORIES`), as MessagePack.
    pub fn plugin_categories(&self) -> Vec<u8> {
        packed(&nori_plugin_index::section::CATEGORIES.to_vec())
    }

    /// The ids of `offers` (`[{ id, name, about }]`) whose name or about holds `query`, by name.
    pub fn plugin_found(&self, offers: &[u8], query: String) -> Result<Vec<u8>, JsValue> {
        let offers: Vec<PluginNamed> = unpack(offers)?;
        let found = nori_plugin_index::found(offers, &query, |o: &PluginNamed| &o.name, |o| o.about.as_deref());
        Ok(packed(&found.into_iter().map(|o| o.id).collect::<Vec<_>>()))
    }

    /// `markdown` as the blocks a page draws (`readme::Block`).
    pub fn plugin_readme(&self, markdown: String) -> Result<Vec<u8>, JsValue> {
        Ok(packed(&nori_plugin_index::readme::blocks(&markdown)))
    }

    /// Why package `pack` doesn't install as `listed` (`package::Listed` as MessagePack): `NotListed` or
    /// `Signature`; empty when it may (`package::checked`).
    pub fn plugin_check(&self, pack: Vec<u8>, listed: &[u8]) -> Result<String, JsValue> {
        let listed: nori_plugin_index::package::Listed = unpack(listed)?;
        Ok(nori_plugin_index::package::checked(&pack, &listed).err().map(|r| format!("{r:?}")).unwrap_or_default())
    }

    /// What the plugins fill of Home and Search now, as MessagePack (`companions::Slots`): said whenever that, or a row
    /// of one that fills Home, changes. The search shown without the groups that went, as `search_typed` gives
    /// it; null when it stays.
    pub fn plugin_slots(&self, slots: &[u8]) -> Result<Vec<u8>, JsValue> {
        self.companions.fill(unpack(slots)?);
        let without = self.client().and_then(|client| Some(pages::search_view(&client, self.search.plugins_changed(client.clone())?)));
        Ok(without.unwrap_or_else(|| packed(&())))
    }

    /// What a plugin found for call `id` (`pluginAsk`), `[[kind, id]]` as MessagePack; null when its call failed.
    pub fn plugin_items(&self, id: u32, items: &[u8]) -> Result<(), JsValue> {
        self.companions.found(id, companions::items(items).map_err(error)?);
        Ok(())
    }

    /// The plugins' shelves on Home, in their places among its rows (`pages::HomeFeed`): as kept, then again
    /// each time a plugin brings another.
    pub async fn home_feed_showing(&self, shown: js_sys::Function) -> Result<Vec<u8>, JsValue> {
        let client = self.require_client()?;
        pages::home_feed(&client, shown).await
    }

    /// The addresses `server` among a plugin's hosts reaches: the open profile's (`settings::server_urls`).
    pub fn plugin_server_urls(&self) -> Vec<String> {
        let prefs = self.app.settings.current().unwrap_or_default();
        nori_core::settings::server_urls(&prefs.servers, &prefs.active_server_id)
    }

    /// Whether a version signed by `key` may replace a plugin that pinned `pinned` (empty: none), as
    /// `package::admits` says.
    pub fn plugin_admits(&self, pinned: String, key: String) -> bool {
        fn some(s: &str) -> Option<&str> {
            (!s.is_empty()).then_some(s)
        }
        nori_plugin_index::package::admits(some(&pinned), some(&key))
    }

    /// A package's `plugin.wasm` and English strings as the page installs it (`WebPlugin`, as MessagePack).
    pub fn plugin_read(&self, component: Vec<u8>, strings: String, proxied: bool, imports: Vec<String>) -> Result<Vec<u8>, JsValue> {
        let plugin = nori_plugin_index::read_web_plugin(&component, &strings, proxied, &imports).map_err(error)?;
        Ok(packed(&plugin))
    }

    /// The standing of a plugin installed over one with standing `had` (`{ on, held, place }` as MessagePack;
    /// empty for a new plugin, placed at `next_place`), as MessagePack (`standing::installed_over`).
    pub fn plugin_installed_over(&self, had: &[u8], next_place: u32) -> Result<Vec<u8>, JsValue> {
        let had = (!had.is_empty()).then(|| unpack(had)).transpose()?;
        Ok(packed(&nori_plugin_index::standing::installed_over(had, next_place, true)))
    }

    /// Settings page `name` as a browser draws it: `[{ id, rows: [row] }]`, each row `{ item, shown,
    /// enabled, depth }` with `item` `{ kind: "setting", name, type, options, min, max, value, chips }`
    /// or `{ kind: "note", note }`. Words are the page's.
    pub fn settings_page(&self, name: String) -> Result<Vec<u8>, JsValue> {
        let page = SettingsPage::ALL.into_iter().find(|p| format!("{p:?}") == name).ok_or_else(|| error(format!("no settings page {name}")))?;
        let client = self.client();
        let core = client.as_ref().map(|c| c.core());
        let lyrics_bytes = core.map_or(0, |c| c.lyrics_cache_bytes().max(0));
        let unsent = client.as_ref().and_then(|c| c.unsent().ok());
        let facts = settings_pages::PageFacts {
            parts: self.rules().settings,
            lyrics_bytes,
            unsent_waiting: unsent.as_ref().map_or(0, |u| u.waiting),
            unsent_dropped: unsent.as_ref().map_or(0, |u| u.dropped),
            ..Default::default()
        };
        let stored = Stored { lyrics: lyrics_bytes, index: core.map_or(0, |c| c.database_bytes()) };
        // A browser has no DAC to play bit-perfect on.
        let (page, eq_status) = self.app.settings.prefs(|p| (settings_pages::page(page, SettingsClient::Web, p, &facts), nori_core::settings_model::eq_status(p, false)));
        let sections: Vec<Value> = page
            .iter()
            .map(|sec| json!({ "id": format!("{:?}", sec.id), "rows": sec.rows.iter().filter_map(|r| settings_row(r, &stored, eq_status)).collect::<Vec<_>>() }))
            .collect();
        Ok(packed(&sections))
    }

    /// Clears the lyrics found online (`Core::lyrics_cache_clear`).
    pub fn clear_lyrics(&self) {
        if let Some(c) = self.client() {
            c.core().lyrics_cache_clear();
        }
    }

    /// Song `song`'s menu (as a page read it), most used first (`menus::song_menu`): `{ items: [{ action,
    /// place, enabled, more, on, id, name, named }], quality }`, `quality` the song's format ("FLAC 16/44.1"). `player`: opened from the player, showing `lyrics`. `page` and `id`: the
    /// page it is opened on (its address, `album` and its id), whose own album or artist it does not offer.
    pub fn menu(&self, song: &[u8], player: bool, lyrics: bool, page: String, id: String) -> Result<Vec<u8>, JsValue> {
        use nori_core::menus::{song_menu, SongDownload, SongMenuItem};
        use nori_core::{OriginKind, PageOrigin};
        let song: nori_core::Song = unpack(song)?;
        #[cfg(feature = "engine")]
        let song = self.with(|h| h.song_shown(song.clone())).unwrap_or(song);
        let rules = self.rules();
        let on = match page.as_str() {
            "album" => Some(PageOrigin::new(OriginKind::Album, id)),
            "artist" => Some(PageOrigin::new(OriginKind::Artist, id)),
            _ => None,
        };
        #[derive(serde::Serialize)]
        struct Menu {
            items: Vec<SongMenuItem>,
            quality: Option<String>,
        }
        let quality = nori_core::numbers::quality(&song.suffix, song.bit_depth, song.sampling_rate, song.bit_rate);
        #[cfg(feature = "engine")]
        let original = player && self.with(|h| !h.guest && h.elsewhere().is_none() && h.client.original_available(nori_core::Keyed::key(&song))).unwrap_or(false);
        let starred = song.starred;
        let items = song_menu(song, starred, false, SongDownload::None, player, lyrics, rules.stars, rules.account, rules.shares, rules.playlists, false, rules.radio, self.guest(), on);
        #[cfg(feature = "engine")]
        let items = if original { nori_core::menus::offer_original(items) } else { items };
        Ok(packed(&Menu { items, quality }))
    }
}

/// What this browser keeps, bytes: the lyrics found online, and the database holding them and the
/// library index.
struct Stored {
    lyrics: i64,
    index: i64,
}

/// The settings the queue offers (`settings_model::queue_settings`) as `modes`, those of the device playing it,
/// have them: `[{ name, options, value, on }]`.
fn queue_settings(modes: Option<nori_core::settings_model::QueueModes>) -> Vec<u8> {
    packed(&nori_core::settings_model::queue_settings(modes))
}

/// A settings row as the page draws it; None for a kind a browser never has. `stored` fills the row of what
/// is kept (`{ kind: "stored", total, parts: [{ part, share, size }] }`, `part` "lyrics" or "index", `share`
/// its part of the bar); an action's `size` is what it clears. Sizes are worded by `numbers::bytes`.
fn settings_row(r: &settings_pages::SettingsRow, stored: &Stored, eq_status: nori_core::settings_model::EqStatus) -> Option<Value> {
    use settings_pages::{RowItem, SettingsAction};
    let size = |b: i64| nori_core::numbers::bytes(b, nori_core::numbers::POINT);
    let item = match &r.item {
        RowItem::Setting { name, control } => {
            let mut item = json!(control);
            item["kind"] = json!("setting");
            item["name"] = json!(name);
            item
        }
        RowItem::Note { note } => json!({ "kind": "note", "note": format!("{note:?}") }),
        RowItem::Link { to: settings_pages::SettingsLink::Equalizer } => json!({ "kind": "link", "to": "equalizer", "eqStatus": format!("{eq_status:?}") }),
        RowItem::Link { to: settings_pages::SettingsLink::HomeRows } => json!({ "kind": "link", "to": "home-rows" }),
        RowItem::HomeRow { row, on } => json!({ "kind": "homeRow", "row": format!("{row:?}"), "name": row.name(), "on": on }),
        RowItem::Stored => {
            let total = stored.lyrics + stored.index;
            let part = |part: &str, b: i64| json!({ "part": part, "share": b as f64 / total.max(1) as f64, "size": size(b) });
            json!({ "kind": "stored", "total": size(total), "parts": [part("lyrics", stored.lyrics), part("index", stored.index)] })
        }
        RowItem::Unsent { waiting, dropped } => json!({ "kind": "unsent", "waiting": waiting, "dropped": dropped }),
        RowItem::Action { action: SettingsAction::ClearLyrics } => json!({ "kind": "action", "action": "ClearLyrics", "size": size(stored.lyrics) }),
        RowItem::Link { to: settings_pages::SettingsLink::YourDevices } => json!({ "kind": "link", "to": "devices" }),
        _ => return None,
    };
    Some(json!({ "item": item, "shown": r.shown, "enabled": r.enabled, "depth": r.depth }))
}

/// Without the engine: the core alone, for the library.
#[cfg(not(feature = "engine"))]
#[wasm_bindgen]
impl Nori {
    fn enter(&self, profile: SavedServer) -> Result<(), JsValue> {
        self.leave();
        let core = nori_core::Core::new(db(), nori_core::settings::server_db_id(&profile.id), self.app.clone()).map_err(|e| unopened(&profile, e.unopened(), e))?;
        core.use_kinds(self.kinds());
        core.configure_profile(profile.clone()).map_err(|e| unopened(&profile, e.unopened(), e))?;
        let transport: Arc<dyn nori_core::transport::Transport> = Arc::new(Fetch(()));
        let cover_net = nori_core::covers::CoverNet::new();
        let servers = self.app.settings.prefs(|p| p.servers.clone());
        for source in nori_core::settings::group_members(servers, profile.clone()) {
            let _ = core.clone().open_source(db(), source, transport.clone(), cover_net.clone());
        }
        core.watch_rules(Some(self.ruled.clone()));
        let client = Client::new(core, transport, cover_net);
        client.set_profile(nori_core::net_profile(&profile));
        client.clone().identify_synced_accounts(self.sync.clone());
        *self.client.borrow_mut() = Some(client);
        Ok(())
    }

    fn client(&self) -> Option<Arc<Client>> {
        self.client.borrow().clone()
    }

    fn leave(&self) {
        *self.client.borrow_mut() = None;
        self.indexing.replace(Default::default());
        // One profile's answers are not another's.
        self.search.typed(String::new());
    }

    /// The core module opens no guest's profile, so nothing is left behind.
    fn leave_for(&self, _next: Option<&SavedServer>) {
        self.leave();
    }

    /// The profile's: the core module opens no guest's profile.
    fn rules(&self) -> ProfileRules {
        self.client().map_or_else(ProfileRules::default, |c| c.core().rules())
    }

    fn guest(&self) -> bool {
        false
    }

    /// The core module opens no session: the profile in use opens again instead.
    fn saved_in_session(&self, _id: &str) -> bool {
        false
    }

    /// The queue's settings, as [`Nori::queue_settings`] in the player: this browser's.
    pub fn queue_settings(&self) -> Vec<u8> {
        queue_settings(Some(self.app.settings.prefs(nori_core::settings_model::queue_modes)))
    }

    /// Sets AutoMix or autofill, this browser's.
    pub fn queue_setting(&self, name: String, value: String) {
        self.setting(name, value);
    }

    /// Sets a setting by name; false if there is no such setting.
    pub fn setting(&self, name: String, value: String) -> bool {
        let Some(c) = self.app.settings.edit_by_name(&name, &value) else { return false };
        if c.server {
            if let (Some(client), Some(s)) = (self.client(), c.prefs.active_server()) {
                client.set_profile(nori_core::net_profile(s));
            }
        }
        true
    }

    /// What the plugins on override: `[[key, value]]`, as text.
    pub fn plugin_overrides(&self, overrides: &[u8]) -> Result<(), JsValue> {
        let overrides = unpack(overrides)?;
        self.app.settings.set_layer(nori_core::overrides::Layer { overrides, ..self.app.settings.layer() });
        Ok(())
    }
}

/// `label`, or for a profile without one what its plugin is called.
fn or_plugin(label: String, p: &SavedServer) -> String {
    if label.is_empty() { nori_core::settings::plugin_called_ref(p).unwrap_or_default() } else { label }
}

/// A saved profile's row as the profile lists show it: `{ id, kind, label, user, host, icon, letter,
/// picture, own, account, on }`, `picture` the picture its circle shows (null: none): the name of the one
/// picked for it, or the address of its account's (`account`) in the letter's place. `own` is the name of the
/// one picked for it, shown or not, and `on` when it is `active`.
fn profile_row(p: &SavedServer, active: &str) -> Value {
    /// A circle at 3x: the size an account's picture is asked at.
    const MARK_PX: u32 = 144;
    use nori_core::settings::ProfileIcon;
    // A browser runs no plugins, so a plugin's own name comes with the profile. nori's own kinds the page names.
    let named = or_plugin(nori_core::settings::label(&p.name, &p.url), p);
    let letter = nori_core::settings::profile_letter_for(p, &named);
    let account = nori_core::covers::profile_picture(String::new(), SavedServer { icon: ProfileIcon::Letter, ..p.clone() }, MARK_PX);
    let picture = match p.icon {
        ProfileIcon::Picture => p.own_picture.as_ref(),
        ProfileIcon::Letter => account.as_ref(),
        _ => None,
    };
    json!({ "id": p.id, "kind": p.kind.id(), "label": named, "user": p.user, "host": nori_core::settings::label("", &p.url), "server": nori_core::settings::server_called_ref(p), "icon": format!("{:?}", p.icon), "letter": letter, "picture": picture, "own": p.own_picture, "account": account, "on": p.id == active, "hidesSources": p.hides_sources })
}

/// A place a profile is put at, as the page has it: `{ group, before }`, `group` null among the listed.
fn place_json(to: &nori_core::settings::ProfilePlace) -> Value {
    match to {
        nori_core::settings::ProfilePlace::Group { group, before } => json!({ "group": group, "before": before }),
        nori_core::settings::ProfilePlace::Alone { before } => json!({ "group": null, "before": before }),
    }
}

/// The group `to` puts a profile into, if any.
fn place_group(to: &nori_core::settings::ProfilePlace) -> Option<&str> {
    match to {
        nori_core::settings::ProfilePlace::Group { group, .. } => Some(group),
        nori_core::settings::ProfilePlace::Alone { .. } => None,
    }
}

/// The place [`place_json`] wrote.
fn place(to: &[u8]) -> Result<nori_core::settings::ProfilePlace, JsValue> {
    #[derive(serde::Deserialize)]
    struct Place {
        group: Option<String>,
        before: Option<String>,
    }
    let Place { group, before } = unpack(to)?;
    Ok(match group {
        Some(group) => nori_core::settings::ProfilePlace::Group { group, before },
        None => nori_core::settings::ProfilePlace::Alone { before },
    })
}

/// A library filter as a page sends it (`browse::LibraryFilter`); None when it sends none.
fn library_filter(bytes: Option<Vec<u8>>) -> Result<Option<nori_core::browse::LibraryFilter>, JsValue> {
    bytes.as_deref().map(unpack).transpose()
}

/// A genre's or a decade's view by name (`browse::SongsView`).
fn songs_view(name: &str) -> Result<nori_core::browse::SongsView, JsValue> {
    nori_core::browse::SongsView::of_name(name).ok_or_else(|| error(format!("no songs view {name}")))
}

/// A `sketch::Reading` by name.
fn reading(page: &str) -> Result<nori_core::sketch::Reading, JsValue> {
    use nori_core::sketch::Reading;
    Ok(match page {
        "Home" => Reading::Home,
        "Albums" => Reading::Albums,
        "Artists" => Reading::Artists,
        "Songs" => Reading::Songs,
        "Playlists" => Reading::Playlists,
        "Favorites" => Reading::Favorites,
        "Genres" => Reading::Genres,
        "Album" => Reading::Album,
        "Artist" => Reading::Artist,
        "Playlist" => Reading::Playlist,
        "Mix" => Reading::Mix,
        "Grouped" => Reading::Grouped,
        "Search" => Reading::Search,
        _ => return Err(error(format!("no page {page}"))),
    })
}
