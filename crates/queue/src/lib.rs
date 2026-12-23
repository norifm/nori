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
    /// Taken inside the queue's lock, never around it.
    store: Mutex<queue::Store>,
    controls: Mutex<rules::Controls>,
    refill: Mutex<nori_player::queue::Refill>,
    scrobbler: Mutex<scrobble::Scrobbler>,
    /// Where plugins decide; None for nori alone.
    deciders: Mutex<Option<Arc<dyn nori_model::deciders::Deciders>>>,
    decided: Mutex<deciders::Decided>,
    /// Where plays go besides the profile's server; None without plugins.
    scrobbles: Mutex<Option<Arc<dyn scrobble::Scrobbles>>>,
    /// A jam hosted here lets its guests listen along ([`Session::listened_along`]).
    along: AtomicBool,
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
        let planner = Planner::new(db.clone(), Box::new(move || read.transition_prefs()));
        Session { settings, db, planner, queue: Default::default(), store: Default::default(), controls: Default::default(), refill: Default::default(), scrobbler: Default::default(), deciders: Default::default(), decided: Default::default(), scrobbles: Default::default(), along: AtomicBool::new(false), clock }
    }

    /// Guests play in step with this device: its player says its place to the ms.
    pub fn listened_along(&self) -> bool {
        self.along.load(Ordering::Relaxed)
    }

    pub fn set_listened_along(&self, on: bool) {
        self.along.store(on, Ordering::Relaxed);
    }
}

/// Over settings of its own, never opened (the defaults).
impl Default for Session {
    fn default() -> Session {
        Session::new(Arc::default())
    }
}
