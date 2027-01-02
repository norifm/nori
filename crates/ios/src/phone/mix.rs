//! The AutoMix transition under the player's seek bar: whether one is planned or heard, the picture of it
//! (`nori_core::mix_view`), its clock and seeking along it. Only this iPhone's own queue has one.

use nori_host::player::MixSource;
use nori_host::session::Session;
use serde_json::{json, Value};

use crate::session::with_session;

/// A plain crossfade has a span too. Only this device's own AutoMix plans can open here.
fn source(s: &Session) -> Option<MixSource> {
    if s.guest || !s.core.session.automixes() || s.elsewhere().is_some() {
        return None;
    }
    MixSource::read(s).filter(|h| h.span.is_some() || h.live_from.is_some())
}

/// The button needs only the plan's identity, never the measurements behind the graph.
pub(crate) fn mix_json(s: &Session) -> Option<Value> {
    let h = source(s)?;
    let plan = h.summary(&s.core.session)?;
    Some(json!({
        "from": plan.from, "to": plan.to, "index": h.live_from.unwrap_or(h.index), "live": h.live_from.is_some(),
        "start": plan.start_ms, "length": plan.duration_ms,
    }))
}

/// Reads the measurements off the main thread, only when the panel is requested.
#[no_mangle]
pub extern "C" fn nori_ios_mix_screen() -> *mut Value {
    nori_core::door::door(|| with_session(|s| {
        let screen = source(s)?.screen(&s.core.session, None)?;
        Some(crate::value::owned(json!({ "page": screen.page, "mix": screen.mix? })))
    }).flatten().unwrap_or(std::ptr::null_mut()))
}

/// The list index of the song a heard transition leaves and where that song's clock is, also once the next one
/// has taken over; 0 with none heard. Reads one status: cheap enough for every frame.
///
/// # Safety
/// Both point to a writable number.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_mix_clock(from: *mut i32, ms: *mut i64) -> i32 {
    nori_core::door::door(|| {
        let Some((index, at)) = with_session(|s| s.engine.status_with(nori_engine::Status::mix_clock)).flatten() else { return 0 };
        // SAFETY: the caller's.
        unsafe {
            *from = index as i32;
            *ms = at;
        }
        1
    })
}

/// Seeks to `position` (0..1) of the picture of the transition between two queue entries, playing or paused as
/// before. The list index it went to, or -1 once those entries no longer mix here.
#[no_mangle]
pub extern "C" fn nori_ios_mix_seek(from_seq: u64, to_seq: u64, position: f32) -> i32 {
    nori_core::door::door_or(-1, || with_session(|s| {
        if !s.core.session.automixes() { return None; }
        Some(s.seek_mix(from_seq, to_seq, position)?.index as i32)
    }).flatten().unwrap_or(-1))
}
