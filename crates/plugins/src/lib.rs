//! The plugin host. Plugins are WebAssembly components (`wit/`, the `nori:plugin` package), installed
//! under one folder, each in its own: its manifest, its wasm, its strings, its store and its compiled
//! code. With none enabled nothing here runs: no engine is made, and no file is read but the index,
//! each installed plugin's manifest and safe mode's marks (safe.rs).

#[cfg(feature = "ffi")]
uniffi::setup_scaffolding!();

mod app;
mod assets;
mod automix;
mod bluetooth;
mod cache;
mod cast;
mod casters;
pub mod convert;
mod deciders;
pub mod deep;
mod devices;
mod door;
mod hooks;
mod host;
mod kept;
mod lan;
mod lyrics;
mod manifest;
mod notification;
mod package;
mod pipes;
mod prepare;
mod readme;
mod receiver;
mod repo;
mod sink;
mod scrobbler;
pub(crate) mod runtime;
mod safe;
mod session;
mod stage;
mod slots;
mod sockets;
mod store;
#[cfg(feature = "testing")]
pub mod testing;
mod timers;
mod usb;
mod view;
mod wake;
mod worker;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub use app::{open, open_plugins, Client};
pub use bluetooth::{Bluetooth, BtDevice, BtFailure};
pub use devices::{controlled_on_output, next_noise, output_device, Battery, ControlledDevice, Noise};
pub use safe::{LastExit, SafeStart, Stopped};
pub use readme::ReadmeBlock;
pub use receiver::Receiver;
pub use repo::{offer_for, offer_of, offers_found, offers_to_update, plugin_display_name, provider_offers, repo_called, updates_waiting, AddedRepos, Looked, Offer, OfferState, Offers, Repo, RepoAdd, RepoFailure, RepoProblem, Updated, Version, OFFICIAL};
pub use slots::{menu_entry_shown, Artwork, InfoGroup, InfoLine, Items, MenuEntry, MenuError};
pub use view::{categories_shown, page_rows, pages_standing, row_on_device_page, PluginCard, PluginPreview, PluginRow};
pub use assets::{AssetLine, AssetState};
pub use usb::{UsbDevice, UsbFailure, UsbHid, UsbModel};
pub use cast::{Card, Cards, Media, ResolvedStream, Service, SongBytes, TxtEntry};
pub use hooks::Press;
pub use host::{Side, Value};
pub use kept::{KeptPlugin, KeptPlugins, PluginRestored, PluginReturn};
pub use lan::{Cast, CastButton, CastKind, CastLook, CastTarget};
#[cfg(feature = "testing")]
pub use lan::PeerWaits;
pub use sink::{Encoding, Lead, Sink};
pub use notification::{ButtonPress, NotificationButton};
pub use package::PackageId;
pub use manifest::{AssetSpec, Category, DeviceFilter, Glyph, GuestStreams, Hook, ItemKind, Manifest, MenuSpec, Permission, PipeGrant, Place, Refusal, RowKind, RowSpec, SignInCopy, Slot, SongLink, UsbFilter, WakeEvent, API, POINTS};
pub use session::{Control, Found, Library, Moment, Profile, Repeat, Route};
pub use wake::Command;
pub use runtime::{Host, LINKED};
pub use worker::{Parts, Worker};
pub use prepare::Songs;

/// What a call through a [`Worker`] runs on.
pub type Store = wasmtime::Store<Host>;
/// What such a call answers.
pub type CallResult<T> = wasmtime::Result<T>;

/// The plugin API's generated types and calls, for the core's side of an extension point.
pub mod wit {
    pub use crate::runtime::points::{lifecycle, provider};
    pub use crate::runtime::{library_index, provider_progress, receiver, types, Exports};
}

use nori_player::stage::StageSpec;
use nori_plugin_index::standing::{installed_over, Standing};
use serde::{Deserialize, Serialize};

/// An installed plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct Installed {
    pub manifest: Arc<Manifest>,
    pub enabled: bool,
    /// The repo it came from, which alone updates it; None when installed from a file.
    pub repo: Option<String>,
    /// Kept at its version: not updated.
    pub held: bool,
    /// Its author's key (hex), pinned by the first signed version installed: every later version must
    /// be signed by it. None while it has had no signed version.
    pub key: Option<String>,
    /// Turned off by safe mode, nori having stopped while calling it, and not turned on since.
    pub crashed: bool,
}

impl Installed {
    fn needs_api_update(&self) -> bool {
        !nori_plugin_index::section::runs(self.manifest.api)
    }

    /// Built for this API, and without the retired `onboard-eq`: no update brings that back, so it isn't retried.
    pub fn runs_here(&self) -> bool {
        !self.manifest.extends("onboard-eq") && !self.needs_api_update()
    }

    fn hears_songs(&self) -> bool {
        self.manifest.extends("preparation") || self.manifest.extends("automix")
    }

    fn active(&self, paused: &[String]) -> bool {
        self.enabled && self.runs_here() && !paused.contains(&self.manifest.id)
    }
}

/// The open profile's transport, which plugins' HTTP goes through; None before one is open.
pub(crate) type Transported = Arc<Mutex<Option<Arc<dyn nori_net::transport::Transport>>>>;

/// A plugin's sound stage maker, by its id.
type Made = (String, Arc<stage::Maker>);

/// The plugins in the user's order and which are on.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Index {
    #[serde(default)]
    plugin: Vec<IndexEntry>,
    /// Repos the user added (nori's own is always there).
    #[serde(flatten)]
    repos: AddedRepos,
    /// When updates were last looked for, device ms.
    #[serde(default)]
    checked_ms: i64,
}

/// The list of plugins installed, in the plugins' folder.
const INDEX: &str = "index.msgpack";
/// What the index is renamed to once it can't be read.
const DAMAGED: &str = "index.msgpack.damaged";

fn metadata<T: serde::de::DeserializeOwned>(path: &Path) -> std::io::Result<T> {
    use std::io::{Error, ErrorKind};
    match std::fs::read(path) {
        Ok(bytes) => rmp_serde::from_slice(&bytes).map_err(|e| Error::new(ErrorKind::InvalidData, e)),
        // A previous install may still be read-only or have run out of space during conversion.
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let bytes = std::fs::read(path.with_extension("json"))?;
            serde_json::from_slice(&bytes).map_err(|e| Error::new(ErrorKind::InvalidData, e))
        }
        Err(e) => Err(e),
    }
}

fn save_metadata(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    use std::io::Write;
    let bytes = rmp_serde::to_vec_named(value).map_err(std::io::Error::other)?;
    let part = path.with_extension("msgpack.part");
    let mut file = std::fs::File::create(&part)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(part, path)
}

impl Index {
    /// The plugins whose folders stand in `dir`, off, each with the repo its record names.
    fn found(dir: &std::path::Path) -> Index {
        let mut index = Index::default();
        for folder in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
            let Some(manifest) = std::fs::read(folder.join(package::MANIFEST)).ok().and_then(|m| Manifest::of_installed(&m)) else { continue };
            if folder.file_name().is_none_or(|n| n != manifest.id.as_str()) {
                continue;
            }
            let record = package::record(&folder);
            let repo = record.as_ref().and_then(|r| r.repo.clone());
            repo.iter().for_each(|url| index.repos.add(url));
            index.plugin.push(IndexEntry { id: manifest.id.clone(), enabled: false, repo, held: false, key: record.and_then(|r| r.package.key), crashed: false });
        }
        index
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IndexEntry {
    id: String,
    enabled: bool,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    held: bool,
    #[serde(default)]
    key: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    crashed: bool,
}

/// Whether a plugin is on once installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Turned {
    /// A new one turns on, an update keeps its being on.
    Usual,
    /// Off, new or not, from the moment it is in place: a restore turns it on itself, once its store is back.
    Off,
    /// An update: refused once its plugin was removed since it was looked for, else as [`Turned::Usual`].
    Refused,
}

#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct Plugins {
    pub(crate) dir: PathBuf,
    side: Arc<dyn Side>,
    installed: Mutex<Vec<Installed>>,
    /// The enabled sound stages' makers, made at first need and kept while the set is the same.
    stages: Mutex<Option<Arc<[Made]>>>,
    /// The enabled plugins' own instances, each made at its first call.
    workers: Arc<lan::Workers>,
    /// The open profile's receiver, revoked together with the provider's other workers.
    receiver: Mutex<std::sync::Weak<receiver::Active>>,
    /// What they hold on the LAN.
    lan: Arc<lan::Lan>,
    /// The pipes they hold open.
    pipes: Arc<pipes::Open>,
    pub(crate) transport: Transported,
    /// The repos the user added, as the index keeps them.
    repos: Mutex<AddedRepos>,
    /// When updates were last looked for, device ms.
    checked_ms: Mutex<i64>,
    /// When this run last looked for the update of a plugin that can't run here, device ms.
    stuck_looked_ms: std::sync::atomic::AtomicI64,
    /// The platform's Bluetooth, the devices connected and the links plugins hold.
    pub(crate) radio: Arc<bluetooth::Radio>,
    /// The platform's USB and the device a plugin has open.
    pub(crate) usb: Arc<usb::Bus>,
    /// Which plugin controls which connected device.
    pub(crate) controls: Arc<devices::Controls>,
    /// Whether the platform watches devices connecting (while an enabled plugin reaches devices, or
    /// hears outputs connect where the platform's Bluetooth tells of them).
    pub(crate) watching: Mutex<bool>,
    /// Whether the platform's Bluetooth is how this client hears output devices connect (the desktop's
    /// BlueZ; Android has its audio device callback).
    pub(crate) bluetooth_outputs: std::sync::atomic::AtomicBool,
    /// Told when an audio device connects, where the platform's Bluetooth tells of them
    /// ([`Plugins::hear_outputs_connect`]).
    pub(crate) output_connected: std::sync::RwLock<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// The app is away from the screen (Android's own report; every other client stays false).
    pub(crate) away: std::sync::atomic::AtomicBool,
    me: std::sync::Weak<Plugins>,
    /// The open profile's queue and library, the core's.
    library: std::sync::RwLock<Option<Arc<dyn Library>>>,
    pub(crate) live: hooks::Live,
    pub(crate) gate: Arc<timers::Gate>,
    pub(crate) timers: timers::Timers,
    /// Told when a lyric line's wake may have to let go.
    pub(crate) lyrics_changed: Arc<nori_tasks::Notify>,
    /// Where timers and lyric lines wait: made at the first that needs it.
    tasks: std::sync::OnceLock<Arc<dyn nori_tasks::Tasks>>,
    pub(crate) fetches: assets::Fetches,
    /// The wakes and commands the client was last told to keep.
    pub(crate) told: Mutex<(Vec<WakeEvent>, Vec<wake::Command>)>,
    /// The plugins hearing songs as they are read, made at first need while one is enabled.
    preparation: Mutex<Option<Arc<prepare::Preparation>>>,
    /// Finds the open profile's songs by id, for what plugins are handed of a song.
    songs: Arc<Mutex<Option<prepare::Songs>>>,
    /// Which plugin is being called, for the next start (safe.rs).
    marks: Arc<safe::Marks>,
    /// Why plugins are off at this start, until the client is told ([`Plugins::take_safe_start`]).
    safe_start: Mutex<Option<SafeStart>>,
    /// The plugins on that don't run at this start, the last one never having finished; each runs
    /// again once turned on.
    paused: Mutex<Vec<String>>,
    /// The notification's buttons last decided.
    buttons: notification::Decided,
    /// nori's own casters (DLNA, Chromecast), over the same LAN as a plugin's cast.
    casters: casters::Casters,
    /// Moves as what plugins put on Home does ([`Plugins::home_rev`]).
    home_rev: std::sync::atomic::AtomicU64,
}

/// `lock` taken, for a lock held while a plugin is compiled or started (the workers, the stages, the
/// preparation) or while the client is called (a throw on its platform is a panic here): a panic
/// there comes before the value is set, so a poisoned lock's value is whole.
pub(crate) fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Plugins {
    /// The plugins installed under `dir`, as its index lists them. One the last run stopped in a call
    /// of is turned off; a last start that never finished with none marked starts this one with every
    /// plugin off.
    pub fn open(dir: PathBuf, side: Arc<dyn Side>) -> Arc<Plugins> {
        let recovered = package::recover(&dir);
        nori_net::whole::sweep(&dir);
        let mut found = false;
        let index = match recovered {
            Ok(index) => index,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                nori_model::alog::info(&format!("the list of plugins can't be read ({e}): it is made again from their folders, each off"));
                let bad = if dir.join(INDEX).exists() { INDEX } else { "index.json" };
                let _ = std::fs::rename(dir.join(bad), dir.join(DAMAGED));
                found = true;
                Index::found(&dir)
            }
            // Found damaged by a start that could not write it anew.
            Err(_) if dir.join(DAMAGED).exists() || dir.join("index.json.damaged").exists() => {
                found = true;
                Index::found(&dir)
            }
            Err(_) => Index::default(),
        };
        let mut installed: Vec<Installed> = index
            .plugin
            .iter()
            .filter_map(|e| {
                let section = std::fs::read(dir.join(&e.id).join(package::MANIFEST)).ok()?;
                let manifest = Manifest::of_installed(&section).filter(|m| m.id == e.id)?;
                Some(Installed { manifest: Arc::new(manifest), enabled: e.enabled, repo: e.repo.clone(), held: e.held, key: e.key.clone(), crashed: e.crashed })
            })
            .collect();
        let replaced = turn_replaced_off(&mut installed);
        let (marks, last) = safe::Marks::open(dir.join("safe"), !installed.is_empty());
        let (mut safe_start, mut paused) = (None, Vec::new());
        if let Some(last) = last.map(|l| l.crashed(side.last_exit())) {
            let crashed: Vec<String> = installed
                .iter_mut()
                .filter(|i| i.enabled && last.blames(&i.manifest.id))
                .map(|i| {
                    (i.enabled, i.crashed) = (false, true);
                    i.manifest.id.clone()
                })
                .collect();
            if !crashed.is_empty() {
                nori_model::alog::info(&format!("safe mode: nori stopped while calling {}, off now", crashed.join(", ")));
                safe_start = Some(SafeStart::Crashed { plugins: crashed });
            } else if last.starting && installed.iter().any(|i| i.enabled) {
                nori_model::alog::info("safe mode: the last start didn't finish, with no plugin being called; every plugin is off for this one");
                paused = installed.iter().filter(|i| i.enabled).map(|i| i.manifest.id.clone()).collect();
                safe_start = Some(SafeStart::AllOff);
            }
        }
        let crashed = matches!(safe_start, Some(SafeStart::Crashed { .. }));
        let starts = paused.is_empty() && installed.iter().any(|i| i.enabled);
        let workers: Arc<lan::Workers> = Arc::default();
        let gate: Arc<timers::Gate> = Arc::default();
        let lan = lan::Lan::new(side.clone(), Arc::downgrade(&workers), gate.clone());
        let plugins = Arc::new_cyclic(|me| Plugins {
            dir,
            side,
            installed: Mutex::new(installed),
            stages: Mutex::new(None),
            workers,
            receiver: Default::default(),
            lan,
            pipes: Arc::default(),
            transport: Arc::default(),
            repos: Mutex::new(index.repos),
            checked_ms: Mutex::new(index.checked_ms),
            stuck_looked_ms: std::sync::atomic::AtomicI64::new(i64::MIN / 2),
            radio: Arc::default(),
            usb: Arc::default(),
            controls: Arc::default(),
            watching: Mutex::new(false),
            bluetooth_outputs: Default::default(),
            output_connected: Default::default(),
            away: Default::default(),
            me: me.clone(),
            library: Default::default(),
            live: Default::default(),
            gate,
            timers: Default::default(),
            lyrics_changed: Default::default(),
            tasks: Default::default(),
            fetches: Default::default(),
            told: Default::default(),
            preparation: Mutex::new(None),
            songs: Arc::default(),
            marks,
            safe_start: Mutex::new(safe_start),
            paused: Mutex::new(paused),
            buttons: Default::default(),
            casters: Default::default(),
            home_rev: Default::default(),
        });
        plugins.lan.set_plugins(Arc::downgrade(&plugins));
        if crashed || replaced || found {
            plugins.keep(&plugins.installed());
        }
        plugins.marks.starting(starts);
        plugins.refresh();
        plugins
    }

    /// Whether the user's switch turns every plugin off.
    pub fn all_off(&self) -> bool {
        self.side.all_off()
    }

    /// Whether a plugin's update waits for the user ([`Side::asks_before_updates`]).
    pub fn asks_before_updates(&self) -> bool {
        self.side.asks_before_updates()
    }

    /// The plugins that run now: those on, unless every plugin is off (the switch, or a safe start).
    pub fn running(&self) -> Vec<Installed> {
        if self.side.all_off() {
            return Vec::new();
        }
        self.laying()
    }

    /// The plugins whose overrides and stages are laid over the settings: those on, built for this
    /// API and not paused for this start. The settings leave the layer out themselves while the switch
    /// turns every plugin off, so it is whole again when the switch goes back.
    fn laying(&self) -> Vec<Installed> {
        let paused = self.paused();
        self.installed().into_iter().filter(|i| i.active(&paused)).collect()
    }

    /// The plugins on that don't run at this start (safe mode).
    fn paused(&self) -> Vec<String> {
        self.paused.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The same selection as `running`, without copying the entire install list for one call.
    fn running_manifest(&self, id: &str) -> Option<Arc<Manifest>> {
        if self.side.all_off() {
            return None;
        }
        held(&self.installed).iter().find(|i| i.manifest.id == id && i.active(&held(&self.paused))).map(|i| i.manifest.clone())
    }

    /// Whether `id` is running, without copying the list of installed plugins.
    pub fn runs(&self, id: &str) -> bool {
        self.running_manifest(id).is_some()
    }

    /// What the imports of plugin `id`'s instances reach beyond its folder, for a worker made from what was
    /// read after `made` ([`pipes::Open::now`]).
    fn shared(&self, id: &str, made: u64) -> runtime::Shared {
        let pipes = pipes::Reach::new(&self.pipes, id, self.folder(id), made);
        runtime::Shared { side: self.side.clone(), transport: self.transport.clone(), radio: self.radio.clone(), usb: self.usb.clone(), lan: self.lan.clone(), pipes, plugins: self.me.clone() }
    }

    /// How the open profile's songs are found by id.
    pub fn set_songs(&self, songs: prepare::Songs) {
        *self.songs.lock().unwrap_or_else(PoisonError::into_inner) = Some(songs);
    }

    /// The sound stages and the preparation are made again at their next need: the plugins changed.
    fn forget_made(&self) {
        *held(&self.stages) = None;
        *held(&self.preparation) = None;
    }

    /// The enabled plugins exporting `preparation` or `automix`, hearing songs as they are read;
    /// None, with nothing made, while there are none.
    pub(crate) fn preparation(&self) -> Option<Arc<prepare::Preparation>> {
        let since = self.pipes.now();
        let hearing: Vec<Installed> = self.running().into_iter().filter(Installed::hears_songs).collect();
        if hearing.is_empty() {
            return None;
        }
        let mut made = held(&self.preparation);
        if made.is_none() {
            let hearers = hearing
                .iter()
                .filter_map(|i| {
                    let folder = self.folder(&i.manifest.id);
                    let mark = self.marks.mark(&i.manifest.id, safe::Caller::Preparation);
                    // An instance of its own: preparing a song takes long, and its other calls go on meanwhile.
                    let worker = Worker::start(i.manifest.clone(), folder, self.shared(&i.manifest.id, since), mark).ok()?;
                    Some(prepare::Hearer { id: i.manifest.id.clone(), worker, prepares: i.manifest.extends("preparation"), analyses: i.manifest.extends("automix") })
                })
                .collect();
            let songs = self.songs.clone();
            let find: prepare::Songs = Arc::new(move |id: &nori_model::ItemKey| {
                let found = songs.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|f| f(id));
                Some(found.unwrap_or_else(|| nori_model::Song::only_key(id.clone())))
            });
            *made = prepare::Preparation::start(hearers, find);
        }
        made.clone()
    }

    /// The open profile's transport, for plugins' HTTP; assets waiting for Wi-Fi try again. The one it
    /// replaces.
    pub fn set_transport(&self, t: Option<Arc<dyn nori_net::transport::Transport>>) -> Option<Arc<dyn nori_net::transport::Transport>> {
        let was = std::mem::replace(&mut *self.transport.lock().unwrap_or_else(PoisonError::into_inner), t);
        self.fetch_waiting();
        was
    }

    /// The open profile's queue and library, for plugins' `session` and `subsonic`.
    pub fn set_library(&self, library: Option<Arc<dyn Library>>) {
        *self.library.write().unwrap_or_else(PoisonError::into_inner) = library;
    }

    pub(crate) fn library(&self) -> Option<Arc<dyn Library>> {
        self.library.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Where the timers and lyric lines wait: the client's executor, given before the first plugin
    /// needs one, else one of the host's own.
    pub fn use_tasks(&self, tasks: Arc<dyn nori_tasks::Tasks>) {
        let _ = self.tasks.set(tasks);
    }

    /// How long the plugins' sockets wait on a device or server before giving up on it; tests lengthen
    /// it, so a busy machine is never taken for a peer that went.
    #[cfg(feature = "testing")]
    pub fn wait_for_peers(&self, waits: PeerWaits) {
        self.lan.set_waits(waits);
    }

    /// `asked`'s answer if it comes within `budget`, waited for on this thread: on the clock the client
    /// gave, else in real time, never on the host's executor, which may be busy (compiling a plugin).
    pub(crate) fn within<R: Send>(&self, budget: std::time::Duration, asked: impl std::future::Future<Output = Option<R>> + Send) -> Option<R> {
        let mut got = None;
        {
            let mut waited = std::pin::pin!(async { got = asked.await });
            match self.tasks.get() {
                Some(tasks) => tasks.block_within(budget, waited.as_mut()),
                None => nori_tasks::block_within(budget, waited),
            };
        }
        got
    }

    pub(crate) fn tasks(&self) -> Arc<dyn nori_tasks::Tasks> {
        self.tasks.get_or_init(|| Arc::new(nori_tasks::Native::lasting("nori-plugin-timers"))).clone()
    }

    pub fn installed(&self) -> Vec<Installed> {
        self.installed.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn folder(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    /// Installs (or updates) the `.noriplugin` package or plugin folder at `from`, on when new. A file
    /// is unsigned: it can't update a plugin whose author's key is pinned.
    pub fn install(&self, from: &Path) -> Result<Arc<Manifest>, Refusal> {
        self.install_as(from, None, None, Turned::Usual, None, None)
    }

    /// Whether a version of plugin `id` signed by `key` (None: unsigned) may replace the one installed:
    /// any may while none is, unless `turned` refuses a new one, or while the one installed is unsigned
    /// ([`Plugins::signer`]).
    pub(crate) fn admits(&self, id: &str, key: Option<&str>, turned: Turned) -> Result<(), Refusal> {
        if turned == Turned::Refused && !self.installed.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|i| i.manifest.id == id) {
            return Err(Refusal::Unreadable("The plugin was removed before its update".into()));
        }
        if nori_plugin_index::package::admits(self.signer(id).as_deref(), key) { Ok(()) } else { Err(Refusal::OtherKey) }
    }

    /// Who the package installed as plugin `id` is by, read now from its folder: its record, or, for a folder
    /// from before records, its files and the index's row for it.
    pub(crate) fn identity(&self, id: &str) -> Result<Option<package::Identity>, Refusal> {
        let folder = self.folder(id);
        let unreadable = |e: std::io::Error| Refusal::Unreadable(format!("Could not read the installed plugin: {e}"));
        if let Some(r) = package::read_record(&folder).map_err(unreadable)? {
            return Ok(Some(r.identity()));
        }
        if !folder.join(package::MANIFEST).exists() {
            return Ok(None);
        }
        let index: Index = match metadata(&self.dir.join(INDEX)) {
            Ok(index) => index,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Index::default(),
            Err(e) => return Err(unreadable(e)),
        };
        let row = index.plugin.into_iter().find(|e| e.id == id);
        let files = package::files(&folder)?;
        let package = PackageId { digest: package::digest(&files), key: row.as_ref().and_then(|r| r.key.clone()) };
        Ok(Some(package::Identity { package, repo: row.and_then(|r| r.repo), installed: String::new() }))
    }

    /// The key that signed plugin `id`'s package installed, which every later version must be signed by;
    /// None for an unsigned one, or none. Its folder's record says it; this nori's list, only for a package
    /// installed before its folder kept one.
    pub(crate) fn signer(&self, id: &str) -> Option<String> {
        let folder = self.folder(id);
        match package::record(&folder) {
            Some(r) => r.package.key,
            None if folder.exists() => self.installed.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|i| i.manifest.id == id).and_then(|i| i.key.clone()),
            None => None,
        }
    }

    /// [`Plugins::install`] of a package from `repo`, which it is updated from from now on, signed by
    /// `key` (already checked). An update keeps its place, its being on and its being held; the first
    /// signed version pins its key. A plugin that can't start stays installed: its start only logs.
    /// `shown`: the digest of the package its install sheet showed, which installs only those bytes and
    /// lets them open the pipes the sheet listed (`package::stage` says which pipes any other install allows).
    /// `over`: a restore's kept plugin, which installs only that plugin by its author.
    pub(crate) fn install_as(&self, from: &Path, repo: Option<String>, key: Option<String>, turned: Turned, shown: Option<&str>, over: Option<&kept::KeptPlugin>) -> Result<Arc<Manifest>, Refusal> {
        // Held until what is installed is published: another install's admission and publication
        // come before or after this one's, never between.
        let swapped = package::install(from, &self.dir, key.as_deref(), repo.as_deref(), shown, |m, package_id| {
            self.admits(&m.id, key.as_deref(), turned)?;
            if let Some(kept) = over {
                let incoming = package::Identity { package: package_id.clone(), repo: repo.clone(), installed: String::new() };
                if m.id != kept.id || !kept.by_author_of(&incoming) {
                    return Err(Refusal::OtherKey);
                }
            }
            // Off before its new package is in place: nothing starts it between the two.
            if turned == Turned::Off && self.installed().iter().any(|i| i.manifest.id == m.id && i.enabled) {
                self.turn(m.id.clone(), false);
            }
            // Its instances gone, and their pipes closed, before another package takes their place.
            self.stop(&m.id);
            Ok(())
        })?;
        let manifest = Arc::new(swapped.manifest.clone());
        let mut shelved = self.shelving().contains(&manifest.id);
        let mut list = self.installed.lock().unwrap_or_else(PoisonError::into_inner);
        let at = list.iter().position(|i| i.manifest.id == manifest.id);
        let had = at.map(|p| Standing { on: list[p].enabled, held: list[p].held, place: p as u32 });
        let standing = installed_over(had, list.len() as u32, turned != Turned::Off);
        match at {
            Some(p) => {
                let i = &mut list[p];
                (i.manifest, i.repo) = (manifest.clone(), repo);
                i.key = i.key.take().or(key);
                i.enabled &= turned != Turned::Off;
            }
            // Turned on below, which starts it.
            None => list.push(Installed { manifest: manifest.clone(), enabled: false, repo, held: standing.held, key, crashed: false }),
        }
        self.keep(&list);
        let layer_changed = had.is_some_and(|h| h.on) || list.iter().any(|i| i.manifest.id == manifest.id && i.enabled);
        drop(list);
        drop(swapped);
        // Updating a disabled plugin leaves the others' song preparation in use.
        if layer_changed {
            self.forget_made();
        }
        // One made while it was put in place read the manifest before.
        self.stop(&manifest.id);
        assets::prune(&self.folder(&manifest.id), &manifest.assets);
        if layer_changed {
            self.side.laid(&manifest.id);
        }
        self.refresh();
        self.reoffer(&manifest.id);
        // Its new version may fill the same shelves otherwise.
        shelved |= self.shelving().contains(&manifest.id);
        if shelved {
            self.home_moved();
        }
        if at.is_none() && standing.on {
            self.turn(manifest.id.clone(), true);
        }
        Ok(manifest)
    }

    pub(crate) fn added_repos(&self) -> AddedRepos {
        self.repos.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Changes the repos the user added with `change`, and keeps them if it did.
    pub(crate) fn change_repos(&self, change: impl FnOnce(&mut AddedRepos)) {
        let mut repos = self.repos.lock().unwrap_or_else(PoisonError::into_inner);
        let was = repos.clone();
        change(&mut repos);
        if *repos != was {
            drop(repos);
            self.keep(&self.installed());
        }
    }

    pub(crate) fn checked_ms(&self) -> i64 {
        *self.checked_ms.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn keep_checked(&self, ms: i64) {
        *self.checked_ms.lock().unwrap_or_else(PoisonError::into_inner) = ms;
        self.keep(&self.installed());
    }

    fn keep(&self, list: &[Installed]) {
        let plugin = list.iter().map(|i| IndexEntry { id: i.manifest.id.clone(), enabled: i.enabled, repo: i.repo.clone(), held: i.held, key: i.key.clone(), crashed: i.crashed }).collect();
        let index = Index { plugin, repos: self.added_repos(), checked_ms: self.checked_ms() };
        let _ = std::fs::create_dir_all(&self.dir);
        if let Err(e) = save_metadata(&self.dir.join(INDEX), &index) {
            nori_model::alog::info(&format!("could not save the plugin list: {e}"));
        }
    }

    /// Plugin `id`'s instances go, and what they hold with them: on the LAN, its USB device, and its pipes, closed before
    /// this returns even under a read or a write waiting on one. The one way a plugin's pipes are taken
    /// from it in this nori: turning it off, removing, installing, restoring or allowing it, and the switch
    /// over every plugin, all stop it here.
    pub(crate) fn stop(&self, id: &str) {
        self.stop_with(id, || ());
    }

    /// [`Plugins::stop`], `change` made with the workers held: no worker is made from what was before it.
    /// The stop is counted before they are let go, so a worker made after it opens what is allowed then.
    fn stop_with<T>(&self, id: &str, change: impl FnOnce() -> T) -> T {
        let mut workers = held(&self.workers);
        let changed = change();
        workers.remove(id);
        let stopped = self.stop_receiver(id);
        self.radio.forget_plugin(id);
        let at = self.pipes.stop(id);
        drop(workers);
        if let Some(stop) = stopped {
            stop();
        }
        self.lan.forget(id);
        self.usb.let_go(id);
        self.pipes.close(id, at);
        changed
    }

    /// Whether a read or a write is on its way on one of plugin `id`'s pipes.
    #[cfg(feature = "testing")]
    pub fn pipe_busy(&self, id: &str) -> bool {
        self.pipes.busy(id)
    }

    fn home_changed(&self, id: &str, row: &str, value: &Value) -> bool {
        let Value::Choice(i) = value else { return false };
        held(&self.workers).get(id).is_some_and(|w| w.change_home(row, *i))
    }

    /// The running plugins that put shelves on Home, in their order.
    fn shelving(&self) -> Vec<String> {
        self.running_ids(Manifest::puts_shelves)
    }

    /// Whether setting plugin `id`'s row `row` to `value`, not stored yet, may change its shelves: any row of a
    /// running plugin that has some.
    fn shelves_changed(&self, id: &str, row: &str, value: &Value) -> bool {
        let Some(m) = self.running_manifest(id).filter(|m| m.puts_shelves()) else { return false };
        let stored = store::Store::new(&self.folder(id)).get(&format!("{ROWS}{row}")).and_then(|b| Value::decode(&b));
        stored.or_else(|| m.rows.iter().find(|r| r.id == row)?.initial()).as_ref() != Some(value)
    }

    /// What plugins put on Home changed, all of the change already in place.
    fn home_moved(&self) {
        self.home_rev.fetch_add(1, std::sync::atomic::Ordering::Release);
    }

    /// Plugin `id`'s stored row values.
    pub fn rows(&self, id: &str) -> BTreeMap<String, Value> {
        let s = store::Store::new(&self.folder(id));
        s.values(ROWS).into_iter().filter_map(|(k, bytes)| Some((k[ROWS.len()..].to_string(), Value::decode(&bytes)?))).collect()
    }

    /// The running plugins exporting `point`, in their order; no instance is made for it.
    pub fn extending(&self, point: &str) -> Vec<String> {
        self.running_ids(|m| m.extends(point))
    }

    fn running_ids(&self, matches: impl Fn(&Manifest) -> bool) -> Vec<String> {
        self.running().into_iter().filter(|i| matches(&i.manifest)).map(|i| i.manifest.id.clone()).collect()
    }

    /// Start each worker only when reached. An earlier plugin may already have answered.
    fn workers_for(&self, ids: Vec<String>) -> impl Iterator<Item = (String, Worker)> + '_ {
        ids.into_iter().filter_map(|id| self.worker(&id).map(|w| (id, w)))
    }

    /// Whether running plugin `id` exports `provider-progress`, checked from its manifest without
    /// allocating or starting a worker.
    pub fn supports_progress(&self, id: &str) -> bool {
        self.running_manifest(id).is_some_and(|m| m.extends("provider-progress"))
    }

    /// Running plugin `id`'s own instance.
    pub fn worker(&self, id: &str) -> Option<Worker> {
        // Held from before the plugin is read, as a stop holds it: a stop comes before, or after the worker
        // is in place, which it then removes.
        let mut workers = held(&self.workers);
        let made = self.pipes.now();
        let manifest = self.running_manifest(id)?;
        if let Some(w) = workers.get(id) {
            return Some(w.clone());
        }
        let folder = self.folder(id);
        let mark = self.marks.mark(id, safe::Caller::Worker);
        let w = Worker::start(manifest, folder, self.shared(id, made), mark).ok()?;
        // Started at once, so its overrides are in effect without waiting for a first call.
        w.post(|_, _| Ok(()));
        workers.insert(id.to_string(), w.clone());
        Some(w)
    }

    /// The overrides of the enabled plugins as text, in their order: applied in turn, a later
    /// plugin's value of a key wins (`nori_settings::overrides`).
    pub fn overrides(&self) -> Vec<(String, String)> {
        self.laying().iter().flat_map(|i| self.overrides_of(i)).collect()
    }

    /// What plugin `i` overrides, as text.
    fn overrides_of(&self, i: &Installed) -> Vec<(String, String)> {
        if i.manifest.overrides.is_empty() {
            return Vec::new();
        }
        let s = store::Store::new(&self.folder(&i.manifest.id));
        s.values(host::OVERRIDES)
            .into_iter()
            .filter_map(|(k, bytes)| {
                let key = &k[host::OVERRIDES.len()..];
                if !i.manifest.overrides.iter().any(|o| o == key) {
                    return None;
                }
                Some((key.to_string(), Value::decode(&bytes)?.text()))
            })
            .collect()
    }

    /// The enabled plugins' sound stages, with their rows as inputs. Empty, with nothing compiled,
    /// while none is enabled.
    pub fn stages(&self) -> Vec<StageSpec> {
        self.stages_with(|id| self.rows(id))
    }

    fn stages_with(&self, read_rows: impl Fn(&str) -> BTreeMap<String, Value>) -> Vec<StageSpec> {
        loop {
            let mut made = held(&self.stages);
            let wanted: Vec<Installed> = self.laying().into_iter().filter(|i| i.manifest.extends("sound-stage")).collect();
            if wanted.is_empty() {
                return Vec::new();
            }
            let makers = made.get_or_insert_with(|| self.make_stages(&wanted)).clone();
            // Reading rows can wait on a store held until an install disables the plugin.
            // That install needs the stage lock to invalidate these makers.
            drop(made);
            let specs = makers
                .iter()
                .filter_map(|(id, maker)| {
                    let i = wanted.iter().find(|i| &i.manifest.id == id)?;
                    let rows: BTreeMap<String, f64> = read_rows(id).into_iter().filter_map(|(k, v)| Some((k, v.number()?))).collect();
                    Some(StageSpec { maker: maker.clone(), slot: i.manifest.stage?, rows: i.manifest.row_numbers(&rows) })
                })
                .collect();
            // The plugin may have been disabled or replaced while its rows were locked.
            if held(&self.stages).as_ref().is_some_and(|current| Arc::ptr_eq(current, &makers)) {
                return specs;
            }
        }
    }

    fn make_stages(&self, wanted: &[Installed]) -> Arc<[Made]> {
        wanted
            .iter()
            .filter_map(|i| {
                let mark = self.marks.mark(&i.manifest.id, safe::Caller::Stage);
                let (c, _) = mark.calling(|| runtime::component(&self.folder(&i.manifest.id))).map_err(|e| nori_model::alog::info(&format!("plugin {}: {e:?}", i.manifest.id))).ok()?;
                Some((i.manifest.id.clone(), Arc::new(stage::Maker { id: i.manifest.id.clone(), component: c, mark })))
            })
            .collect()
    }

    /// What the enabled plugins lay over the settings.
    pub(crate) fn layer(&self) -> nori_settings::overrides::Layer {
        let preparing = self.preparing().map(|p| nori_player::stage::Prepares(Arc::downgrade(&p)));
        nori_settings::overrides::Layer { overrides: self.overrides(), stages: self.stages(), preparing }
    }

    /// What the enabled plugins make of songs as the player reads them; None while none hears songs.
    pub fn preparing(&self) -> Option<Arc<dyn nori_player::stage::Preparing>> {
        self.preparation().map(|p| p as Arc<dyn nori_player::stage::Preparing>)
    }
}

/// Where a plugin's row values are kept in its store.
pub(crate) const ROWS: &str = "nori/row/";

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Plugins {
    /// Keeps plugin `id` at its version, or lets it update again.
    pub fn hold(&self, id: String, held: bool) {
        let mut list = self.installed.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = list.iter_mut().find(|i| i.manifest.id == *id) {
            i.held = held;
        }
        self.keep(&list);
    }

    /// Moves each time what plugins put on Home does: a provider's Home choice, or one with shelves turned on
    /// or off, installed, updated, removed, moved among the others or its rows set. A client that finds
    /// another than it built Home with builds it again; [`Plugins::set`] says so at once.
    pub fn home_rev(&self) -> u64 {
        self.home_rev.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Turns plugin `id` on or off. On, one with a lifecycle starts at once (what it sets, it sets
    /// now); off, its instance goes.
    pub fn turn(&self, id: String, on: bool) {
        let id = id.as_str();
        let shelving = self.shelving();
        let mut list = self.installed.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(i) = list.iter_mut().find(|i| i.manifest.id == id) else { return };
        i.enabled = on;
        // Turned on, it is no longer held by safe mode.
        if on {
            i.crashed = false;
            self.paused.lock().unwrap_or_else(PoisonError::into_inner).retain(|p| p != id);
        }
        let starts = on && i.manifest.extends("lifecycle");
        self.keep(&list);
        drop(list);
        if !on {
            self.stop(id);
        }
        self.forget_made();
        self.side.laid(id);
        self.refresh();
        if starts {
            self.worker(id);
        }
        if self.shelving() != shelving {
            self.home_moved();
        }
    }

    /// Moves plugin `id` to `index` in the order they apply in.
    pub fn place(&self, id: String, index: u32) {
        let id = id.as_str();
        let shelving = self.shelving();
        let mut list = self.installed.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(at) = list.iter().position(|i| i.manifest.id == id) else { return };
        let p = list.remove(at);
        let index = (index as usize).min(list.len());
        list.insert(index, p);
        self.keep(&list);
        drop(list);
        self.forget_made();
        self.side.laid(id);
        if self.shelving() != shelving {
            self.home_moved();
        }
    }

    /// Sets one of plugin `id`'s rows: a sound stage takes it as an input, a lifecycle hears of it.
    /// Returns whether Home changed: a running provider's by its choice, or the shelves of a plugin that has some.
    pub fn set(&self, id: String, row: String, value: Value) -> bool {
        let id = id.as_str();
        let shelves_changed = self.shelves_changed(id, &row, &value);
        if !store::Store::new(&self.folder(id)).set(&format!("{ROWS}{row}"), &value.encode()) {
            return false;
        }
        let home_changed = self.home_changed(id, &row, &value) || shelves_changed;
        // A controlled device's page draws its rows: it has to hear what the row is now.
        let devices = self.controls.of_plugin(id);
        if !devices.is_empty() {
            self.side.devices_changed();
        }
        let Some(i) = self.installed().into_iter().find(|i| i.enabled && i.manifest.id == id) else { return false };
        if i.manifest.extends("sound-stage") {
            self.side.laid(id);
        }
        if i.manifest.extends("lifecycle") {
            if let Some(w) = self.worker(id) {
                let value = value.into();
                let around = self.around();
                // The row can change what the device reports.
                w.post(move |store, p| {
                    p.nori_plugin_lifecycle().call_changed(&mut *store, &row, &value)?;
                    devices.iter().try_for_each(|d| around.refresh(store, p, d))
                });
            }
        }
        // After its lifecycle is told: a shelf asked for from here on is made with the value.
        if home_changed {
            self.home_moved();
        }
        home_changed
    }

    /// Switches option `at` of flags row `row` of plugin `id`, from what is stored now: quick taps each build
    /// on the last. The value stored, if it is a flags row.
    pub fn switch_flag(&self, id: String, row: String, at: u32) -> Option<Value> {
        let initial = || self.installed().into_iter().find(|i| i.manifest.id == id)?.manifest.rows.iter().find(|r| r.id == row)?.initial();
        let Some(Value::Flags(on)) = self.rows(&id).remove(&row).or_else(initial) else { return None };
        let value = Value::Flags(on ^ view::bit(at as usize));
        self.set(id, row, value.clone());
        Some(value)
    }

    pub fn uninstall(&self, id: String) {
        let id = id.as_str();
        // As an install holds it: one under way is in place first, and an update after finds it gone.
        let _installing = package::installing(&self.dir).inspect_err(|e| nori_model::alog::info(&format!("plugin {id}: removed without the plugins folder held: {e}")));
        let shelving = self.shelving();
        // Its instances stopped before it is gone from the index and its folder: no worker of it outlives it.
        let list = self.stop_with(id, || {
            let mut list = self.installed.lock().unwrap_or_else(PoisonError::into_inner);
            list.retain(|i| i.manifest.id != id);
            list.clone()
        });
        self.keep(&list);
        self.forget_made();
        self.timers.stop_all(id);
        let folder = self.folder(id);
        if let Ok(_lock) = store::Store::new(&folder).lock() {
            if let Err(e) = package::remove(&folder) {
                nori_model::alog::info(&format!("plugin {id}: its folder not wholly removed: {e}"));
            }
        }
        self.side.laid(id);
        self.refresh();
        if self.shelving() != shelving {
            self.home_moved();
        }
    }

    /// Why plugins are off at this start, once: the client says so when it shows.
    pub fn take_safe_start(&self) -> Option<SafeStart> {
        let mut safe_start = self.safe_start.lock().unwrap_or_else(PoisonError::into_inner).take();
        // Every plugin paused this start has been turned on: nothing is off to say.
        if safe_start == Some(SafeStart::AllOff) && self.paused().is_empty() {
            safe_start = None;
        }
        safe_start
    }

    /// The client has started (its first screen is up, or its player is): a crash from here on is no
    /// startup crash.
    pub fn started(&self) {
        self.marks.starting(false);
    }

    /// The switch over every plugin (`pluginsOff`) changed, by the user or a restore: what the running
    /// plugins hear and want is read again. Off, every plugin stops as turning it off stops it, its pipes
    /// closed.
    pub fn switched(&self) {
        let off = self.side.all_off();
        if off {
            self.forget_made();
            self.installed().iter().for_each(|i| self.stop(&i.manifest.id));
        }
        self.refresh();
        let laying = self.laying();
        if !off && laying.iter().any(Installed::hears_songs) {
            // Settings only hold a weak reference to the preparation we dropped on disable.
            self.side.laid("");
        }
        // Their shelves came or went with the switch.
        if laying.iter().any(|i| i.manifest.puts_shelves()) {
            self.home_moved();
        }
    }

    /// The plugins as a report of a problem lists them (English): whether every plugin is off, and
    /// each one on with what it overrides.
    pub fn report(&self) -> String {
        let mut out = String::new();
        if self.side.all_off() {
            out.push_str("every plugin off (the switch)\n");
        }
        let paused = self.paused();
        if !paused.is_empty() {
            out.push_str(&format!("off for this start (safe mode): {}\n", paused.join(", ")));
        }
        let installed = self.installed();
        for i in installed.iter().filter(|i| i.crashed) {
            out.push_str(&format!("{} off: nori stopped while calling it (safe mode)\n", i.manifest.id));
        }
        let on: Vec<&Installed> = installed.iter().filter(|i| i.enabled).collect();
        for i in &on {
            let from = i.repo.as_deref().unwrap_or("a file");
            let signed = if i.key.is_some() { "signed" } else { "unsigned" };
            out.push_str(&format!("{} {}, from {from}, {signed}{}\n", i.manifest.id, i.manifest.version, if i.held { ", held" } else { "" }));
            for (key, value) in self.overrides_of(i) {
                out.push_str(&format!("  overrides {key} = {value}\n"));
            }
        }
        let off = installed.len() - on.len();
        if off > 0 {
            out.push_str(&format!("{off} more installed, off\n"));
        }
        out
    }
}

/// nori casts to DLNA devices itself: the plugin that did, still on from before, would stand in its own
/// caster's way. Off, it stays installed and listed. Whether one was on.
fn turn_replaced_off(installed: &mut [Installed]) -> bool {
    let mut replaced = false;
    for i in installed.iter_mut().filter(|i| i.enabled && i.manifest.id == casters::DLNA_PLUGIN) {
        nori_model::alog::info("plugins: nori casts to DLNA devices itself, so the DLNA plugin is off");
        (i.enabled, replaced) = (false, true);
    }
    replaced
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::nori::plugin::store::Host as _;
    use crate::testing::{fixture, FIXTURE};

    fn open(root: &Path) -> Arc<Plugins> {
        crate::open(root.to_path_buf(), nori_settings::settings_store::Settings::new(), Arc::new(crate::testing::Quiet))
    }

    #[test]
    fn retired_device_plugin_stays_removable_without_running_or_retrying() {
        use nori_plugin_sdk::manifest as sdk;
        let root = nori_testdir::TempDir::new("retired-device");
        let id = "fm.nori.usb-dac";
        let folder = root.path().join(id);
        std::fs::create_dir(&folder).unwrap();
        let m = sdk::Manifest::new(id);
        let bytes = sdk::encode::<256>(&m, "0.2.0", 1 | (1 << 13));
        let section = &bytes[..sdk::encoded_len(&m, "0.2.0")];
        assert!(matches!(Manifest::of_section(section), Err(Refusal::Needs(_))));
        std::fs::write(folder.join(package::MANIFEST), section).unwrap();
        store::Store::new(&folder).set("kept", b"yes");
        let entry = IndexEntry { id: id.into(), enabled: true, repo: None, held: false, key: None, crashed: false };
        let index = Index { plugin: vec![entry], ..Default::default() };
        std::fs::write(root.path().join("index.json"), serde_json::to_vec(&index).unwrap()).unwrap();

        let plugins = open(root.path());
        assert_eq!(plugins.cards("en".into())[0].stopped, Some(Stopped::Incompatible));
        assert!(plugins.running().is_empty() && plugins.worker(id).is_none());
        assert!(!plugins.updates_due(0));
        assert_eq!(store::Store::new(&folder).get("kept").unwrap(), b"yes");
        plugins.uninstall(id.into());
        assert!(plugins.installed().is_empty());
    }

    /// The DLNA plugin, on from before nori cast to DLNA devices itself, is off after an update: on, it
    /// would keep nori's own caster from ever looking.
    #[test]
    fn the_dlna_plugin_nori_replaced_is_turned_off() {
        let root = nori_testdir::TempDir::new("plugins-replaced");
        let plugins = open(root.path());
        plugins.install(&fixture("")).unwrap();
        let other = plugins.installed().remove(0);
        let mut dlna = other.clone();
        Arc::make_mut(&mut dlna.manifest).id = casters::DLNA_PLUGIN.into();
        let mut all = vec![other, dlna];
        assert!(all.iter().all(|i| i.enabled));
        assert!(turn_replaced_off(&mut all));
        assert_eq!(all.iter().map(|i| i.enabled).collect::<Vec<_>>(), [true, false], "only it, and it stays installed");
        assert!(!turn_replaced_off(&mut all), "nothing to keep the next time");
    }

    /// A worker of a plugin removed since reaches nothing of the store of a plugin of the same id installed
    /// after it, another author's.
    #[test]
    fn a_worker_of_a_removed_install_reaches_no_store_of_the_next() {
        let root = nori_testdir::TempDir::new("plugins-worker-outlives");
        let plugins = open(root.path());
        plugins.install(&fixture("")).unwrap();
        let w = plugins.worker(FIXTURE).unwrap();
        let get = |w: &Worker| nori_tasks::block_on(w.call(|s, _| Ok(s.data_mut().get("secret".into()))));
        assert_eq!(get(&w), Some(None), "started");
        plugins.uninstall(FIXTURE.into());
        let other = fixture("");
        std::fs::write(other.join("README.md"), "another author").unwrap();
        plugins.install(&other).unwrap();
        let folder = root.path().join(FIXTURE);
        assert!(store::Store::new(&folder).set("secret", b"theirs"));
        assert_eq!(get(&w), Some(None), "reads none of it");
        let set = nori_tasks::block_on(w.call(|s, _| Ok(s.data_mut().set("mine".into(), b"x".to_vec()).is_ok())));
        assert_eq!(set, Some(false), "nor writes into it");
        assert_eq!(store::Store::new(&folder).get("mine"), None);
    }
}
