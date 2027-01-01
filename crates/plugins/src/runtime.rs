//! wasmtime for plugins: one engine, made when the first plugin is needed; each plugin compiled once by
//! Cranelift and kept compiled beside it; the host interfaces this nori implements.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use sha2::{Digest, Sha256};
use wasmtime::component::{Component, Linker, Resource, ResourceTable, ResourceTableError};
use wasmtime::{AsContext, AsContextMut, Config, Engine, StoreContext, StoreContextMut, StoreLimits, StoreLimitsBuilder};

use crate::host::Side;
use crate::manifest::{Manifest, Refusal};
use crate::store;

pub use nori_plugin_bindings::{library_index, points, provider_progress, receiver, types, Exports};
pub(crate) use nori_plugin_bindings::{nori, State};

/// The host interfaces linked for a plugin; a plugin importing another can't be installed here.
pub const LINKED: [&str; 25] = ["log", "store", "http", "settings", "rows", "notices", "sockets", "pipes", "bluetooth", "usb-hid", "usb-reports", "discovery", "lan-serve", "audio-out", "media", "cast", "session", "subsonic", "timers", "sign-in", "wake", "cache", "assets", "parts", "home-filters"];

/// Fuel for one call that isn't a sound stage's (about a few seconds of work).
pub(crate) const CALL_FUEL: u64 = 20_000_000_000;
/// The most memory a plugin instance may grow to.
const MEMORY_CAP: usize = 256 << 20;

/// The one engine, made at the first plugin compiled or loaded. Global: wasmtime shares one engine per
/// process, and the compiled code kept on disk is valid only for its settings.
pub(crate) fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut c = Config::new();
        c.consume_fuel(true);
        c.cranelift_opt_level(wasmtime::OptLevel::Speed);
        if cfg!(feature = "interpreted") {
            c.target("pulley64").expect("Pulley is built in");
            // An iPhone app gets a small address space and shares its signal handlers with the system's crash
            // reporter: memories grow by moving, and traps are checked for rather than caught.
            c.signals_based_traps(false);
            c.memory_reservation(0);
            c.memory_guard_size(0);
            c.memory_reservation_for_growth(1 << 20);
        }
        Engine::new(&c).expect("the plugin engine's settings are valid")
    })
}

/// The plugin at `dir`, compiled for this engine, and the install it was compiled from: the record's when
/// its package is the one compiled, else that package's digest alone, which no record lets open a pipe. The compiled code is kept in the folder under a name made of this engine and that
/// digest ([`compiled`]): code loaded by that name is that package's, whatever was put in the folder
/// since, so a load reads only the compiled code and the record naming the package, never the wasm.
pub(crate) fn component(dir: &Path) -> Result<(Component, crate::package::Code), Refusal> {
    let load = |digest: &str| {
        let path = dir.join(compiled(digest));
        // SAFETY: written by this host's `precompile_component` for an engine like this one (its name says so).
        // Read, not mapped, on Windows: a file mapped by a running instance keeps its folder from being renamed
        // or removed, and an update or uninstall of the plugin fails.
        match cfg!(windows) {
            true => std::fs::read(&path).ok().and_then(|bytes| unsafe { Component::deserialize(engine(), bytes) }.ok()),
            false => unsafe { Component::deserialize_file(engine(), &path) }.ok(),
        }
    };
    let record = crate::package::record(dir);
    if let Some(r) = &record {
        if let Some(c) = load(&r.package.digest) {
            return Ok((c, r.code()));
        }
    }
    let files = crate::package::files(dir)?;
    let digest = crate::package::digest(&files);
    let code = match record.filter(|r| r.package.digest == digest) {
        Some(r) => r.code(),
        None => crate::package::Code { package: crate::PackageId { digest: digest.clone(), key: None }, installed: String::new() },
    };
    if let Some(c) = load(&digest) {
        return Ok((c, code));
    }
    let wasm = files.iter().find(|(n, _)| n == "plugin.wasm").map(|(_, b)| b).ok_or_else(|| Refusal::Unreadable("The plugin package is missing plugin.wasm".into()))?;
    let bytes = precompile(&engine_key(), wasm)?;
    let name = compiled(&digest);
    if written_over(&dir.join(&name), &bytes).is_ok() {
        prune(dir, &name);
    }
    // SAFETY: just made by this engine.
    let c = unsafe { Component::deserialize(engine(), &bytes) }.map_err(|e| Refusal::Unreadable(format!("Could not load the compiled plugin component: {e}")))?;
    Ok((c, code))
}

/// This engine's compatibility, as lowercase hex: code compiled by an engine of another key won't load here.
fn engine_key() -> String {
    let mut hash = Sha256::new();
    std::hash::Hash::hash(&engine().precompile_compatibility_hash(), &mut HashInto(&mut hash));
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The file the code compiled by this engine from the package of digest `digest` is kept in.
fn compiled(digest: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(engine_key().as_bytes());
    hash.update(digest.as_bytes());
    let name: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    format!("compiled-{name}.cwasm")
}

/// Removes the compiled code in `dir` but `kept`'s: another engine's or another package's, and the single
/// file an older nori kept it in. One a running instance maps stays where the system won't let it go.
fn prune(dir: &Path, kept: &str) {
    let old = |n: &str| n != kept && ((n.starts_with("compiled-") && n.ends_with(".cwasm")) || n == "compiled.cwasm" || n == "compiled.key");
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if old(&entry.file_name().to_string_lossy()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Precompiles `wasm` for the current engine; test builds reuse cached `.cwasm` artifacts across temp dirs.
fn precompile(engine_key: &str, wasm: &[u8]) -> Result<Vec<u8>, Refusal> {
    #[cfg(any(test, feature = "testing"))]
    let cached = {
        let mut h = Sha256::new();
        h.update(engine_key.as_bytes());
        h.update([0]);
        h.update(wasm);
        let digest: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        let dir = crate::testing::fixture_cache_root().join("cwasm");
        let path = dir.join(format!("{digest}.cwasm"));
        if let Ok(bytes) = std::fs::read(&path) {
            return Ok(bytes);
        }
        // Serialize Cranelift per wasm digest so parallel tests do not compile the same component at once.
        let lock = std::fs::create_dir_all(&dir)
            .ok()
            .and_then(|()| std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(dir.join(format!("{digest}.lock"))).ok())
            .inspect(|f| {
                let _ = f.lock();
            });
        if let Ok(bytes) = std::fs::read(&path) {
            return Ok(bytes);
        }
        Some((dir, path, lock))
    };
    #[cfg(not(any(test, feature = "testing")))]
    let _ = engine_key;
    let bytes = engine().precompile_component(wasm).map_err(|e| Refusal::Unreadable(format!("Could not compile the WebAssembly component: {e}")))?;
    #[cfg(any(test, feature = "testing"))]
    if let Some((dir, path, _lock)) = cached {
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = written_over(&path, &bytes);
        }
    }
    Ok(bytes)
}

/// `bytes` written to a file of their own and moved to `path`. A component loaded from `path` maps it,
/// and runs its code from there: writing into it would change or cut that code under the running instance.
fn written_over(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut part = path.as_os_str().to_owned();
    part.push(format!(".{}-{n}.part", std::process::id()));
    std::fs::write(&part, bytes).and_then(|_| std::fs::rename(&part, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })
}

struct HashInto<'a>(&'a mut Sha256);

impl std::hash::Hasher for HashInto<'_> {
    fn finish(&self) -> u64 {
        0
    }
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
}

/// The nori interfaces whose calls `component` imports that this host doesn't link.
pub(crate) fn missing(component: &Component) -> Vec<String> {
    use wasmtime::component::types::ComponentItem;
    let ty = component.component_type();
    ty.imports(engine())
        .filter_map(|(name, item)| {
            let iface = name.strip_prefix("nori:plugin/")?.split('@').next()?;
            let calls = match item.ty {
                ComponentItem::ComponentInstance(i) => i.exports(engine()).any(|(_, e)| matches!(e.ty, ComponentItem::ComponentFunc(_))),
                _ => true,
            };
            (calls && !LINKED.contains(&iface)).then(|| iface.to_string())
        })
        .collect()
}

/// What a plugin's calls into the host reach.
pub struct Host {
    limits: StoreLimits,
    pub(crate) id: String,
    pub(crate) manifest: Arc<Manifest>,
    pub(crate) store: store::Store,
    pub(crate) side: Arc<dyn Side>,
    /// The open profile's transport, shared with the plugin host.
    pub(crate) transport: crate::Transported,
    /// The connections the call running now sends its requests through, in place of `transport`
    /// ([`crate::Worker::through`]).
    pub(crate) through: Option<Arc<dyn nori_net::transport::Transport>>,
    /// The profile it was told is open last ([`crate::Worker::serving`]).
    pub(crate) opened: Option<String>,
    /// Its requests on their way.
    pub(crate) started: crate::host::Started,
    /// Where the call running now shows parts of its answer ([`crate::Worker::read`]).
    pub(crate) parts: Option<crate::worker::Parts>,
    pub(crate) home_filters: Option<crate::host::HomeFilters>,
    /// The items the menu action running now acts on, by id, each with the source it came from
    /// ([`nori_model::Song::source`]): its `subsonic` calls on one go to that source.
    pub(crate) subjects: Vec<(String, Option<String>)>,
    /// The call running now only reads (a shelf, a search): once its caller goes, what it reads of the
    /// library is given up as its requests are.
    pub(crate) only_reads: bool,
    /// Its sockets and pipes.
    pub(crate) table: Resources,
    /// The platform's Bluetooth, shared with the plugin host.
    pub(crate) radio: Arc<crate::bluetooth::Radio>,
    pub(crate) usb: Arc<crate::usb::Bus>,
    /// The USB device the call running now opened last.
    pub(crate) usb_open: Option<u64>,
    /// How many reports that change a USB device it may still send: some only while a tap is handled.
    pub(crate) usb_writes: usize,
    /// What the plugins hold on the LAN.
    pub(crate) lan: Arc<crate::lan::Lan>,
    /// What its pipes may reach, and those it holds open among the plugins'.
    pub(crate) pipes: crate::pipes::Reach,
    /// Its folder.
    pub(crate) dir: std::path::PathBuf,
    pub(crate) cache: crate::cache::Cache,
    /// The host it runs in, for what outlives a call (timers, assets).
    pub(crate) plugins: std::sync::Weak<crate::Plugins>,
    /// Its calls' mark, lifted while it waits for an answer.
    pub(crate) mark: crate::safe::Mark,
}

/// An instance gone (its plugin stopped or turned off, or a call failed) lets go of what it held on
/// the LAN: its browsing, endpoints, audio and cast.
impl Drop for Host {
    fn drop(&mut self) {
        self.lan.forget(&self.id);
    }
}

impl Host {
    pub(crate) fn plugins(&self) -> Option<Arc<crate::Plugins>> {
        self.plugins.upgrade()
    }

    /// A call to the plugin ended: what it opened for that call alone goes.
    pub(crate) fn call_ended(&mut self) {
        self.started.call_ended();
        if let Some(key) = self.usb_open.take() {
            self.usb.close_key(key);
        }
    }
}

/// What every instance's imports reach beyond its own folder, shared with the plugin host.
#[derive(Clone)]
pub(crate) struct Shared {
    pub(crate) side: Arc<dyn Side>,
    pub(crate) transport: crate::Transported,
    pub(crate) radio: Arc<crate::bluetooth::Radio>,
    pub(crate) usb: Arc<crate::usb::Bus>,
    pub(crate) lan: Arc<crate::lan::Lan>,
    /// What the plugin's pipes may reach.
    pub(crate) pipes: crate::pipes::Reach,
    pub(crate) plugins: std::sync::Weak<crate::Plugins>,
}

/// A store for an instance of install `code` whose imports reach the host, with its memory capped, its calls
/// marked by `mark`. Its store, cache and pipes reach only what that install may: none once another
/// install is in its folder.
pub(crate) fn store(manifest: Arc<Manifest>, dir: &Path, shared: Shared, mark: crate::safe::Mark, code: crate::package::Code) -> Store {
    let Shared { side, transport, radio, usb, lan, mut pipes, plugins } = shared;
    let kept = store::Store::of_install(dir, code.installed.clone());
    pipes.code = Some(code);
    let host = Host {
        pipes,
        mark,
        limits: StoreLimitsBuilder::new().memory_size(MEMORY_CAP).instances(16).build(),
        id: manifest.id.clone(),
        cache: crate::cache::Cache::new(dir, manifest.cache_bytes, kept.clone()),
        store: kept,
        manifest,
        side,
        transport,
        through: None,
        opened: None,
        started: Default::default(),
        parts: None,
        home_filters: None,
        subjects: Vec::new(),
        only_reads: false,
        table: Default::default(),
        radio,
        usb,
        usb_open: None,
        usb_writes: 0,
        lan,
        dir: dir.to_path_buf(),
        plugins,
    };
    let mut s = Store(wasmtime::Store::new(engine(), State::new(host)));
    s.limiter(|state| &mut behind_mut(state).limits);
    s
}

/// An instance's store, over its [`Host`]. Made only by [`store`].
pub struct Store(wasmtime::Store<State>);

/// The host `state` was made of by [`store`].
fn behind(state: &State) -> &Host {
    state.host().expect("a plugin's store is made over a Host")
}

fn behind_mut(state: &mut State) -> &mut Host {
    state.host_mut().expect("a plugin's store is made over a Host")
}

impl Store {
    pub fn data(&self) -> &Host {
        behind(self.0.data())
    }

    pub fn data_mut(&mut self) -> &mut Host {
        behind_mut(self.0.data_mut())
    }
}

impl std::ops::Deref for Store {
    type Target = wasmtime::Store<State>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Store {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl AsContext for Store {
    type Data = State;

    fn as_context(&self) -> StoreContext<'_, State> {
        self.0.as_context()
    }
}

impl AsContextMut for Store {
    fn as_context_mut(&mut self) -> StoreContextMut<'_, State> {
        self.0.as_context_mut()
    }
}

/// A resource of `wit/` and what the host keeps for it.
pub(crate) trait Kept: 'static {
    type Entry: Send + 'static;
}

/// An instance's resources: a plugin's handle names its entry, whose type is checked at every look.
#[derive(Default)]
pub(crate) struct Resources(ResourceTable);

impl Resources {
    pub(crate) fn push<R: Kept>(&mut self, entry: R::Entry) -> Result<Resource<R>, ResourceTableError> {
        self.0.push(entry).map(|r| Resource::new_own(r.rep()))
    }

    pub(crate) fn get<R: Kept>(&self, r: &Resource<R>) -> Result<&R::Entry, ResourceTableError> {
        self.0.get(&Resource::new_borrow(r.rep()))
    }

    pub(crate) fn get_mut<R: Kept>(&mut self, r: &Resource<R>) -> Result<&mut R::Entry, ResourceTableError> {
        self.0.get_mut(&Resource::new_borrow(r.rep()))
    }

    pub(crate) fn delete<R: Kept>(&mut self, r: Resource<R>) -> Result<R::Entry, ResourceTableError> {
        debug_assert!(r.owned());
        self.0.delete(Resource::new_own(r.rep()))
    }
}

/// The linker for `component`'s own instance: the WASI its std needs, and the host interfaces in
/// [`LINKED`].
pub(crate) fn linker(component: &Component) -> Result<Linker<State>, Refusal> {
    let mut l = Linker::new(engine());
    let err = |e: wasmtime::Error| Refusal::Unreadable(format!("Could not link the plugin to its host interfaces: {e}"));
    nori_plugin_bindings::link(&mut l, component).map_err(err)?;
    Ok(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A component loaded from the kept compiled code maps that file: compiling another package in its
    /// place, which removes it, must leave what it maps as it was.
    #[test]
    fn compiling_again_leaves_the_loaded_code_as_it_was() {
        let dir = crate::testing::fixture("");
        let (made, digest) = component(&dir).unwrap();
        let (loaded, again) = component(&dir).unwrap();
        assert_eq!(again, digest, "loaded from what the first compile kept");
        std::fs::copy(crate::testing::fixture("second").join("plugin.wasm"), dir.join("plugin.wasm")).unwrap();
        let (_, other) = component(&dir).unwrap();
        assert_ne!(other, digest, "named by the package it was compiled from");
        assert!(loaded.serialize().unwrap() == made.serialize().unwrap(), "the loaded component still holds its own code");
    }
}
