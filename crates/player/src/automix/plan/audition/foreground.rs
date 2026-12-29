//! After the bass has changed hands a loud riff can still cover the
//! incoming verse. Judge the lead against that riff only during sung
//! blocks, then check the gaps between words before moving the EQ.

use super::{BandMove, DeckEq, Levels, Records, STEP, TransitionPlan, VOICE, Window, db, moves, step, takeover};

/// A new riff can cover the old singer even when the next singer
/// waits. Hold only the incoming mids, then open them over two beats.
/// One continuous move keeps the gain from following every syllable.
pub(super) fn last_line(m: &TransitionPlan, r: &Records) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    if m.in_eq.is_some() || m.out_eq.is_some() || m.mid_dip.is_some() || m.vocal_duck.is_some()
        || m.held_back.is_some() || m.out_unsung_from_ms.is_some() || m.out_tail.is_some()
        || a.vocal_end_ms <= m.out_start_ms || !(60.0..=210.0).contains(&a.outro_bpm) { return None; }
    let last = m.wall_of_out_heard((a.vocal_end_ms - m.out_start_ms) as f64).round() as i64;
    let beat = (60_000.0 / a.outro_bpm / m.out_ratio_at(last as f64)).round() as i64;
    let end = last + 2 * beat;
    let from = last - 20 * STEP;
    if from < m.in_heard_ms() || last > m.out_fade_start_ms || end > m.out_fade_end_ms
        || a.vocals.iter().any(|v| v.end_ms > a.vocal_end_ms) { return None; }
    let incoming = |t| m.in_start_ms + m.in_sample_ms(t as f64).round() as i64;
    if b.vocals.iter().any(|v| v.start_ms < incoming(end) && v.end_ms > m.in_start_ms)
        || (b.vocal_end_ms > b.vocal_start_ms && (m.in_start_ms..incoming(end)).contains(&b.vocal_start_ms)) { return None; }
    let old = Levels::ending(a, a.tail.as_ref()?.part(VOICE));
    let head = b.head.as_ref()?;
    let voice = Levels::starting(head.part(VOICE));
    let riff = Levels::starting(head.part(super::ear::BAND));
    let gains = super::ear::faders(m, r.gain.sqrt());
    let mut clashes = [false; 20];
    for t in (m.in_heard_ms()..end).step_by(STEP as usize) {
        if voice.db(incoming(t + STEP / 2) - STEP / 2, 1)? > b.lufs - 12.0 { return None; }
    }
    for (i, clash) in clashes.iter_mut().enumerate() {
        let t = from + i as i64 * STEP + STEP / 2;
        let x = m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
        let [left, right] = gains(t as f64);
        let sung = old.power(x)? * left[1].powi(2);
        let backing = riff.power(incoming(t))? * right[1].powi(2);
        *clash = sung > 10f64.powf(f64::from(a.lufs - 10.0) / 10.0) && backing >= 0.63 * sung;
    }
    if clashes.iter().filter(|&&v| v).count() < 8 { return None; }
    let measure = |p: &TransitionPlan| {
        let [power, mid, high, incoming] = r.listen::<30>(p, from)?;
        let masked = (0..20).filter(|&i| clashes[i] && incoming[i] >= 0.4 * (mid[i] + 2.0 * high[i])).count();
        let floor = power.windows(5).map(db).fold(f64::INFINITY, f64::min);
        Some((masked, floor, step(&power)))
    };
    let (masked, floor, jump) = measure(m)?;
    if masked < 8 { return None; }
    let mut next = m.clone();
    let window = Window { start_ms: last, end_ms: end };
    for cut in [-3.0, -5.0] {
        next.in_eq = Some(DeckEq { mid: Some(BandMove { window, db: cut }), ..DeckEq::default() });
        let (left, low, change) = measure(&next)?;
        if 2 * left <= masked && low >= floor - 2.0 && change <= jump + 0.75 {
            next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
            next.reason += ", holding the new riff under the last line";
            return Some(next);
        }
    }
    None
}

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
