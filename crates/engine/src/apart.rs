//! Where a passage of the next song is worked out without its singer ([`nori_player::apart`]): on a lowest-priority thread
//! of its own that ends with it, or a slice at a time on the caller's turns where there are no threads.

use std::sync::Arc;

use nori_player::apart::{Passage, Step, Work};
use nori_time::{Duration, Instant};

use crate::demux::Demuxed;

/// Opens the song a passage is of, once there is time for it.
pub(crate) type Open = Box<dyn FnOnce() -> Option<Demuxed> + Send>;

/// Works on turns at most so long, then as long not: the audio's turns come between.
const SLICE: Duration = Duration::from_millis(8);

/// Works `passage` out on a thread; false where the system has none to give.
pub(crate) fn on_thread(passage: Arc<Passage>, open: Open) -> bool {
    std::thread::Builder::new().name("nori-apart".into()).spawn(move || {
        crate::arriving::lower_priority();
        // A song that breaks its decoder is mixed with its singer turned down.
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(mut work) = Work::new(passage, open) else { return };
            loop {
                match work.step() {
                    Step::More => {}
                    Step::Waiting => std::thread::sleep(SLICE),
                    Step::Done => break,
                }
            }
        }));
        drop(done);
        crate::arriving::give_memory_back();
    }).is_ok()
}

enum Stage {
    Unopened(Arc<Passage>, Open),
    Working(Box<Work<Demuxed>>),
}

/// The passage worked out on the caller's turns, the newest one asked for.
#[derive(Default)]
pub(crate) struct Turns {
    stage: Option<Stage>,
    rests_until: Option<Instant>,
}

impl Turns {
    pub fn take(&mut self, passage: Arc<Passage>, open: Open) {
        self.stage = Some(Stage::Unopened(passage, open));
    }

    /// A slice, if one is due: ms until the next is; None with nothing to work on, or nothing before the decoder answers,
    /// which wakes the caller.
    pub fn turn(&mut self) -> Option<i64> {
        self.stage.as_ref()?;
        let began = Instant::now();
        if let Some(left) = self.rests_until.and_then(|t| t.checked_duration_since(began)).filter(|d| !d.is_zero()) {
            return Some(left.as_millis() as i64 + 1);
        }
        let mut waiting = false;
        self.stage = match self.stage.take()? {
            Stage::Unopened(passage, open) => Work::new(passage, open).map(|w| Stage::Working(Box::new(w))),
            Stage::Working(mut work) => loop {
                match work.step() {
                    Step::Done => break None,
                    Step::More if began.elapsed() < SLICE => {}
                    step => {
                        waiting = step == Step::Waiting;
                        break Some(Stage::Working(work));
                    }
                }
            },
        };
        let took = began.elapsed();
        self.rests_until = Some(Instant::now() + took);
        (self.stage.is_some() && !waiting).then_some(took.as_millis() as i64 + 1)
    }
}
