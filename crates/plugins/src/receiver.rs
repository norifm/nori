//! An active provider's protocol runs on a separate worker. A slow library
//! request cannot delay its clock replies. Only text, controls and state cross
//! this boundary. Socket I/O and every audio packet stay in the native host.

use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};

use futures_channel::oneshot;
use wasmtime::component::Linker;
use wasmtime::{Store, StoreLimitsBuilder};

use crate::runtime::{
    self,
    receiver::{Action, Event, GuestIndices},
};
use crate::{held, safe, worker, Manifest, Plugins};

type Stop = Box<dyn FnOnce() + Send>;

struct Call {
    event: Event,
    now_us: i64,
    reply: oneshot::Sender<Vec<Action>>,
}

pub(crate) struct Active {
    id: String,
    /// Closing the one sender wakes a worker waiting for the next event.
    live: Mutex<Option<(mpsc::SyncSender<Call>, Stop)>>,
}

impl Active {
    fn stop(&self) -> Option<Stop> {
        held(&self.live).take().map(|(_, stop)| stop)
    }
}

/// A single profile's isolated receiver. Drop this handle when the profile
/// closes. Its plugin instance and all protocol state go with it.
pub struct Receiver(Arc<Active>);

impl Receiver {
    /// Whether this profile still owns the receiver. A failed call while
    /// active is a plugin error. One after revocation is ordinary teardown.
    pub fn active(&self) -> bool {
        held(&self.0.live).is_some()
    }

    /// One event at a time. None ends this session, including on a guest trap.
    pub async fn receive(&mut self, input: Event, now_us: i64) -> Option<Vec<Action>> {
        let (reply, result) = oneshot::channel();
        held(&self.0.live).as_ref()?.0.try_send(Call { event: input, now_us, reply }).ok()?;
        let actions = result.await.ok()?;
        self.active().then_some(actions)
    }
}

impl Plugins {
    /// Start the active profile's provider as a receiver. `stopped` should only
    /// signal cancellation. It fires on replacement, disable or removal.
    pub fn receiver(&self, id: &str, stopped: impl FnOnce() + Send + 'static) -> Option<Receiver> {
        // As for worker(), a stop must see this instance if we saw the old manifest.
        let workers = held(&self.workers);
        let manifest = self.running_manifest(id).filter(|m| m.receives())?;
        let dir = self.folder(id);
        let mark = self.marks.mark(id, safe::Caller::Receiver);
        let (send, calls) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name(format!("receiver {id}"))
            .spawn(move || {
                if let Err(e) = run(&dir, &manifest, mark, calls) {
                    nori_model::alog::info(&format!("plugin {}: its receiver stopped: {e}", manifest.id));
                }
            })
            .ok()?;
        let active = Arc::new(Active { id: id.into(), live: Mutex::new(Some((send, Box::new(stopped)))) });
        let previous = std::mem::replace(&mut *held(&self.receiver), Arc::downgrade(&active)).upgrade().and_then(|a| a.stop());
        drop(workers);
        if let Some(stop) = previous {
            stop();
        }
        Some(Receiver(active))
    }

    /// Called under the workers lock. Notify the host after releasing it.
    pub(crate) fn stop_receiver(&self, id: &str) -> Option<Stop> {
        held(&self.receiver).upgrade().filter(|a| a.id == id)?.stop()
    }
}

fn run(dir: &Path, manifest: &Manifest, mark: safe::Mark, calls: mpsc::Receiver<Call>) -> wasmtime::Result<()> {
    // A profile closed before its first event need not touch the plugin on disk.
    let Ok(first) = calls.recv() else { return Ok(()) };
    let (component, _) = worker::load(dir, manifest).map_err(wasmtime::Error::msg)?;
    // No lifecycle, shared LAN ownership, HTTP, or other host calls in this
    // instance. Allow the same WASI clocks and randomness as the provider.
    let mut linker = Linker::new(runtime::engine());
    nori_plugin_bindings::link_receiver(&mut linker, &component)?;
    let limits = StoreLimitsBuilder::new().memory_size(64 << 20).instances(16).build();
    let mut store = Store::new(runtime::engine(), limits);
    store.limiter(|limits| limits);
    store.set_fuel(worker::DECIDE_FUEL)?;
    let receiver = mark.calling(|| {
        let plugin = linker.instantiate_pre(&component)?;
        let receiver = GuestIndices::new(&plugin)?;
        let instance = plugin.instantiate(&mut store)?;
        receiver.load(&mut store, &instance)
    })?;
    for Call { event, now_us, reply } in std::iter::once(first).chain(calls) {
        if reply.is_canceled() {
            break;
        }
        store.set_fuel(worker::DECIDE_FUEL)?;
        let actions = mark.calling(|| receiver.call_receive(&mut store, &event, now_us))?;
        if reply.send(actions).is_err() {
            break;
        }
    }
    Ok(())
}
