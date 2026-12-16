//! Look inside the bars for a rest spanning the handoff. Only a
//! forecast here. The mixer listens for the actual drop and recovery.

use super::{Room, sings_after, sings_before};
use crate::automix::mixer::deck_gains;
use crate::types::{Edge, FadeCurve, Reverb, TrackAnalysis, TransitionKind, TransitionPlan, Window};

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

/// A beatless opening can land between two widely spaced notes. Start
/// on the previous note so the room has a chord to carry through the rest.
pub(super) fn last_note(a: &TrackAnalysis, b: &TrackAnalysis, at: i64, music: i64) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let quiet = tail.db(at, 3)?.max(head.db(music, 3)?);
    let note = (1..=12).map(|i| at - STEP * i)
        .find(|&t| tail.db(t, 2).is_some_and(|db| db > quiet + 12.0))?;
    let start = note - 2 * STEP;
    (start >= a.silence_start_ms && !sings_after(a, start as f64)).then_some(start)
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

/// A short equal-power rise can expose a full drum kit all at once
/// after a solo instrument dies away. Ease the first attack in without
/// shifting either cue, or fading across a word or a tempo lock.
fn ease_entry(m: &mut TransitionPlan, tail: &Levels, head: &Levels, a: &TrackAnalysis, b: &TrackAnalysis) {
    if !matches!(m.kind, TransitionKind::MixRampFade | TransitionKind::ReverbWash)
        || m.in_fade_start_ms != m.in_delay_ms || m.in_fade_end_ms <= m.in_fade_start_ms
        || sings_after(a, m.out_start_ms as f64) {
        return;
    }
    let at = m.out_start_ms + m.in_delay_ms;
    let (Some(last), Some(first)) = (tail.db(at - 600, 3), head.db(m.in_start_ms, 5)) else { return };
    let rise = first - last;
    if rise < 20.0 {
        return;
    }
    // Leave at most 6 dB for the initial attack. Give the rest of the
    // rise about 100 ms per dB, up to 2.4 s.
    let span = ((rise - 6.0) * 100.0).min(2400.0) as i64;
    let open = m.in_fade_end_ms.max((m.in_delay_ms + span).min(m.duration_ms));
    if !sings_before(b, (m.in_start_ms + open - m.in_delay_ms) as f64) {
        m.in_fade_end_ms = open;
        m.fade_curve = FadeCurve::SineSquared;
    }
}

/// Listen past a pickup. Two 400 ms windows confirm that the band is
/// back. Favor a third so the return can taper underneath the phrase.
/// A deep rest followed by a short answer gets the earlier release.
fn recovery(head: &Levels, end: i64, target: f32, horizon: i64, deep: bool) -> Option<(i64, i64)> {
    for dt in (0..horizon).step_by(STEP as usize) {
        let sustained = |offset| head.db(end + dt + offset, 2).is_some_and(|x| x > target - 2.0);
        if head.db(end + dt, 2).is_some_and(|x| x > target) && sustained(400) {
            if sustained(800) {
                return Some((dt, 800));
            }
            if deep {
                return Some((dt, 400));
            }
        }
    }
    None
}

pub(super) fn support(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    if m.duration_ms < 1000 || a.outro_bars.is_empty() || b.intro_bars.is_empty() {
        return;
    }
    let (Some(tail), Some(edge)) = (Levels::outro(a), &b.head) else { return };
    let head = Levels { start: 0, data: &edge.levels };
    let end = m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64;
    let (Some(before), Some(after)) = (tail.db(m.out_start_ms - 2000, 10), head.db(end, 10)) else { return };
    let fixed = m.kind.beat_matched() || m.tempo_ratio != 1.0 || m.in_loop.is_some() || m.out_loop.is_some()
        || m.in_key.is_some() || m.brake.is_some() || m.echo.is_some()
        || m.out_glide.is_some() || m.bend.is_some() || !m.in_rates.is_empty() || !m.out_rates.is_empty();
    if !fixed {
        ease_entry(m, &tail, &head, a, b);
    }
    let mut landing = after;
    let mut db = before.min(after);
    if db < crate::automix::loudness::SILENCE_DB as f32 {
        return;
    }
    // A brake and the filters on a build remove power even with both
    // faders open. A short wash has little time to catch a stop.
    let first = head.db(end, 3);
    let stop = first.is_some_and(|x| x < b.lufs - 14.0);
    let silent = head.db(end + 400, 4).is_some_and(|x| x < -45.0);
    let soft_entry = before - after > 10.0;
    let shaped = m.brake.is_some() || m.highs_in.is_some() || m.echo.is_some()
        || (m.reverb.is_some() && (soft_entry || m.duration_ms <= 1600));
    if !stop && !silent && !shaped && !has_rest(m, &tail, &head, db) {
        return;
    }
    // Hold only the return into a nearby attack. Neither cue nor any
    // fader moves. Leave tempo locks, loops and deliberate stops alone.
    let closed = m.out_fade_start_ms >= 0 && m.out_fade_end_ms >= m.out_fade_start_ms && m.out_fade_end_ms <= m.duration_ms;
    if !fixed && closed {
        let old = m.duration_ms;
        let limit = room.max_len.min(old + room.in_dur - end);
        let short_tail = old - m.out_fade_end_ms < 1000;
        if stop || silent || head.db(end - 600, 3).is_some_and(|x| x < db - 3.0) {
            // A fresh chord can cover more time than a wash already
            // several seconds into its decay.
            let horizon = if silent || (stop && short_tail) { 2600 } else { 1800 };
            let target = (db - 4.0).max(b.lufs - 12.0);
            let deep = first.is_some_and(|x| x < db - 8.0);
            if let Some((dt, release)) = recovery(&head, end, target, horizon, deep) {
                // Leave a normal entrance alone if it already recovered.
                let recovered = dt == 0 && !stop && !silent && before <= after + 6.0;
                if !recovered && old + dt + 400 <= limit {
                    m.lengthen((old + dt + release).min(limit));
                }
            }
        }
        // A held ending can leave only a fraction of a beat for the
        // level change. Give the room time to follow the last note into
        // a soft intro, without releasing into the next rest.
        if m.duration_ms == old && soft_entry {
            let fall = ((before - after - 4.0) * 150.0).min(3200.0) as i64;
            let to = (m.out_fade_start_ms + fall).min(limit);
            let next = end + to - old;
            if to >= old + 400 && head.db(next, 5).is_some_and(|x| x >= after - 4.0) {
                m.lengthen(to);
            }
        }
        if m.duration_ms > old {
            landing = after.max(head.db(end + m.duration_ms - old, 10).unwrap_or(after));
            db = before.min(landing);
        }
    }
    let r = m.reverb.get_or_insert(Reverb {
        send: Window { start_ms: 0, end_ms: m.duration_ms },
        decay_s: 10.0, wet_db: 0.0, fill_break: true, low_cut_hz: 250.0, phrase_db: None, landing_db: None,
    });
    r.fill_break = true;
    r.phrase_db = Some(db);
    r.landing_db = Some(landing);
    if m.kind == TransitionKind::ReverbWash {
        // Keep the low mids of the departing chord above the bass swap.
        r.low_cut_hz = r.low_cut_hz.min(180.0);
        // On a sparse intro allow at most 40 dB of decay between the
        // end of the send and the handoff. Busy intros keep a short accent.
        let pickup = if stop || silent || soft_entry { (m.duration_ms - r.send.end_ms) as f32 * 0.0015 } else { 0.0 };
        // A quiet instrumental pickup may lead into a loud first word.
        // Keep the accent alive until the music rises under it.
        let mut lead = m.in_delay_ms;
        if head.db(m.in_start_ms, 4).is_some_and(|x| x < db - 12.0) {
            let horizon = (m.duration_ms - lead).clamp(0, 3000);
            let at = (0..horizon).step_by(STEP as usize)
                .find(|&t| head.db(m.in_start_ms + t, 2).is_some_and(|x| x > db - 6.0));
            lead += at.unwrap_or(horizon);
        }
        r.decay_s = r.decay_s.max((lead as f32 * 0.002).max(pickup).min(10.0));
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
    fn start_a_beatless_pickup_on_a_note_but_never_over_a_last_word() {
        let mut tail = Edge { levels: vec![80; Edge::LEVELS], ..Edge::default() };
        tail.levels[192..194].fill(32);
        let mut a = TrackAnalysis { duration_ms: 60_000, tail: Some(tail), ..TrackAnalysis::default() };
        let mut b = TrackAnalysis { head: Some(Edge { levels: vec![80; Edge::LEVELS], ..Edge::default() }), ..TrackAnalysis::default() };
        let start = last_note(&a, &b, 40_000, 0).unwrap();
        assert!((38_000..=38_400).contains(&start));
        a.vocal_end_ms = 39_000;
        assert_eq!(last_note(&a, &b, 40_000, 0), None);
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().levels[..3].fill(32);
        assert_eq!(last_note(&a, &b, 40_000, 0), None);
    }

    #[test]
    fn a_quiet_pickup_before_the_first_word_needs_more_decay_than_a_loud_one() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None };
        let edge = Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge.clone()), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let mut b = TrackAnalysis {
            duration_ms: room.in_dur, lufs: -12.0, intro_bars: vec![BarProfile::default()], head: Some(edge),
            vocal_start_ms: 1500, vocal_end_ms: 5000, ..TrackAnalysis::default()
        };
        let mut wash = super::super::blank(TransitionKind::ReverbWash, 57_000, 0, 3000, String::new());
        wash.in_delay_ms = 500;
        wash.in_fade_start_ms = 500;
        wash.in_fade_end_ms = 800;
        wash.out_fade_start_ms = 500;
        wash.out_fade_end_ms = 1000;
        wash.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 1000 }, decay_s: 1.8, wet_db: -10.0, low_cut_hz: 250.0,
            fill_break: false, phrase_db: None, landing_db: None,
        });
        let mut busy = wash.clone();
        support(&mut busy, &a, &b, room);
        assert_eq!(busy.reverb.unwrap().decay_s, 1.8);
        b.head.as_mut().unwrap().levels[..9].fill(80);
        support(&mut wash, &a, &b, room);
        assert!(wash.reverb.unwrap().decay_s >= 4.0);
        assert_eq!((wash.in_delay_ms, wash.in_fade_end_ms, wash.duration_ms), (500, 800, 3000));
    }

    #[test]
    fn ease_a_loud_entry_after_a_solo_but_keep_the_first_word() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None };
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge(80)), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let mut b = TrackAnalysis { duration_ms: room.in_dur, lufs: -12.0, intro_bars: vec![BarProfile::default()], head: Some(edge(24)), ..TrackAnalysis::default() };
        let mut original = super::super::blank(TransitionKind::ReverbWash, 56_000, 0, 4000, String::new());
        original.in_fade_end_ms = 300;
        let mut m = original.clone();
        support(&mut m, &a, &b, room);
        assert!(m.in_fade_end_ms >= 1800);
        assert_eq!(m.fade_curve, FadeCurve::SineSquared);
        assert_eq!((m.out_start_ms, m.in_start_ms), (56_000, 0));

        b.vocal_start_ms = 400;
        b.vocal_end_ms = 5000;
        let mut voice = original.clone();
        support(&mut voice, &a, &b, room);
        assert_eq!(voice.in_fade_end_ms, original.in_fade_end_ms);
        assert_eq!(voice.fade_curve, original.fade_curve);
    }

    #[test]
    fn give_a_held_last_note_time_to_fall_into_a_quiet_intro() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None };
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge(20)), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let b = TrackAnalysis { duration_ms: room.in_dur, lufs: -32.0, intro_bars: vec![BarProfile::default()], head: Some(edge(64)), ..TrackAnalysis::default() };
        let mut m = super::super::blank(TransitionKind::MixRampFade, 56_000, 0, 4000, String::new());
        m.out_fade_start_ms = 3700;
        m.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 4000 }, decay_s: 6.0, wet_db: 0.0, fill_break: true,
            low_cut_hz: 250.0, phrase_db: None, landing_db: None,
        });
        let mut locked = TransitionPlan { kind: TransitionKind::BeatMatched, ..m.clone() };
        support(&mut m, &a, &b, room);
        assert!(m.duration_ms >= 6000 && m.duration_ms <= room.max_len);
        assert_eq!(m.out_held_ms(), 4000.0);
        assert_eq!((m.out_fade_start_ms, m.out_fade_end_ms), (3700, 4000));
        assert_eq!(m.reverb.unwrap().landing_db, Some(-32.0));
        support(&mut locked, &a, &b, room);
        assert_eq!(locked.duration_ms, 4000);
    }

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
