//! A plugin's own instance, on a thread of its own: its calls may wait (its HTTP goes through the
//! core's transport and blocks there), so no executor of the core's ever waits on a plugin. The thread
//! ends when the last handle to it goes.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use wasmtime::component::{Component, Linker};
use wasmtime::Store;

use crate::host::{Caller, Reading};
use crate::manifest::{Manifest, Refusal};
use crate::runtime::points::provider::{Page, ProviderInfo};
use crate::runtime::{self, Exports, Host};
use crate::safe::Mark;

/// A running instance: its store and its exports.
pub struct Running {
    pub store: Store<Host>,
    pub plugin: Exports,
}

/// A call as the plugin's thread runs it; what it hands back is its next turn, a read a song went before
/// ([`Worker::read`]).
struct Job(Box<Turn>);

type Turn = dyn FnOnce(&mut Option<Running>) -> Option<Job> + Send;

impl Job {
    /// A call of one turn.
    fn once(f: impl FnOnce(&mut Option<Running>) + Send + 'static) -> Job {
        Job(Box::new(move |running| {
            f(running);
            None
        }))
    }
}

/// Where a call shows the parts of its answer that come before the whole.
pub type Parts = Box<dyn Fn(Page) + Send>;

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

/// A plugin's calls, in turn: first those a song waits for ([`Worker::ahead`]), then those something else
/// waits for, then those made in the background.
enum Queued {
    Ahead(Job),
    Now(Job),
    Later(Job),
}

/// The calls that came, for the plugin's thread.
struct Turns {
    came: mpsc::Receiver<Queued>,
    /// How many [`Queued::Ahead`] wait, counted as they are sent: a read under way stops for them.
    waiting: Arc<AtomicUsize>,
    ahead: VecDeque<Job>,
    now: VecDeque<Job>,
    later: VecDeque<Job>,
}

impl Turns {
    fn new(came: mpsc::Receiver<Queued>, waiting: Arc<AtomicUsize>) -> Turns {
        Turns { came, waiting, ahead: VecDeque::new(), now: VecDeque::new(), later: VecDeque::new() }
    }

    /// Runs the next call with `run`, waited for; false once no handle is left. A read that stopped for a
    /// song is made again before the others of its kind.
    fn next(&mut self, run: impl FnOnce(Job) -> Option<Job>) -> bool {
        loop {
            while let Ok(q) = self.came.try_recv() {
                self.take(q);
            }
            if let Some(job) = self.ahead.pop_front() {
                self.waiting.fetch_sub(1, Ordering::AcqRel);
                run(job);
                return true;
            }
            for calls in [&mut self.now, &mut self.later] {
                if let Some(job) = calls.pop_front() {
                    if let Some(again) = run(job) {
                        calls.push_front(again);
                    }
                    return true;
                }
            }
            let Ok(q) = self.came.recv() else { return false };
            self.take(q);
        }
    }

    fn take(&mut self, q: Queued) {
        match q {
            Queued::Ahead(job) => self.ahead.push_back(job),
            Queued::Now(job) => self.now.push_back(job),
            Queued::Later(job) => self.later.push_back(job),
        }
    }
}

#[derive(Default)]
struct Openings {
    /// A fresh instance resumes whichever profile the worker served last.
    last: Option<Arc<Opening>>,
    /// Each profile's last explicit opening, even across replacement cores.
    profiles: BTreeMap<String, std::sync::Weak<Opening>>,
}

impl Openings {
    fn current(&self, open: &Arc<Opening>) -> bool {
        self.profiles.get(&open.profile).is_some_and(|p| p.ptr_eq(&Arc::downgrade(open)))
    }
}

/// How a handle's calls run: as the profile it serves, their requests through its connections.
#[derive(Clone)]
struct Served {
    serves: Option<Arc<Opening>>,
    only_current: bool,
    through: Option<Arc<dyn nori_net::transport::Transport>>,
    opening: Arc<Mutex<Openings>>,
}

impl Served {
    fn current(&self) -> bool {
        self.serves.as_ref().is_some_and(|open| crate::held(&self.opening).current(open))
    }

    fn run<R: Default>(&self, running: &mut Option<Running>, job: impl FnOnce(&mut Option<Running>) -> R) -> R {
        // Even a read can reopen a retired profile and replace another account's
        // session. Drop the job (including its reply channel) before opening it.
        if let Some(serves) = &self.serves {
            if self.only_current {
                let openings = crate::held(&self.opening);
                if !openings.current(serves) {
                    return R::default();
                }
                // Settings can preview a different login under this same profile id.
                let changed = openings.last.as_ref().is_some_and(|last| !Arc::ptr_eq(last, serves));
                if let Some(r) = running.as_mut().filter(|_| changed) {
                    r.store.data_mut().opened = None;
                }
            }
            serves.open(running);
            crate::held(&self.opening).last = Some(serves.clone());
        }
        if let Some(r) = running.as_mut() {
            r.store.data_mut().through = self.through.clone();
        }
        let said = job(running);
        if let Some(r) = running.as_mut() {
            r.store.data_mut().through = None;
        }
        said
    }
}

/// A read ([`Worker::read`]) waiting for its turn, its first or one after a song went before it.
struct ReadTurn<R, F> {
    served: Served,
    caller: Arc<Caller>,
    answer: futures_channel::oneshot::Sender<R>,
    parts: Option<Parts>,
    reading: Option<Reading>,
    f: F,
}

impl<R: Send + 'static, F: Fn(&mut Store<Host>, &Exports) -> wasmtime::Result<R> + Send + 'static> ReadTurn<R, F> {
    fn job(self) -> Job {
        Job(Box::new(move |running| self.run(running)))
    }

    fn run(self, running: &mut Option<Running>) -> Option<Job> {
        let ReadTurn { served, caller, answer, parts, reading, f } = self;
        // Its caller has gone (a search typed over): the thread goes on to what is still awaited.
        if answer.is_canceled() {
            return None;
        }
        let (said, turned) = served.run(running, |running| {
            if let Some(r) = running.as_mut() {
                let host = r.store.data_mut();
                host.started.answering(Some(caller.clone()));
                host.started.reading = reading;
                host.parts = parts;
            }
            let said = attempt(running, &f);
            let turned = running.as_mut().map(|r| {
                let host = r.store.data_mut();
                host.started.answering(None);
                (host.started.reading.take(), host.parts.take())
            });
            (said, turned)
        });
        if let Some((Some(mut reading), parts)) = turned {
            if reading.stopped() {
                reading.again();
                return Some(ReadTurn { served, caller, answer, parts, reading: Some(reading), f }.job());
            }
        }
        if let Some(said) = said {
            let _ = answer.send(said);
        }
        None
    }
}

/// The handle the core calls a plugin through.
#[derive(Clone)]
pub struct Worker {
    jobs: mpsc::Sender<Queued>,
    home: Option<Arc<HomeChoices>>,
    /// Whether the plugin's manifest exports `provider-progress`; checked before queueing any job.
    progress: bool,
    opening: Arc<Mutex<Openings>>,
    /// The profile this handle's calls are made for ([`Worker::serving`]).
    serves: Option<Arc<Opening>>,
    only_current: bool,
    /// The connections this handle's calls' requests go through ([`Worker::through`]).
    through: Option<Arc<dyn nori_net::transport::Transport>>,
    /// How many calls wait to go before the others, and whether this handle's do ([`Worker::ahead`]).
    waiting: Arc<AtomicUsize>,
    ahead: bool,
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

    /// Whether this plugin's manifest exports `provider-progress` (O(1), no locks or worker wakeup).
    pub fn supports_progress(&self) -> bool {
        self.progress
    }

    /// Saves playback progress on the provider's worker. Short-circuits with zero allocations and
    /// zero worker wakeups when the plugin does not extend `provider-progress` (`Some(None)`).
    pub async fn save_progress(&self, progress: crate::wit::provider_progress::Progress) -> Option<Option<Result<(), crate::wit::types::Error>>> {
        if !self.progress {
            return Some(None);
        }
        self.call(move |s, x| x.save_progress(s, &progress)).await
    }

    /// Asks the provider's worker for a song's saved resume position in milliseconds. Short-circuits
    /// with zero allocations and zero worker wakeups when the plugin does not extend
    /// `provider-progress` (`None`).
    pub async fn resume_position(&self, id: String) -> Option<u64> {
        if !self.progress {
            return None;
        }
        self.call(move |s, x| x.resume_position(s, &id)).await.flatten()
    }

    /// Each job on its thread is marked as a call of the plugin's (`mark`), for safe mode. The plugin is
    /// compiled there, before its first call: a caller never waits for it.
    pub(crate) fn start(manifest: Arc<Manifest>, dir: PathBuf, shared: runtime::Shared, mark: Mark) -> Result<Worker, Refusal> {
        let provider = manifest.extends("provider");
        let progress = manifest.extends("provider-progress");
        let home = if provider { HomeChoices::load(&manifest, &dir) } else { None };
        let (jobs, came) = mpsc::channel::<Queued>();
        let name = format!("plugin {}", manifest.id);
        let opening: Arc<Mutex<Openings>> = Arc::default();
        let told = opening.clone();
        let waiting = Arc::new(AtomicUsize::new(0));
        let mut turns = Turns::new(came, waiting.clone());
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
                        store.data_mut().call_ended();
                    }
                    Ok(Running { store, plugin })
                };
                let mut running: Option<Running> = None;
                let mut starts = Starts::default();
                while turns.next(|job| {
                    mark.calling(|| {
                        if running.is_none() && starts.due(Instant::now()) {
                            running = make().map_err(|e| nori_model::alog::info(&format!("plugin {}: can't start: {e}", manifest.id))).ok();
                            starts.tried(running.is_some(), Instant::now());
                            let open = crate::held(&told).last.clone();
                            if let Some(open) = open {
                                open.open(&mut running);
                            }
                        }
                        if let Some(r) = running.as_mut() {
                            let _ = r.store.set_fuel(runtime::CALL_FUEL);
                        }
                        (job.0)(&mut running)
                    })
                }) {}
            })
            .map_err(|e| Refusal::Unreadable(format!("Could not instantiate the plugin component: {e}")))?;
        let worker = Worker { jobs, home, progress, opening, serves: None, only_current: false, through: None, waiting, ahead: false, info: Arc::default() };
        if provider {
            *worker.info.lock().unwrap_or_else(PoisonError::into_inner) = Some(worker.ask_info());
        }
        Ok(worker)
    }

    fn ask_info(&self) -> Arc<InfoAsked> {
        let asked = Arc::new(InfoAsked::new());
        let reply = InfoReply(asked.clone());
        let _ = self.jobs.send(Queued::Now(Job::once(move |running| {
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

    /// An explicit profile opening can carry new credentials under the same id.
    /// Reload the plugin's session once here, before calls start sharing it again.
    pub fn reopen(&self) {
        let served = self.served();
        let job = Job::once(move |running| {
            if let Some(open) = &served.serves {
                let mut openings = crate::held(&served.opening);
                openings.profiles.retain(|_, p| p.strong_count() > 0);
                openings.profiles.insert(open.profile.clone(), Arc::downgrade(open));
            }
            if let Some(r) = running.as_mut() {
                r.store.data_mut().opened = None;
            }
            served.run(running, |_| ());
        });
        let _ = self.jobs.send(Queued::Now(job));
    }

    /// Limit every call, including resumed reads, to this explicit opening.
    pub fn while_current(mut self) -> Self {
        self.only_current = true;
        self
    }

    /// Whether this handle still owns its profile's last explicit opening.
    /// Check again when applying a delayed reply outside the worker.
    pub fn is_current(&self) -> bool {
        self.served().current()
    }

    /// This handle with its calls' requests sent through `transport` (a profile's own connections), not
    /// the open profile's.
    pub fn through(&self, transport: Arc<dyn nori_net::transport::Transport>) -> Worker {
        Worker { through: Some(transport), ..self.clone() }
    }

    /// This handle with its calls made before all others, a read under way stopped for them: what a song
    /// about to play waits for.
    pub fn ahead(&self) -> Worker {
        Worker { ahead: true, ..self.clone() }
    }

    /// Whether a song's call waits for its turn ([`Worker::ahead`]).
    #[doc(hidden)]
    pub fn song_waits(&self) -> bool {
        self.waiting.load(Ordering::Acquire) > 0
    }

    fn served(&self) -> Served {
        Served { serves: self.serves.clone(), only_current: self.only_current, through: self.through.clone(), opening: self.opening.clone() }
    }

    /// `job` as this handle runs it: as the profile it serves, its requests through its connections.
    fn job(&self, job: impl FnOnce(&mut Option<Running>) + Send + 'static) -> Job {
        let served = self.served();
        Job::once(move |running| served.run(running, job))
    }

    /// Queues `job` with the calls of its kind.
    fn queue(&self, job: Job) -> Option<()> {
        let queued = match (self.ahead, nori_tasks::in_background()) {
            (true, _) => {
                self.waiting.fetch_add(1, Ordering::AcqRel);
                Queued::Ahead(job)
            }
            (false, true) => Queued::Later(job),
            (false, false) => Queued::Now(job),
        };
        self.jobs.send(queued).ok()
    }

    /// Runs `f` on the plugin's thread without waiting for it.
    pub fn post(&self, f: impl FnOnce(&mut Store<Host>, &Exports) -> wasmtime::Result<()> + Send + 'static) {
        let job = self.job(move |running| {
            attempt(running, f);
        });
        let _ = if self.ahead { self.queue(job) } else { self.jobs.send(Queued::Now(job)).ok() };
    }

    /// Runs `f` on the plugin's thread; None when it isn't running or its call failed (a trap, its
    /// budget spent). Dropped before its answer, the call is skipped, or, begun, its requests are dropped
    /// ([`crate::host::Caller`]).
    pub async fn call<R: Send + 'static>(&self, f: impl FnOnce(&mut Store<Host>, &Exports) -> wasmtime::Result<R> + Send + 'static) -> Option<R> {
        self.call_checked(false, move |s, x| f(s, x).map(Some)).await.flatten()
    }

    /// Like [`Worker::call`], but a pending change can be withdrawn (Some(None)).
    /// Check the explicit opening on the worker before a retired call can reopen
    /// its old account. The caller checks its own reservation just before writing.
    pub async fn call_checked<R: Send + 'static>(&self, require_current: bool, f: impl FnOnce(&mut Store<Host>, &Exports) -> wasmtime::Result<Option<R>> + Send + 'static) -> Option<Option<R>> {
        let (tx, rx) = futures_channel::oneshot::channel();
        let caller = Arc::new(Caller::default());
        let answering = caller.clone();
        let served = self.served();
        self.queue(Job::once(move |running| {
            if require_current && !served.current() {
                let _ = tx.send(None);
                return;
            }
            served.run(running, |running| {
                // Its caller has gone: the thread goes on to what is still awaited.
                if tx.is_canceled() {
                    return;
                }
                let attach = |running: &mut Option<Running>, c: Option<Arc<Caller>>| {
                    if let Some(r) = running.as_mut() {
                        r.store.data_mut().started.answering(c);
                    }
                };
                attach(running, Some(answering));
                let v = attempt(running, f);
                attach(running, None);
                if let Some(v) = v {
                    let _ = tx.send(v);
                }
            });
        }))?;
        let _leaves = Leaves(caller);
        rx.await.ok()
    }

    /// [`Worker::call`] for a read. Each part of its answer the plugin shows before the whole is handed to
    /// `parts` once, as it comes, on the plugin's thread. A `long` one (a playlist, a request per page of it)
    /// stops at its next request once a call made [`Worker::ahead`] waits, and `f` is run again after that
    /// one, the requests answered before answered as they were. Only for a read whose every request matters
    /// to its answer: one a plugin does without (a search's extras) would leave a poorer answer in the
    /// plugin's memory.
    pub async fn read<R: Send + 'static>(&self, long: bool, parts: Option<Parts>, f: impl Fn(&mut Store<Host>, &Exports) -> wasmtime::Result<R> + Send + 'static) -> Option<R> {
        let (answer, answered) = futures_channel::oneshot::channel();
        let caller = Arc::new(Caller::default());
        let reading = long.then(|| Reading::new(self.waiting.clone()));
        self.queue(ReadTurn { served: self.served(), caller: caller.clone(), answer, parts, reading, f }.job())?;
        let _leaves = Leaves(caller);
        answered.await.ok()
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

/// The plugin at `dir` compiled, and the install it was compiled from, while its package is still
/// the one `manifest` was read from: one installed since (a worker outlives its stop while a caller holds it)
/// never runs with this manifest's reach.
pub(crate) fn load(dir: &std::path::Path, manifest: &Manifest) -> Result<(Component, crate::package::Code), Refusal> {
    let root = dir.parent().unwrap_or(dir);
    crate::package::holding(root, || {
        let section = std::fs::read(dir.join(crate::package::MANIFEST)).map_err(|e| Refusal::Unreadable(format!("Could not read the plugin manifest: {e}")))?;
        if Manifest::of_section(&section)? != *manifest {
            return Err(Refusal::Unreadable("The plugin was replaced since its worker was made".into()));
        }
        runtime::component(dir)
    })?
}

fn compile(dir: &std::path::Path, manifest: &Manifest) -> Result<(Component, Linker<Host>, crate::package::Code), Refusal> {
    let (component, code) = load(dir, manifest)?;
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
        let job = Job::once(move |running| {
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
    r.store.data_mut().call_ended();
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

    /// A song's call goes before a page's, and a page's before those an update by itself still has waiting,
    /// each kind in its own order.
    #[test]
    fn a_songs_call_goes_before_a_pages_and_a_pages_before_the_background_ones() {
        let (jobs, came) = mpsc::channel();
        let ran = Arc::new(Mutex::new(Vec::new()));
        let call = |n: u32| -> Job {
            let ran = ran.clone();
            Job::once(move |_| ran.lock().unwrap().push(n))
        };
        for n in 0..3 {
            jobs.send(Queued::Later(call(n))).unwrap();
        }
        let waiting = Arc::new(AtomicUsize::new(1));
        let mut turns = Turns::new(came, waiting.clone());
        let run = |job: Job| (job.0)(&mut None);
        turns.next(run);
        for n in 10..12 {
            jobs.send(Queued::Now(call(n))).unwrap();
        }
        jobs.send(Queued::Ahead(call(20))).unwrap();
        drop(jobs);
        while turns.next(run) {}
        assert_eq!(*ran.lock().unwrap(), [0, 20, 10, 11, 1, 2]);
        assert_eq!(waiting.load(Ordering::Acquire), 0, "none waits any more");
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

    #[test]
    fn progress_calls_short_circuit_without_queueing_when_unsupported() {
        use crate::wit::provider_progress::{Progress, State};
        use std::future::Future;
        use std::task::{Context, Poll, Waker};

        let (jobs, came) = mpsc::channel();
        let worker = Worker {
            jobs,
            home: None,
            progress: false,
            opening: Arc::default(),
            serves: None,
            only_current: false,
            through: None,
            waiting: Arc::new(AtomicUsize::new(0)),
            ahead: false,
            info: Arc::default(),
        };
        assert!(!worker.supports_progress());
        let mut cx = Context::from_waker(Waker::noop());
        let mut save = std::pin::pin!(worker.save_progress(Progress { id: "s1".into(), position_ms: 12_345, state: State::Paused }));
        assert!(matches!(save.as_mut().poll(&mut cx), Poll::Ready(Some(None))));
        let mut resume = std::pin::pin!(worker.resume_position("s1".into()));
        assert_eq!(resume.as_mut().poll(&mut cx), Poll::Ready(None));
        assert!(came.try_recv().is_err(), "no job was queued to wake the worker thread");
    }
}
