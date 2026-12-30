//! The queue the app plays: list and order (playlist.rs), songs by id (queue.rs), transport rules
//! (rules.rs), the sleep timer (sleep.rs), what plugins decide instead (deciders.rs), refilling (autofill.rs), the rest of a page's songs joining (follow.rs), the offline bridge (bridge.rs), the audible song (heard.rs), play
//! counting (scrobble.rs), play actions (actions.rs), the buffer while sound pages are tuned (tuning.rs) and
//! the undo of a song taken out (undo.rs).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use nori_automix::planner::Planner;
use nori_settings::settings_store::Settings;
use parking_lot::Mutex;

pub mod actions;
pub mod autofill;
pub mod bridge;
pub mod deciders;
mod flow;
pub mod follow;
pub mod heard;
pub mod measuring;
pub mod mix_view;
pub mod playlist;
pub mod queue;
pub mod rules;
pub mod scrobble;
pub mod sleep;
pub mod tuning;
pub mod undo;

/// One app's queue: the list, the songs by id, what the transport rules remember, the refill and the
/// play counting, with the settings, the open profile's database and the transition planner they use.
/// The platform holds one for the app and hands it to each profile's core; tests make their own.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct Session {
    pub settings: Arc<Settings>,
    pub db: Arc<nori_db::Profile>,
    pub planner: Arc<Planner>,
    queue: Mutex<playlist::Queue>,
    /// A pause can arrive while a refill holds the queue lock.
    next_cancelled: Arc<AtomicBool>,
    /// Taken inside the queue's lock, never around it.
    store: Arc<Mutex<queue::Store>>,
    controls: Mutex<rules::Controls>,
    scrobbler: Mutex<scrobble::Scrobbler>,
    /// Where plugins decide; None for nori alone.
    deciders: Mutex<Option<Arc<dyn nori_model::deciders::Deciders>>>,
    decided: Mutex<deciders::Decided>,
    /// Where plays go besides the profile's server; None without plugins.
    scrobbles: Mutex<Option<Arc<dyn scrobble::Scrobbles>>>,
    /// A jam hosted here lets its guests listen along ([`Session::listened_along`]).
    along: AtomicBool,
    /// Music handed here that a jam's guests go on hearing: its place, ms, and when it was there
    /// ([`nori_time::device_us`]).
    running: Mutex<Option<(i64, i64)>>,
    /// Who reads songs' vocal curves now (measuring.rs).
    voices: Mutex<measuring::Voices>,
    /// The wall clock, ms since the epoch, that times an undo's window and how long songs stay registered.
    clock: fn() -> i64,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Session {
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new(settings: Arc<Settings>) -> Session {
        Session::timed(settings, nori_db::now_ms)
    }
}

impl Session {
    /// [`Session::new`], timing its undo and its registered songs by `clock` (ms since the epoch): a
    /// test's, which stands still.
    #[cfg(feature = "testing")]
    pub fn with_clock(settings: Arc<Settings>, clock: fn() -> i64) -> Session {
        Session::timed(settings, clock)
    }

    fn timed(settings: Arc<Settings>, clock: fn() -> i64) -> Session {
        let db = Arc::new(nori_db::Profile::default());
        let read = settings.clone();
        let store = Arc::new(Mutex::new(queue::Store::default()));
        let records = store.clone();
        let duration = move |id: &nori_model::ItemKey| records.lock().song(id).map_or(0, |song| song.duration as i64 * 1000);
        let planner = Planner::with_durations(db.clone(), Box::new(move || read.transition_prefs()), Box::new(duration));
        Session { settings, db, planner, queue: Default::default(), next_cancelled: Arc::default(), store, controls: Default::default(), scrobbler: Default::default(), deciders: Default::default(), decided: Default::default(), scrobbles: Default::default(), along: AtomicBool::new(false), running: Mutex::default(), voices: Mutex::default(), clock }
    }

    /// Guests play in step with this device: its player says its place to the ms.
    pub fn listened_along(&self) -> bool {
        self.along.load(Ordering::Relaxed)
    }

    pub fn set_listened_along(&self, on: bool) {
        self.along.store(on, Ordering::Relaxed);
    }

    /// The queue about to be given to the player is of a jam handed to this device, whose guests go on
    /// hearing it: it is at `ms` of its song now, and a start there joins them.
    pub fn runs_on_from(&self, ms: i64) {
        *self.running.lock() = Some((ms, nori_time::device_us()));
    }

    /// How long ago music others go on hearing was at `ms`, where it is about to start, µs. Told once, and
    /// only while they would still wait for it.
    pub fn runs_on(&self, ms: i64) -> Option<i64> {
        let (from, at_us) = self.running.lock().take()?;
        let ago_us = nori_time::device_us() - at_us;
        (from == ms && (0..RUNS_ON_US).contains(&ago_us)).then_some(ago_us)
    }
}

/// How long a jam's guests hear its music on by themselves while it moves to another device, µs.
const RUNS_ON_US: i64 = 10_000_000;

/// Over settings of its own, never opened (the defaults).
impl Default for Session {
    fn default() -> Session {
        Session::new(Arc::default())
    }
}
