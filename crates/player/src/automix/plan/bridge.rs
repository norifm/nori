//! Look inside the bars for a rest spanning the handoff. Only a
//! forecast here. The mixer listens for the actual drop and recovery.

use super::Room;
use crate::automix::mixer::deck_gains;
use crate::types::{Edge, Reverb, TrackAnalysis, TransitionKind, TransitionPlan, Window};

const STEP: i64 = Edge::LEVEL_MS;

struct Levels<'a> {
    start: i64,
    data: &'a [u8],
}

impl<'a> Levels<'a> {
    fn outro(a: &'a TrackAnalysis) -> Option<Self> {
        let data = &a.tail.as_ref()?.levels;
        Some(Self { start: (a.duration_ms - data.len() as i64 * STEP).max(0), data })
    }

    fn power(&self, ms: i64) -> Option<f64> {
        let i = usize::try_from((ms - self.start).div_euclid(STEP)).ok()?;
        Some(10f64.powf(-0.05 * f64::from(*self.data.get(i)?)))
    }

    fn db(&self, ms: i64, blocks: i64) -> Option<f32> {
        let mut sum = 0.0;
        for i in 0..blocks {
            sum += self.power(ms + i * STEP + STEP / 2)?;
        }
        Some((10.0 * (sum / blocks as f64).log10()) as f32)
    }
}

/// A solo tempo glide should still have a band to land on.
pub(super) fn fades_away(a: &TrackAnalysis, start: i64, end: i64) -> bool {
    let Some(tail) = Levels::outro(a) else { return false };
    tail.db(start, 5).zip(tail.db(end - 1000, 5)).is_some_and(|(x, y)| x - y > 9.0)
}

/// Follow both clocks through loops and tempo changes. Two quiet
/// blocks in a row leave room for a return. A single offbeat does not.
fn has_rest(m: &TransitionPlan, tail: &Levels, head: &Levels, db: f32) -> bool {
    let gains = deck_gains(m);
    let target = 10f64.powf((db as f64 - 3.0) / 10.0);
    let mut previous = false;
    for ms in (STEP / 2..m.duration_ms).step_by(STEP as usize) {
        let t = ms as f64;
        let (x, y) = gains(t);
        let out = tail.power(m.out_start_ms + m.out_heard_ms(t) as i64).unwrap_or_default();
        let inc = head.power(m.in_start_ms + m.in_song_ms(t) as i64).unwrap_or_default();
        let quiet = x * x * out + y * y * inc < target * (x * x + y * y).max(1.0);
        if quiet && previous {
            return true;
        }
        previous = quiet;
    }
    false
}

pub(super) fn support(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    if m.duration_ms < 1000 || a.outro_bars.is_empty() || b.intro_bars.is_empty() {
        return;
    }
    let (Some(tail), Some(edge)) = (Levels::outro(a), &b.head) else { return };
    let head = Levels { start: 0, data: &edge.levels };
    let end = m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64;
    let (Some(before), Some(after)) = (tail.db(m.out_start_ms - 2000, 10), head.db(end, 10)) else { return };
    let mut db = before.min(after);
    if db < crate::automix::loudness::SILENCE_DB as f32 {
        return;
    }
    // A brake and the filters on a build remove power even with both
    // faders open. A short wash has little time to catch a stop.
    let stop = head.db(end, 3).is_some_and(|x| x < b.lufs - 14.0);
    let silent = head.db(end + 400, 4).is_some_and(|x| x < -45.0);
    let shaped = m.brake.is_some() || m.highs_in.is_some() || m.echo.is_some() || (m.reverb.is_some() && m.duration_ms <= 1600);
    if !stop && !silent && !shaped && !has_rest(m, &tail, &head, db) {
        return;
    }
    // Hold only the return into a nearby attack. Neither cue nor any
    // fader moves. Leave tempo locks, loops and deliberate stops alone.
    let fixed = m.kind.beat_matched() || m.tempo_ratio != 1.0 || m.in_loop.is_some() || m.out_loop.is_some()
        || m.in_key.is_some() || m.brake.is_some() || m.echo.is_some();
    let closed = m.out_fade_start_ms >= 0 && m.out_fade_end_ms >= m.out_fade_start_ms && m.out_fade_end_ms <= m.duration_ms;
    if !fixed && closed && (stop || silent || head.db(end - 600, 3).is_some_and(|x| x < db - 3.0)) {
        let limit = room.max_len.min(m.duration_ms + room.in_dur - end);
        // A single pickup followed by another rest is not a landing.
        let horizon = if silent { 2600 } else { 1800 };
        let target = (db - 4.0).max(b.lufs - 12.0);
        let attack = (0..horizon).step_by(STEP as usize).find(|dt| {
            head.db(end + dt, 2).is_some_and(|x| x > target)
                && head.db(end + dt + 400, 2).is_some_and(|x| x > target - 2.0)
                && head.db(end + dt + 800, 2).is_some_and(|x| x > target - 2.0)
        });
        if let Some(dt) = attack.filter(|dt| m.duration_ms + dt + 400 <= limit) {
            let old = m.duration_ms;
            m.lengthen((old + dt + 800).min(limit));
            if let Some(next) = head.db(end + m.duration_ms - old, 10) {
                db = before.min(after.max(next));
            }
        }
    }
    let r = m.reverb.get_or_insert(Reverb {
        send: Window { start_ms: 0, end_ms: m.duration_ms },
        decay_s: 10.0, wet_db: 0.0, fill_break: true, low_cut_hz: 250.0, phrase_db: None,
    });
    r.fill_break = true;
    r.phrase_db = Some(db);
    if m.kind == TransitionKind::ReverbWash {
        // Keep the low mids of the departing chord above the bass swap.
        r.low_cut_hz = r.low_cut_hz.min(180.0);
        // Give a late entrance a tail through the pickup. A short
        // accent on a busy intro can still clear within its first bar.
        r.decay_s = r.decay_s.max((m.in_delay_ms as f32 * 0.002).min(10.0));
    } else {
        r.wet_db = 0.0;
        r.decay_s = r.decay_s.max(10.0);
        r.send.end_ms = m.duration_ms;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::BarProfile;

    #[test]
    fn wait_for_the_band_after_a_pickup_without_moving_either_cue() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None };
        let edge = Edge { levels: vec![30; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge.clone()), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let mut b = TrackAnalysis { duration_ms: room.in_dur, lufs: -15.0, intro_bars: vec![BarProfile::default()], head: Some(edge), ..TrackAnalysis::default() };
        let original = super::super::blank(TransitionKind::MixRampFade, 54_000, 0, 6000, String::new());
        let mut m = original.clone();
        support(&mut m, &a, &b, room);
        assert_eq!(m, original, "two steady decks need no fill");

        let levels = &mut b.head.as_mut().unwrap().levels;
        levels[25..35].fill(120);
        levels[30] = 30; // One hit at 6 s, then another rest until 7 s.
        support(&mut m, &a, &b, room);
        // The first window containing the downbeat starts at 6.8 s.
        assert!((7500..=7800).contains(&m.duration_ms));
        assert_eq!(m.out_held_ms(), original.out_held_ms());
        assert_eq!((m.out_start_ms, m.in_start_ms), (54_000, 0));
        assert_eq!((m.out_fade_end_ms, m.in_fade_end_ms), (6000, 6000));
        assert!(m.reverb.unwrap().fill_break);

        let mut limited = original.clone();
        support(&mut limited, &a, &b, Room { max_len: 6500, ..room });
        assert!(limited.duration_ms <= 6500);
        let mut locked = TransitionPlan { kind: TransitionKind::BeatMatched, ..original };
        support(&mut locked, &a, &b, room);
        assert_eq!(locked.duration_ms, 6000);
    }
}
