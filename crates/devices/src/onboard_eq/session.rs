//! A save, step by step. The order and the checks between the steps are nori's, whoever speaks to the
//! device: what it holds is read again before anything is sent, what it plays is read back before it is
//! stored, and only a read after that makes the save a success. Nothing is ever sent twice.

use super::fit::outside;
use super::{EqSession, OnboardCurve, Reading};

/// The longest a device's settling is waited for, whatever its plugin says.
const SETTLE_MOST_MS: u32 = 10_000;
/// How long a device that restarts may stay away, and how often it is looked for.
const BACK_WITHIN_MS: u32 = 15_000;
const LOOK_EVERY_MS: u32 = 500;

/// Where a save stands. `now`: what the device holds, when it answered.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// It said it stored the curve, and a read after that returned it.
    Confirmed { now: Reading },
    /// It no longer held what the listener saw. Nothing was sent.
    Changed { now: Reading },
    /// Nothing was sent: it didn't answer, or can't hold the curve.
    NotSaved { now: Option<Reading> },
    /// Something was sent and what came of it is unknown.
    Unconfirmed { now: Option<Reading> },
}

/// Stores `draft`, a curve as the device would be read with it, on the device that held `before` when the
/// listener confirmed. `restarting` hears as it goes away to store, before it does.
pub fn save(s: &dyn EqSession, before: &Reading, draft: &OnboardCurve, restarting: impl FnOnce()) -> Outcome {
    let Some(now) = s.read() else { return Outcome::NotSaved { now: None } };
    if now.curve != before.curve || now.slot != before.slot {
        return Outcome::Changed { now };
    }
    let Some(saving) = now.saving.clone().filter(|w| outside(&w.limits, draft).is_none()) else { return Outcome::NotSaved { now: Some(now) } };
    let slot = now.slot.clone();
    let holds = |r: &Reading| r.curve == *draft && r.slot == slot;
    if !s.write(draft) {
        return if s.wrote() { Outcome::Unconfirmed { now: s.read() } } else { Outcome::NotSaved { now: s.read() } };
    }
    // A device may store whichever slot it plays by then: the slot and every value are read back first.
    match s.read() {
        Some(r) if holds(&r) => {}
        now => return Outcome::Unconfirmed { now },
    }
    if saving.restarts {
        restarting();
    }
    let said = s.store(draft);
    s.rest(saving.settle_ms.min(SETTLE_MOST_MS));
    let mut back = None;
    if saving.restarts {
        for _ in 0..=BACK_WITHIN_MS / LOOK_EVERY_MS {
            s.relink();
            back = s.read();
            if back.is_some() {
                break;
            }
            s.rest(LOOK_EVERY_MS);
        }
    } else {
        back = s.read();
    }
    // The read can't tell what the device plays from what it stored: its word is needed too.
    match back {
        Some(now) if said && holds(&now) => Outcome::Confirmed { now },
        now => Outcome::Unconfirmed { now },
    }
}
