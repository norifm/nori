//! A plugin's own instance, on a thread of its own: its calls may wait (its HTTP goes through the
//! core's transport and blocks there), so no executor of the core's ever waits on a plugin. The thread
//! ends when the last handle to it goes.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use wasmtime::component::{Component, Linker};
use wasmtime::Store;

use crate::host::Caller;
use crate::manifest::{Manifest, Refusal};
use crate::runtime::points::provider::{Page, ProviderInfo};
use crate::runtime::{self, Exports, Host};
use crate::safe::Mark;

/// A running instance: its store and its exports.
pub struct Running {
    pub store: Store<Host>,
    pub plugin: Exports,
}

type Job = Box<dyn FnOnce(&mut Option<Running>) + Send>;

/// Where a call shows the parts of its answer that come before the whole.
pub(crate) type Parts = Box<dyn Fn(Page) + Send>;

/// What tells an instance a profile is the one open.
type Opens = Box<dyn Fn(&mut Store<Host>, &Exports) -> wasmtime::Result<()> + Send + Sync>;

/// A profile a provider's calls are made for ([`Worker::serving`]): its id, and what tells the instance
/// it is the one open.
pub struct Opening {
    profile: String,
    open: Opens,
}

impl Opening {
    /// Opens it in `running` unless it is open there already.
    fn open(&self, running: &mut Option<Running>) {
        if running.as_ref().is_none_or(|r| r.store.data().opened.as_deref() == Some(self.profile.as_str())) {
            return;
        }
        attempt(running, |store, plugin| (self.open)(store, plugin));
        if let Some(r) = running.as_mut() {
            r.store.data_mut().opened = Some(self.profile.clone());
        }
    }
}

type ProviderAnswer = Option<Option<ProviderInfo>>;

/// How long after a provider's info is asked a look waits for it: the plugin compiles and starts before
/// its first answer (seconds after an update, or a start on the network), and an ask again waits behind
/// the calls before it. A look then (the window drawing its profiles, a form being opened) goes on
/// without it, and shows the answer at a later look.
const INFO_WAIT: Duration = Duration::from_millis(500);

/// A provider's info asked of its instance: its answer once it comes.
struct InfoAsked {
    answer: Mutex<Option<ProviderAnswer>>,
    came: Condvar,
    /// Until when a look waits for the answer ([`INFO_WAIT`]).
    waited: Instant,
}

impl InfoAsked {
    fn new() -> InfoAsked {
        InfoAsked { answer: Mutex::default(), came: Condvar::new(), waited: Instant::now() + INFO_WAIT }
    }

    fn set(&self, answer: ProviderAnswer) {
        self.answer.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(answer);
        self.came.notify_all();
    }

    /// Its answer; None while it is on its way past [`INFO_WAIT`] after the ask.
    fn wait(&self) -> Option<ProviderAnswer> {
        let answer = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
        let left = self.waited.saturating_duration_since(Instant::now());
        self.came.wait_timeout_while(answer, left, |a| a.is_none()).unwrap_or_else(PoisonError::into_inner).0.clone()
    }
}

/// Completes an info request when its job runs or is dropped.
struct InfoReply(Arc<InfoAsked>);

impl InfoReply {
    fn send(self, answer: ProviderAnswer) {
        self.0.set(answer);
    }
}

impl Drop for InfoReply {
    fn drop(&mut self) {
        self.0.set(None);
    }
}

/// A provider's Home choices, shared by every profile it serves. Reading the cache key never
/// waits for a plugin call or a file read.
struct HomeChoices(Mutex<BTreeMap<String, u32>>);

impl HomeChoices {
    fn load(manifest: &Manifest, dir: &std::path::Path) -> Option<Arc<Self>> {
        let rows = manifest.rows.iter().filter(|r| r.kind == crate::RowKind::Choice && r.id.starts_with("home_"));
        let mut choices = BTreeMap::new();
        for r in rows {
            let bytes = crate::store::Store::new(dir).get(&format!("{}{}", crate::ROWS, r.id));
            let choice = match bytes.and_then(|b| crate::Value::decode(&b)) {
                Some(crate::Value::Choice(i)) if (i as usize) < r.options.len() => i,
                _ => r.default.unwrap_or_default() as u32,
            };
            choices.insert(r.id.clone(), choice);
        }
        (!choices.is_empty()).then(|| Arc::new(Self(Mutex::new(choices))))
    }
}

/// A plugin's calls, in turn: first those something waits for, then those made in the background.
enum Queued {
    Now(Job),
    Later(Job),
}

/// The calls that came, for the plugin's thread.
struct Turns {
    came: mpsc::Receiver<Queued>,
    now: std::collections::VecDeque<Job>,
    later: std::collections::VecDeque<Job>,
}

impl Iterator for Turns {
    type Item = Job;

    /// The next call, waited for; None once no handle is left.
    fn next(&mut self) -> Option<Job> {
        loop {
            while let Ok(q) = self.came.try_recv() {
                self.take(q);
            }
            if let Some(job) = self.now.pop_front().or_else(|| self.later.pop_front()) {
                return Some(job);
            }
            let q = self.came.recv().ok()?;
            self.take(q);
        }
    }
}

impl Turns {
    fn take(&mut self, q: Queued) {
        match q {
            Queued::Now(job) => self.now.push_back(job),
            Queued::Later(job) => self.later.push_back(job),
        }
    }
}

/// The handle the core calls a plugin through.
#[derive(Clone)]
pub struct Worker {
    jobs: mpsc::Sender<Queued>,
    home: Option<Arc<HomeChoices>>,
    /// The profile the instance served last: a fresh one opens it before its calls.
    opening: Arc<Mutex<Option<Arc<Opening>>>>,
    /// The profile this handle's calls are made for ([`Worker::serving`]).
    serves: Option<Arc<Opening>>,
    /// The connections this handle's calls' requests go through ([`Worker::through`]).
    through: Option<Arc<dyn nori_net::transport::Transport>>,
    /// A provider's info, asked as its first call and again after it didn't answer; None for a plugin
    /// that is no provider.
    info: Arc<Mutex<Option<Arc<InfoAsked>>>>,
}

impl Worker {
    /// The provider's selected Home options, in a stable order.
    pub fn home_scope(&self) -> String {
        let Some(home) = &self.home else { return String::new() };
        crate::held(&home.0).iter().map(|(row, i)| format!("/{row}={i}")).collect()
    }

    pub(crate) fn change_home(&self, row: &str, choice: u32) -> bool {
        let Some(home) = &self.home else { return false };
        let mut choices = crate::held(&home.0);
        let Some(i) = choices.get_mut(row) else { return false };
        std::mem::replace(i, choice) != choice
    }

    /// Each job on its thread is marked as a call of the plugin's (`mark`), for safe mode. The plugin is
    /// compiled there, before its first call: a caller never waits for it.
    pub(crate) fn start(manifest: Arc<Manifest>, dir: PathBuf, shared: runtime::Shared, mark: Mark) -> Result<Worker, Refusal> {
        let provider = manifest.extends("provider");
        let home = if provider { HomeChoices::load(&manifest, &dir) } else { None };
        let (jobs, came) = mpsc::channel::<Queued>();
        let name = format!("plugin {}", manifest.id);
        let opening: Arc<Mutex<Option<Arc<Opening>>>> = Arc::default();
        let told = opening.clone();
        std::thread::Builder::new()
            .name(name)
            .spawn(move || {
                // Compiled once it can be, with the install it was compiled from.
                let mut compiled: Option<(Component, Linker<Host>, crate::package::Code)> = None;
                // A fresh instance (the first, or one after a call failed), started when it has a lifecycle.
                let mut make = || -> wasmtime::Result<Running> {
                    let (component, linker, code) = match compiled.as_ref() {
                        Some(c) => c,
                        None => compiled.insert(compile(&dir, &manifest).map_err(wasmtime::Error::msg)?),
                    };
                    let mut store = runtime::store(manifest.clone(), &dir, shared.clone(), mark.clone(), code.clone());
                    store.set_fuel(runtime::CALL_FUEL)?;
                    let plugin = Exports::instantiate(&mut store, component, linker)?;
                    if manifest.extends("lifecycle") {
                        plugin.nori_plugin_lifecycle().call_start(&mut store)?;
                        // What it started and never took is no first call's.
                        store.data_mut().started.call_ended();
                        if !manifest.usb.is_empty() {
                            store.data().usb.call_ended(&manifest.id);
                        }
                    }
                    Ok(Running { store, plugin })
                };
                let mut running: Option<Running> = None;
                let mut starts = Starts::default();
                for job in (Turns { came, now: Default::default(), later: Default::default() }) {
                    mark.calling(|| {
                        if running.is_none() && starts.due(Instant::now()) {
                            running = make().map_err(|e| nori_model::alog::info(&format!("plugin {}: can't start: {e}", manifest.id))).ok();
                            starts.tried(running.is_some(), Instant::now());
                            let open = told.lock().unwrap_or_else(PoisonError::into_inner).clone();
                            if let Some(open) = open {
                                open.open(&mut running);
                            }
                        }
                        if let Some(r) = running.as_mut() {
                            let _ = r.store.set_fuel(runtime::CALL_FUEL);
                        }
                        job(&mut running);
                    });
                }
            })
            .map_err(|e| Refusal::Unreadable(format!("Could not instantiate the plugin component: {e}")))?;
        let worker = Worker { jobs, home, opening, serves: None, through: None, info: Arc::default() };
        if provider {
            *worker.info.lock().unwrap_or_else(PoisonError::into_inner) = Some(worker.ask_info());
        }
        Ok(worker)
    }

    fn ask_info(&self) -> Arc<InfoAsked> {
        let asked = Arc::new(InfoAsked::new());
        let reply = InfoReply(asked.clone());
        let _ = self.jobs.send(Queued::Now(Box::new(move |running| {
            reply.send(attempt(running, |store, plugin| plugin.nori_plugin_provider().call_info(store)));
        })));
        asked
    }

    /// The provider's info as it said it (what its add form asks, how its account signs in); None
    /// when it didn't answer (it can't start, or trapped), and asked again on the next look, as a fresh
    /// instance may answer. It never changes while the plugin runs, so it is asked as its first call,
    /// and the first ask never waits behind the plugin's other calls (a read on its way over the
    /// network). A look waits for an answer at most [`INFO_WAIT`] after its ask, then answers None until
    /// it comes.
    pub fn provider_info(&self) -> Option<Option<ProviderInfo>> {
        let asked = self.info.lock().unwrap_or_else(PoisonError::into_inner).clone()?;
        match asked.wait() {
            Some(Some(said)) => return Some(said),
            None => return None,
            Some(None) => {}
        }
        let again = {
            let mut info = self.info.lock().unwrap_or_else(PoisonError::into_inner);
            if info.as_ref().is_some_and(|i| Arc::ptr_eq(i, &asked)) {
                *info = Some(self.ask_info());
            }
            info.clone()?
        };
        again.wait().flatten()
    }

    /// This handle with its calls made for profile `profile`: one plugin serves every profile of its
    /// kind (a group's members among them), so before a call the instance is told `open` (the profile's
    /// open, which a plugin keeps in memory) when it last served another. A fresh instance (started
    /// after a failed call) opens the profile it served last before its calls.
    pub fn serving(&self, profile: String, open: impl Fn(&mut Store<Host>, &Exports) -> wasmtime::Result<()> + Send + Sync + 'static) -> Worker {
        Worker { serves: Some(Arc::new(Opening { profile, open: Box::new(open) })), ..self.clone() }
    }

    /// This handle with its calls' requests sent through `transport` (a profile's own connections), not
    /// the open profile's.
    pub fn through(&self, transport: Arc<dyn nori_net::transport::Transport>) -> Worker {
        Worker { through: Some(transport), ..self.clone() }
    }

    /// `job` as this handle runs it: as the profile it serves, its requests through its connections.
    fn job(&self, job: impl FnOnce(&mut Option<Running>) + Send + 'static) -> Job {
        let (serves, through, opening) = (self.serves.clone(), self.through.clone(), self.opening.clone());
        Box::new(move |running| {
            if let Some(serves) = serves {
                serves.open(running);
                *opening.lock().unwrap_or_else(PoisonError::into_inner) = Some(serves);
            }
            if let Some(r) = running.as_mut() {
                r.store.data_mut().through = through;
            }
            job(running);
            if let Some(r) = running.as_mut() {
                r.store.data_mut().through = None;
            }
        })
    }

    /// Runs `f` on the plugin's thread without waiting for it.
    pub fn post(&self, f: impl FnOnce(&mut Store<Host>, &Exports) -> wasmtime::Result<()> + Send + 'static) {
        let _ = self.jobs.send(Queued::Now(self.job(move |running| {
            attempt(running, f);
        })));
    }

    /// Runs `f` on the plugin's thread; None when it isn't running or its call failed (a trap, its
    /// budget spent). Dropped before its answer, the call is skipped, or, begun, its requests are dropped
    /// ([`crate::host::Caller`]).
    pub async fn call<R: Send + 'static>(&self, f: impl FnOnce(&mut Store<Host>, &Exports) -> wasmtime::Result<R> + Send + 'static) -> Option<R> {
        self.answer(None, f).await
    }

    /// [`Worker::call`], each part of its answer the plugin shows before the whole (`parts`) handed to
    /// `parts` as it comes, on the plugin's thread.
    pub async fn call_in_parts<R: Send + 'static>(&self, parts: impl Fn(Page) + Send + 'static, f: impl FnOnce(&mut Store<Host>, &Exports) -> wasmtime::Result<R> + Send + 'static) -> Option<R> {
        self.answer(Some(Box::new(parts)), f).await
    }

    async fn answer<R: Send + 'static>(&self, parts: Option<Parts>, f: impl FnOnce(&mut Store<Host>, &Exports) -> wasmtime::Result<R> + Send + 'static) -> Option<R> {
        let (tx, rx) = futures_channel::oneshot::channel();
        let caller = Arc::new(Caller::default());
        let answering = caller.clone();
        let job = self.job(move |running| {
            // Its caller has gone (a search typed over): the thread goes on to what is still awaited.
            if tx.is_canceled() {
                return;
            }
            let attach = |running: &mut Option<Running>, c: Option<Arc<Caller>>, parts: Option<Parts>| {
                if let Some(r) = running.as_mut() {
                    r.store.data_mut().started.answering(c);
                    r.store.data_mut().parts = parts;
                }
            };
            attach(running, Some(answering), parts);
            let v = attempt(running, f);
            attach(running, None, None);
            if let Some(v) = v {
                let _ = tx.send(v);
            }
        });
        self.jobs.send(if nori_tasks::in_background() { Queued::Later(job) } else { Queued::Now(job) }).ok()?;
        let _leaves = Leaves(caller);
        rx.await.ok()
    }
}

/// When a plugin that can't start is tried again. Every call asks for it, and each try can compile it on all
/// cores: after five in a row that failed the calls go unanswered at once for a second, then for twice as
/// long each time, up to [`START_WAIT_MOST`].
#[derive(Default)]
struct Starts {
    failed: u32,
    next: Option<Instant>,
}

const START_WAIT_MOST: Duration = Duration::from_secs(60);

impl Starts {
    fn due(&self, now: Instant) -> bool {
        self.next.is_none_or(|next| now >= next)
    }

    fn tried(&mut self, started: bool, now: Instant) {
        self.failed = if started { 0 } else { self.failed.saturating_add(1) };
        self.next = (self.failed > 4).then(|| now + Duration::from_secs(1 << (self.failed - 5).min(6)).min(START_WAIT_MOST));
    }
}

/// The plugin at `dir` compiled and linked, and the install it was compiled from, while its package is still
/// the one `manifest` was read from: one installed since (a worker outlives its stop while a caller holds it)
/// never runs with this manifest's reach.
fn compile(dir: &std::path::Path, manifest: &Manifest) -> Result<(Component, Linker<Host>, crate::package::Code), Refusal> {
    let root = dir.parent().unwrap_or(dir);
    let (component, code) = crate::package::holding(root, || {
        let section = std::fs::read(dir.join(crate::package::MANIFEST)).map_err(|e| Refusal::Unreadable(format!("Could not read the plugin manifest: {e}")))?;
        if Manifest::of_section(&section)? != *manifest {
            return Err(Refusal::Unreadable("The plugin was replaced since its worker was made".into()));
        }
        runtime::component(dir)
    })??;
    let linker = runtime::linker(&component)?;
    Ok((component, linker, code))
}

/// Lets the call go when its caller does.
struct Leaves(Arc<Caller>);

impl Drop for Leaves {
    fn drop(&mut self) {
        self.0.leave();
    }
}

/// Fuel for a decider's call: well under a call's, a few hundred ms of work.
pub(crate) const DECIDE_FUEL: u64 = 2_000_000_000;

impl Worker {
    /// Runs `f` on the plugin's thread with a decider's fuel; None when its call failed. Dropped before
    /// its turn (its caller's budget spent, [`crate::Plugins::within`]), the call is skipped.
    pub(crate) async fn decide<R: Send + 'static>(&self, f: impl FnOnce(&mut Store<Host>, &Exports) -> wasmtime::Result<R> + Send + 'static) -> Option<R> {
        let (answer, answered) = futures_channel::oneshot::channel();
        let job: Job = Box::new(move |running| {
            // Its caller has gone: the thread goes on to what is still awaited.
            if answer.is_canceled() {
                return;
            }
            let Some(r) = running.as_mut() else { return };
            if r.store.set_fuel(DECIDE_FUEL).is_err() {
                return;
            }
            let _ = answer.send(attempt(running, f));
        });
        self.jobs.send(Queued::Now(job)).ok()?;
        answered.await.ok().flatten()
    }
}

/// `f` on the running instance; a failed call lets it go, and the next job starts a fresh one.
fn attempt<R>(running: &mut Option<Running>, f: impl FnOnce(&mut Store<Host>, &Exports) -> wasmtime::Result<R>) -> Option<R> {
    let r = running.as_mut()?;
    let called = f(&mut r.store, &r.plugin);
    let host = r.store.data_mut();
    host.started.call_ended();
    if !host.manifest.usb.is_empty() {
        host.usb.call_ended(&host.id);
    }
    match called {
        Ok(v) => Some(v),
        Err(e) => {
            nori_model::alog::info(&format!("plugin {}: a call failed: {e}", r.store.data().id));
            *running = None;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page's call goes before those an update by itself still has waiting, each kind in its own order.
    #[test]
    fn a_pages_call_goes_before_the_background_ones() {
        let (jobs, came) = mpsc::channel();
        let ran = Arc::new(Mutex::new(Vec::new()));
        let call = |n: u32| -> Job {
            let ran = ran.clone();
            Box::new(move |_| ran.lock().unwrap().push(n))
        };
        for n in 0..3 {
            jobs.send(Queued::Later(call(n))).unwrap();
        }
        let mut turns = Turns { came, now: Default::default(), later: Default::default() };
        turns.next().unwrap()(&mut None);
        for n in 10..12 {
            jobs.send(Queued::Now(call(n))).unwrap();
        }
        drop(jobs);
        turns.for_each(|job| job(&mut None));
        assert_eq!(*ran.lock().unwrap(), [0, 10, 11, 1, 2]);
        assert!(!nori_tasks::in_background());
        let mut work = std::pin::pin!(nori_tasks::background(async { nori_tasks::in_background() }));
        assert_eq!(std::future::Future::poll(work.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())), std::task::Poll::Ready(true));
        assert!(!nori_tasks::in_background(), "only while it runs");
    }

    #[test]
    fn a_plugin_that_cant_start_is_tried_ever_more_rarely() {
        let mut now = Instant::now();
        let mut starts = Starts::default();
        let mut waits = Vec::new();
        for _ in 0..12 {
            assert!(starts.due(now));
            starts.tried(false, now);
            let wait = starts.next.map_or(Duration::ZERO, |next| next - now);
            assert_eq!(starts.due(now), wait.is_zero());
            waits.push(wait.as_secs());
            now += wait;
        }
        assert_eq!(waits, [0, 0, 0, 0, 1, 2, 4, 8, 16, 32, 60, 60]);
        starts.tried(true, now);
        starts.tried(false, now);
        assert!(starts.due(now), "one that started before is tried again at once");
    }
}
