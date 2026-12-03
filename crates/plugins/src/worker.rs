//! A plugin's own instance, on a thread of its own: its calls may wait (its HTTP goes through the
//! core's transport and blocks there), so no executor of the core's ever waits on a plugin. The thread
//! ends when the last handle to it goes.

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};

use wasmtime::component::Component;
use wasmtime::Store;

use crate::host::Caller;
use crate::manifest::{Manifest, Refusal};
use crate::runtime::points::provider::ProviderInfo;
use crate::runtime::{self, types, Host, Plugin};
use crate::safe::Mark;

/// A running instance: its store and its exports.
pub struct Running {
    pub store: Store<Host>,
    pub plugin: Plugin,
}

type Job = Box<dyn FnOnce(&mut Option<Running>) + Send>;

/// Where a call shows the parts of its answer that come before the whole.
pub(crate) type Parts = Box<dyn Fn(types::PlaylistPage) + Send>;

/// What an instance is told before its calls ([`Worker::opens`]).
type Opening = Arc<dyn Fn(&mut Store<Host>, &Plugin) -> wasmtime::Result<()> + Send + Sync>;

type ProviderAnswer = Option<Option<ProviderInfo>>;

/// Completes the first info request when its job runs or is dropped.
struct InfoReply(Arc<OnceLock<ProviderAnswer>>);

impl InfoReply {
    fn send(self, answer: ProviderAnswer) {
        let _ = self.0.set(answer);
    }
}

impl Drop for InfoReply {
    fn drop(&mut self) {
        let _ = self.0.get_or_init(|| None);
    }
}

/// The handle the core calls a plugin through.
#[derive(Clone)]
pub struct Worker {
    jobs: mpsc::Sender<Job>,
    opening: Arc<Mutex<Option<Opening>>>,
    /// A provider's info, set by its first call: None when it didn't answer, or is no provider.
    info: Arc<OnceLock<ProviderAnswer>>,
}

impl Worker {
    /// Each job on its thread is marked as a call of the plugin's (`mark`), for safe mode.
    pub(crate) fn start(manifest: Arc<Manifest>, dir: PathBuf, component: Component, shared: runtime::Shared, mark: Mark) -> Result<Worker, Refusal> {
        let linker = runtime::linker(&component)?;
        let provider = manifest.extends("provider");
        let (jobs, rx) = mpsc::channel::<Job>();
        let name = format!("plugin {}", manifest.id);
        let opening: Arc<Mutex<Option<Opening>>> = Arc::default();
        let told = opening.clone();
        std::thread::Builder::new()
            .name(name)
            .spawn(move || {
                // A fresh instance (the first, or one after a call failed), started when it has a lifecycle.
                let make = || -> wasmtime::Result<Running> {
                    let mut store = runtime::store(manifest.clone(), &dir, shared.clone(), mark.clone());
                    store.set_fuel(runtime::CALL_FUEL)?;
                    let plugin = Plugin::instantiate(&mut store, &component, &linker)?;
                    if manifest.extends("lifecycle") {
                        plugin.nori_plugin_lifecycle().call_start(&mut store)?;
                    }
                    Ok(Running { store, plugin })
                };
                let mut running: Option<Running> = None;
                for job in rx {
                    mark.calling(|| {
                        if running.is_none() {
                            running = make().map_err(|e| nori_model::alog::info(&format!("plugin {}: can't start: {e}", manifest.id))).ok();
                            let open = told.lock().expect("not poisoned").clone();
                            if let Some(open) = open {
                                attempt(&mut running, |store, plugin| open(store, plugin));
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
        let info: Arc<OnceLock<ProviderAnswer>> = Arc::default();
        if provider {
            let reply = InfoReply(info.clone());
            let _ = jobs.send(Box::new(move |running| {
                reply.send(attempt(running, |store, plugin| plugin.nori_plugin_provider().call_info(store)));
            }));
        } else {
            let _ = info.set(None);
        }
        Ok(Worker { jobs, opening, info })
    }

    /// The provider's info as it said it (what its add form asks, how its account signs in); None
    /// when it didn't answer (it can't start, or trapped). It never changes while the plugin runs, so
    /// it is asked once, as its first call, and asking here never waits behind the plugin's other
    /// calls (a read on its way over the network).
    pub fn provider_info(&self) -> Option<Option<ProviderInfo>> {
        self.info.wait().clone()
    }

    /// Tells the instance `f` now, and each fresh one (started after a failed call) before its calls:
    /// what a plugin keeps in memory, such as the profile open.
    pub fn opens(&self, f: impl Fn(&mut Store<Host>, &Plugin) -> wasmtime::Result<()> + Send + Sync + 'static) {
        let (f, opening): (Opening, _) = (Arc::new(f), self.opening.clone());
        let _ = self.jobs.send(Box::new(move |running| {
            *opening.lock().expect("not poisoned") = Some(f.clone());
            attempt(running, |store, plugin| f(store, plugin));
        }));
    }

    /// Runs `f` on the plugin's thread without waiting for it.
    pub fn post(&self, f: impl FnOnce(&mut Store<Host>, &Plugin) -> wasmtime::Result<()> + Send + 'static) {
        let _ = self.jobs.send(Box::new(move |running| {
            attempt(running, f);
        }));
    }

    /// Runs `f` on the plugin's thread; None when it isn't running or its call failed (a trap, its
    /// budget spent). Dropped before its answer, the call is skipped, or, begun, its requests are dropped
    /// ([`crate::host::Caller`]).
    pub async fn call<R: Send + 'static>(&self, f: impl FnOnce(&mut Store<Host>, &Plugin) -> wasmtime::Result<R> + Send + 'static) -> Option<R> {
        self.answer(None, f).await
    }

    /// [`Worker::call`], each part of its answer the plugin shows before the whole (`parts`) handed to
    /// `parts` as it comes, on the plugin's thread.
    pub async fn call_in_parts<R: Send + 'static>(&self, parts: impl Fn(types::PlaylistPage) + Send + 'static, f: impl FnOnce(&mut Store<Host>, &Plugin) -> wasmtime::Result<R> + Send + 'static) -> Option<R> {
        self.answer(Some(Box::new(parts)), f).await
    }

    async fn answer<R: Send + 'static>(&self, parts: Option<Parts>, f: impl FnOnce(&mut Store<Host>, &Plugin) -> wasmtime::Result<R> + Send + 'static) -> Option<R> {
        let (tx, rx) = futures_channel::oneshot::channel();
        let caller = Arc::new(Caller::default());
        let answering = caller.clone();
        let job: Job = Box::new(move |running| {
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
        self.jobs.send(job).ok()?;
        let _leaves = Leaves(caller);
        rx.await.ok()
    }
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
    /// Runs `f` on the plugin's thread with a decider's fuel and waits at most `budget` on `clock` for
    /// it; None past it, or when its call failed. An answer that comes later is dropped, and a call
    /// whose caller has gone by its turn is skipped.
    pub(crate) fn decide<R: Send + 'static>(&self, clock: &dyn nori_tasks::Tasks, budget: std::time::Duration, f: impl FnOnce(&mut Store<Host>, &Plugin) -> wasmtime::Result<R> + Send + 'static) -> Option<R> {
        let (began, begun) = futures_channel::oneshot::channel();
        let (answer, answered) = futures_channel::oneshot::channel();
        let job: Job = Box::new(move |running| {
            let Some(r) = running.as_mut() else { return };
            if r.store.set_fuel(DECIDE_FUEL).is_err() {
                return;
            }
            // Its caller has gone (it waited past its budget): the thread goes on to what is still awaited.
            if began.send(()).is_err() {
                return;
            }
            let _ = answer.send(attempt(running, f));
        });
        let out_of_time = clock.sleep(budget);
        self.jobs.send(job).ok()?;
        let mut got = None;
        let asked = async {
            if begun.await.is_ok() {
                got = answered.await.ok().flatten();
            }
        };
        nori_tasks::block_on(crate::timers::before(asked, out_of_time));
        got
    }
}

/// `f` on the running instance; a failed call lets it go, and the next job starts a fresh one.
fn attempt<R>(running: &mut Option<Running>, f: impl FnOnce(&mut Store<Host>, &Plugin) -> wasmtime::Result<R>) -> Option<R> {
    let r = running.as_mut()?;
    let called = f(&mut r.store, &r.plugin);
    r.store.data_mut().started.call_ended();
    match called {
        Ok(v) => Some(v),
        Err(e) => {
            nori_model::alog::info(&format!("plugin {}: a call failed: {e}", r.store.data().id));
            *running = None;
            None
        }
    }
}
