//! After the bass has changed hands a loud riff can still cover the
//! incoming verse. Judge the lead against that riff only during sung
//! blocks, then check the gaps between words before moving the EQ.

use super::{BandMove, DeckEq, Levels, Records, STEP, TransitionPlan, VOICE, Window, db, moves, step, takeover};

pub(super) fn support(m: &TransitionPlan, r: &Records, hit: i64) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    if m.out_eq.is_some() || m.in_eq.is_some() || m.held_back.is_some() || m.out_unsung_from_ms.is_some()
        || m.vocal_duck.is_some() || m.mid_dip.is_some()
        || m.out_fade_end_ms < hit + 3_000
        || !(60.0..=210.0).contains(&a.outro_bpm) { return None; }
    let beat = (60_000.0 / a.outro_bpm / m.out_ratio_at(hit as f64)).round().clamp(300.0, 750.0) as i64;
    let last = m.wall_of_out_heard((a.vocal_end_ms - m.out_start_ms) as f64).round() as i64;
    let ready = hit.max(last + 3 * beat).max(m.in_fade_end_ms - beat);
    if ready + 3_000 > m.out_fade_end_ms { return None; }
    let cue = m.in_start_ms + m.in_sample_ms(ready as f64) as i64;
    let first = moves::lead_from(b, cue)?;
    let line = (m.wall_of_in_song((first - m.in_start_ms) as f64).round() as i64).max(ready);
    let start = (line - 3 * beat).max(m.in_heard_ms());
    let end = line + beat;
    let out = |t: i64| m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
    // Leave the entire phrase alone if the old singer returns.
    let release = out(start);
    if start >= line || m.in_fade_end_ms > end || line + 3_000 > m.out_fade_end_ms
        || line + 2_000 > (m.out_fade_start_ms + m.out_fade_end_ms) / 2 || a.vocal_end_ms > release
        || a.vocals.iter().any(|v| v.end_ms > release) { return None; }
    let tail = a.tail.as_ref()?;
    let old = Levels::ending(a, tail.part(VOICE));
    let voice = Levels::starting(b.head.as_ref()?.part(VOICE));
    let mut sung = [false; 20];
    for t in (start..m.out_fade_end_ms).step_by(STEP as usize) {
        if old.db(out(t), 1)? > a.lufs - 10.0 { return None; }
    }
    for (i, active) in sung.iter_mut().enumerate() {
        let t = line + i as i64 * STEP + STEP / 2;
        let new = m.in_start_ms + m.in_sample_ms(t as f64).round() as i64;
        *active = voice.db(new - STEP / 2, 1)? > b.lufs - 10.0;
    }
    if sung.iter().filter(|&&s| s).count() < 9 { return None; }
    // A competing riff within 2 dB of the new deck can mask the words.
    // Count it over four seconds and check the worst one-second dip.
    let measure = |p: &TransitionPlan| {
        let [power, mid, high, incoming] = r.listen::<42>(p, line - 14 * STEP)?;
        let mut buried = 0;
        for (i, &active) in sung.iter().enumerate() {
            let j = 14 + i;
            let backing = mid[j] + 2.0 * high[j] - incoming[j];
            if active && backing >= 0.63 * incoming[j] { buried += 1; }
        }
        let floor = power[10..].windows(5).map(db).fold(f64::INFINITY, f64::min);
        Some((buried, floor, step(&power), db(&power[14..34])))
    };
    let (buried, floor, jump, level) = measure(m)?;
    if buried < 7 { return None; }
    let mut next = m.clone();
    let window = Window { start_ms: start, end_ms: end };
    // Keep the kick and treble intact. A cut must clear at least half
    // the masked blocks without leaving a hole between syllables.
    for cut in [-8.0, -5.0, -3.0] {
        next.out_eq = Some(DeckEq { low: None, mid: Some(BandMove { window, db: cut }), high: None });
        let (left, low, change, body) = measure(&next)?;
        if 2 * left <= buried && low >= floor - 2.0 && change <= jump + 0.75 && body >= level - 2.5 {
            next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
            next.reason += ", making space for the verse over the riff";
            return Some(next);
        }
    }
    None
}

/// A long instrumental outro can keep playing well past the first
/// line. When the words arrive before the bass exchange, hand over the
/// upper bands first and leave the old kick in charge of the groove.
pub(super) fn early(m: &TransitionPlan, r: &Records, hit: i64) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    if b.vocal_start_ms <= m.in_start_ms || m.out_eq.is_some() || m.in_eq.is_some()
        || m.out_tail.is_some() || m.held_back.is_some() || m.out_unsung_from_ms.is_some()
        || m.vocal_duck.is_some() || m.mid_dip.is_some() || m.in_key.is_some() { return None; }
    let line = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).round() as i64;
    let start = line - 2_400;
    if start < m.in_delay_ms || line < m.in_fade_end_ms || hit < line + 4_000
        || line + 4_000 > m.out_fade_start_ms { return None; }
    let out = |t: i64| m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
    if a.vocal_end_ms > out(start) || a.vocals.iter().any(|v| v.end_ms > out(start)) { return None; }
    let tail = a.tail.as_ref()?;
    let old = Levels::ending(a, tail.part(VOICE));
    let riff = Levels::ending(a, tail.part(super::ear::BAND));
    let voice = Levels::starting(b.head.as_ref()?.part(VOICE));
    let mut masked = 0;
    for i in 0..20 {
        let t = line + i * STEP;
        let x = out(t);
        if old.db(x, 1)? > a.lufs - 10.0 { return None; }
        let y = m.in_start_ms + m.in_sample_ms(t as f64).round() as i64;
        let band = riff.db(x, 1)? - a.lufs;
        let sung = voice.db(y, 1)? - b.lufs;
        if band > -8.0 && sung > -15.0 && band - sung >= 5.0 { masked += 1; }
    }
    if masked < 6 { return None; }
    // A very quiet line can still be below the riff even after a
    // useful correction. Measure its gain in the mix, not just how
    // many blocks cross the threshold. Keep the low end untouched.
    let measure = |p: &TransitionPlan| {
        let [power, mid, high, incoming] = r.listen::<32>(p, start)?;
        let mut old = [0.0; 20];
        for (i, band) in old.iter_mut().enumerate() {
            let j = 12 + i;
            *band = (mid[j] + 2.0 * high[j] - incoming[j]).max(0.0);
        }
        Some((db(&old) - db(&incoming[12..]), step(&power), db(&power[12..])))
    };
    let (before, jump, level) = measure(m)?;
    if before < -2.0 { return None; }
    let mut next = m.clone();
    let window = Window { start_ms: start, end_ms: line };
    for cut in [-8.0, -6.0, -4.0] {
        next.out_eq = Some(DeckEq {
            low: None, mid: Some(BandMove { window, db: cut }), high: Some(BandMove { window, db: cut * 0.5 }),
        });
        let (after, change, body) = measure(&next)?;
        if after > before - 2.5 || change > jump + 1.0 || body < level - 4.0 { continue; }
        next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
        next.reason += ", clearing the first line before the bass exchange";
        return Some(next);
    }
    None
}
