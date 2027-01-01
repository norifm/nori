use super::lead;
use super::{Levels, STEP};
use crate::automix::mixer::{deck_gains, SOLO_RELEASE_MS, SWAP_HEARD};
use crate::automix::plan::{Room, sings_after, sings_before};
use crate::types::{FadeCurve, FaderRide, TrackAnalysis, TransitionKind, TransitionPlan, Window};

/// Follow both clocks through loops and tempo changes. Two quiet
/// blocks in a row leave room for a return. A single offbeat does not.
pub(super) fn has_rest(m: &TransitionPlan, tail: &Levels, head: &Levels, db: f32) -> bool {
    let gains = deck_gains(m);
    let target = 10f64.powf((db as f64 - 3.0) / 10.0);
    let mut previous = false;
    for ms in (STEP / 2..m.duration_ms).step_by(STEP as usize) {
        let t = ms as f64;
        let (x, y) = gains(t);
        let out = tail.power(m.out_start_ms + m.out_heard_ms(t) as i64).unwrap_or_default();
        let inc = head.power(m.in_start_ms + m.in_sample_ms(t) as i64).unwrap_or_default();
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
pub(super) fn ease_entry(m: &mut TransitionPlan, tail: &Levels, head: &Levels, a: &TrackAnalysis, b: &TrackAnalysis) {
    if !matches!(m.kind, TransitionKind::MixRampFade | TransitionKind::ReverbWash)
        || m.in_fade_start_ms != m.in_delay_ms || m.in_fade_end_ms <= m.in_fade_start_ms
        || (sings_after(a, m.out_start_ms as f64) && !a.vocals.is_empty()) {
        return;
    }
    let at = m.out_start_ms + m.in_delay_ms;
    let (Some(last), Some(first)) = (tail.db(at - 600, 3), head.db(m.in_start_ms, 5)) else { return };
    // Whole-track matching may ask for a boost just as the old
    // recording fades into silence. Check the actual pickup first.
    let rise = first - last;
    let quiet = m.kind == TransitionKind::MixRampFade && last < -30.0 && b.vocals.is_empty()
        && m.in_gain_db > -6.0 && rise + m.in_gain_db > 12.0
        && m.in_fade_end_ms - m.in_delay_ms <= 600;
    if !quiet && sings_after(a, m.out_start_ms as f64) {
        return;
    }
    if quiet {
        m.in_gain_db = m.in_gain_db.min(0.0);
        let span = ((rise - 3.0) * 170.0).clamp(1500.0, 3600.0) as i64;
        m.in_fade_end_ms = (m.in_delay_ms + span).min(m.duration_ms);
        m.fade_curve = FadeCurve::SineSquared;
        return;
    }
    if rise < 20.0 {
        return;
    }
    // Leave at most 6 dB for the initial attack. Give the rest of the
    // rise about 100 ms per dB, up to 3.2 s.
    let span = ((rise - 6.0) * 100.0).min(3200.0) as i64;
    let open = m.in_fade_end_ms.max((m.in_delay_ms + span).min(m.duration_ms));
    if !sings_before(b, (m.in_start_ms + open - m.in_delay_ms) as f64) {
        // A final note coming out of near silence can start the
        // rise by itself. Wait for it before opening the other deck.
        if last < -40.0 && rise > 24.0 && open - m.in_delay_ms >= 5000 && tail.db(at + 1200, 5).is_some_and(|x| x > last + 6.0) {
            m.in_delay_ms += 1400;
            m.in_fade_start_ms += 1400;
        }
        m.in_fade_end_ms = open;
        m.fade_curve = FadeCurve::SineSquared;
    }
}

/// A short sweep can expose the whole band at once. Estimate the
/// steepest rise across the entrance, allowing for both deck clocks.
pub(super) fn ease_rise(m: &TransitionPlan, head: &Levels, tail: &Levels, before: f32, b: &TrackAnalysis) -> Option<FaderRide> {
    let heard = m.in_heard_ms();
    let sweep = m.in_high_pass.filter(|hp| hp.end_ms - hp.start_ms <= 2400);
    let from = sweep.map_or(heard, |hp| heard.max(hp.end_ms - 600));
    if from + 1200 > m.duration_ms {
        return None;
    }
    let gains = deck_gains(m);
    // Five blocks per second. Keep the two decks separate so a final
    // accent on the outgoing track cannot turn down the new one.
    let mut outgoing = [0.0; 30];
    let mut power = [0.0; 30];
    for (i, sample) in power.iter_mut().enumerate() {
        let t = from + (i as i64 - 5) * STEP + STEP / 2;
        let wall = t.max(0) as f64;
        let (x, y) = gains(wall);
        let out = m.out_start_ms + if t < 0 { t } else { m.out_heard_ms(wall) as i64 };
        outgoing[i] = x * x * tail.power(out).unwrap_or_default();
        *sample = outgoing[i];
        if t >= heard {
            let at = m.in_start_ms + m.in_sample_ms(wall) as i64;
            let filtered = sweep.is_some_and(|s| t < s.end_ms - (s.end_ms - s.start_ms) / 3);
            *sample += y * y * head.power(at)? * if filtered { 0.06 } else { 1.0 };
        }
    }
    let floor = 5.0 * 10f64.powf((before as f64 - 6.0) / 10.0);
    let rise = |w: &[f64]| w[5..].iter().sum::<f64>() / w[..5].iter().sum::<f64>().max(floor);
    let (i, ratio) = power.windows(10).take(11).map(rise).enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?;
    if ratio < 8.0 || rise(&outgoing[i..i + 10]) > 4.0 {
        return None;
    }
    let at = from + (i as i64 + 2) * STEP;
    // A long beat-matched build already rides the fader. Releasing
    // another cut while it is still opening steepens the same rise.
    if m.kind.beat_matched() && m.in_fade_end_ms > at + 1200 {
        return None;
    }
    let room = m.duration_ms - at;
    if room < 950 {
        return None;
    }
    // An echo ducks under the next hit, leaving the full attack
    // exposed. Release at no more than 5 dB per second.
    let attack = match m.kind {
        TransitionKind::MixRampFade if before < -32.0 && ratio > 32.0 => 1.0,
        TransitionKind::MixRampFade => 3.0,
        TransitionKind::EchoOut => 0.0,
        _ => 2.0,
    };
    let hold = if m.kind == TransitionKind::EchoOut && ratio > 10.0 { 600 } else { 0 };
    let mut depth = (10.0 * ratio.log10() - attack).min(if before < -32.0 { 16.0 } else { 12.0 }).min(room as f64 / 200.0);
    let end_ms = at + room.min((depth * 300.0) as i64) + hold;
    if sings_before(b, m.in_start_ms as f64 + m.in_song_ms(end_ms as f64)) {
        // When the outgoing fader is already closing on a quiet
        // chord, a loud first word has more room to come down.
        let solo = matches!(m.kind, TransitionKind::ReverbWash | TransitionKind::MixRampFade) && before < -25.0 && m.out_fade_start_ms <= at + 300;
        depth = depth.min(if solo && ratio > 100.0 && before < -32.0 { 10.0 } else if solo { 7.5 } else { 5.5 });
    }
    // If the band is already building, releasing a cut at the same
    // time can exaggerate the next accent.
    if power[i + 5..].windows(10).any(|w| rise(w) > 3.2) {
        return None;
    }
    Some(FaderRide { approach: None, outgoing: false, window: Window { start_ms: at + hold, end_ms }, db: -depth as f32 })
}

/// Leave some power for the upper harmonics even if the opening is
/// all bass. Older analyses use the original 75% estimate.
pub(super) fn bass_share(m: &TransitionPlan, b: &TrackAnalysis) -> f64 {
    let Some(swap) = m.bass_swap.filter(|s| s.len_ms <= 2000) else { return 0.75 };
    let at = m.in_start_ms + m.in_song_ms((swap.at_ms + swap.len_ms / 2) as f64) as i64;
    bass_fraction(b, at).unwrap_or(0.75)
}

pub(super) fn bass_fraction(b: &TrackAnalysis, ms: i64) -> Option<f64> {
    let &pct = b.head.as_ref()?.bass_percent.get((ms / STEP) as usize)?;
    (pct <= 100).then(|| (f64::from(pct) / 100.0).min(0.94))
}

/// The share of the outgoing song's power at `t` ms into `m` that is left once its bass has gone over; 1 without a swap
/// or a measured ending.
pub(super) fn left_without_bass(m: &TransitionPlan, a: &TrackAnalysis, t: f64) -> f64 {
    left_without_bass_at(m, a, t, m.out_start_ms + m.out_heard_ms(t) as i64)
}

/// [`left_without_bass`] where the outgoing song is heard `at` ms of it.
pub(super) fn left_without_bass_at(m: &TransitionPlan, a: &TrackAnalysis, t: f64, at: i64) -> f64 {
    let Some((swap, tail)) = m.bass_swap.zip(a.tail.as_ref()) else { return 1.0 };
    let from = (a.duration_ms - tail.levels.len() as i64 * STEP).max(0);
    let at = (at - from).div_euclid(STEP);
    let Some(&pct) = usize::try_from(at).ok().and_then(|i| tail.bass_percent.get(i)) else { return 1.0 };
    let gone = ((t - swap.at_ms as f64) / swap.len_ms.max(1) as f64).clamp(0.0, 1.0);
    1.0 - gone * if pct <= 100 { f64::from(pct) / 100.0 } else { 0.0 }
}

/// The bass's share of the outgoing song's power at `ms` of it; a third unmeasured.
pub(super) fn out_bass(a: &TrackAnalysis, ms: i64) -> f64 {
    let Some(tail) = a.tail.as_ref() else { return 1.0 / 3.0 };
    let at = (ms - (a.duration_ms - tail.levels.len() as i64 * STEP).max(0)).div_euclid(STEP);
    match usize::try_from(at).ok().and_then(|i| tail.bass_percent.get(i)) {
        Some(&pct) if pct <= 100 => f64::from(pct) / 100.0,
        _ => 1.0 / 3.0,
    }
}

pub(super) fn bass_remaining(m: &TransitionPlan, t: i64, outgoing: f64, share: f64) -> f64 {
    let Some(swap) = m.bass_swap else { return 1.0 };
    let open = ((t - swap.at_ms) as f64 / swap.len_ms.max(1) as f64).clamp(0.0, 1.0);
    // The outgoing fader relinquishes the bass as it closes.
    1.0 - share * (1.0 - open) * (outgoing / SWAP_HEARD).min(1.0)
}

/// A drum entrance can be several bars into an otherwise quiet pickup.
/// Compare a second on either side, with the current faders and the
/// incoming high-pass. Only ride a rise carried by the incoming song.
pub(super) fn late_rise(m: &TransitionPlan, head: &Levels, tail: &Levels, before: f32, bass_share: f64) -> Option<(i64, f64)> {
    let gains = deck_gains(m);
    // Ten 200 ms blocks span the seconds before and after each hit.
    let mut power = [[0.0; 2]; 10];
    let mut best = None;
    let mut peak = 4.5;
    // A pickup already open at a stop can leave a short breath before
    // the first hit. Compare that hit to the previous phrase too, so a
    // return to the same level doesn't turn into a second fade-in.
    let pickup = matches!(m.kind, TransitionKind::MixRampFade | TransitionKind::ReverbWash)
        && m.in_fade_end_ms <= m.out_fade_start_ms && m.in_fade_end_ms - m.in_heard_ms() >= 1200;
    let margin = if pickup { 3.0 } else { 14.0 };
    let floor = 5.0 * 10f64.powf((before as f64 - margin) / 10.0);
    for t in (STEP / 2..m.duration_ms + 1000).step_by(STEP as usize) {
        let wall = t as f64;
        let (x, y) = gains(wall);
        let out = m.out_start_ms + m.out_heard_ms(wall) as i64;
        let inc = m.in_start_ms + m.in_sample_ms(wall) as i64;
        // Approximate the power left during a sweep or a fast bass
        // handover. Combining both losses would count the lows twice.
        let filter = m.in_high_pass.map_or(1.0, |hp| {
            let span = (hp.end_ms - hp.start_ms).max(1);
            let open = ((t - hp.start_ms) as f64 / span as f64).clamp(0.0, 1.0);
            0.04 + 0.96 * open.powi(3)
        });
        let bass = if m.bass_swap.is_some_and(|s| s.len_ms <= 2000) { bass_remaining(m, t, x, bass_share) } else { 1.0 };
        let Some(level) = head.power(inc) else { break };
        power.rotate_left(1);
        power[9] = [x * x * tail.power(out).unwrap_or_default(), y * y * filter.min(bass) * level];
        let at = t + STEP / 2 - 1000;
        let early = at < m.in_fade_end_ms - 1500;
        if at < m.in_heard_ms().max(1000) || at >= m.duration_ms || (early && (m.kind != TransitionKind::FilterRide || m.in_high_pass.is_some())) {
            continue;
        }
        let prior = power[..5].iter().map(|p| p[0] + p[1]).sum::<f64>().max(floor);
        let incoming = power[5..].iter().map(|p| p[1]).sum::<f64>();
        let outgoing = power[5..].iter().map(|p| p[0]).sum::<f64>();
        let ratio = incoming / prior;
        if ratio > peak && incoming > 2.0 * outgoing && (!early || ratio > 7.0) {
            best = Some((at, ratio));
            peak = ratio;
        }
    }
    best
}

/// Keep the pickup at its natural level. Approach the cut before
/// the hit, hold it through the attack, then ease back to unity.
/// A tempo lock keeps its duration even when the gain outlasts it.
pub(super) fn settle(m: &mut TransitionPlan, head: &Levels, tail: &Levels, before: f32, b: &TrackAnalysis, room: Room, fixed: bool) {
    if m.in_loop.is_some() || m.out_loop.is_some() || (m.fader_ride.is_some() && m.highs_in.is_none()) {
        return;
    }
    if !fixed && m.fader_ride.is_none() {
        if let Some(ride) = lead::accent(m, head, b, room) {
            m.fader_ride = Some(ride);
            return;
        }
    }
    let bass = bass_share(m, b);
    let Some((at, ratio)) = late_rise(m, head, tail, before, bass) else { return };
    if m.fader_ride.is_some_and(|g| at < g.window.end_ms + 1000) {
        return;
    }
    let onset = m.in_start_ms + m.in_song_ms(at as f64) as i64;
    let Some(hit) = head.db(onset, 4) else { return };
    if head.db(onset + 1000, 5).is_some_and(|db| db > hit + 5.0) {
        return;
    }
    // Keep the pickup and the first word clear over a fading chord
    // when they merely restore the previous level after a rest.
    let first_word = b.vocal_start_ms >= onset - 800 && sings_before(b, (onset + 400) as f64);
    if m.kind == TransitionKind::MixRampFade && m.in_delay_ms > 0 && hit <= before + 3.0 && at - m.in_heard_ms() < 2500 {
        return;
    }
    if m.kind == TransitionKind::ReverbWash && hit <= before + 3.0 && (at - m.in_heard_ms() < 1500 || first_word) {
        return;
    }
    let available = room.in_dur - m.in_start_ms + m.in_delay_ms;
    let limit = if fixed { m.duration_ms } else { room.max_len.min(available) };
    // A band can enter on the last beat of the blend. The overlap
    // stays bounded even if the fader continues on the incoming deck.
    let late = limit - at < 2200;
    let mut start_ms = (at + if late { 350 } else { 650 }).min(limit);
    let mut solo = late && (!fixed || m.echo.is_some() || bass > 0.9) && ratio > 7.0 && hit > before + 5.0
        && [1000, 1400].into_iter().all(|dt| head.db(onset + dt, 3).is_some_and(|db| db > hit - 6.0));
    // Releasing through a rest would exaggerate the next accent.
    // Hold through the second hit unless a vocal needs to come up.
    if !fixed && ratio > 10.0 && hit > before + 8.0 && !sings_before(b, (onset + 3200) as f64) {
        for dt in (1400..=2800).step_by(STEP as usize) {
            if at + dt + 600 > limit {
                break;
            }
            let t = onset + dt;
            if head.db(t - 1000, 5).zip(head.db(t, 5)).is_some_and(|(x, y)| y > x + 7.0 && y > hit - 4.0) {
                start_ms = at + dt + 600;
                solo = true;
                break;
            }
        }
    }
    // When the voice filter opens onto a much louder band, keep
    // the quiet pickup audible right up to the attack. A late cut
    // can then absorb the entrance without burying the lead-in.
    let exposed = m.kind == TransitionKind::MixRampFade && m.vocal_duck.is_some() && b.vocals.is_empty()
        && before < -22.0 && hit > before + 10.0;
    // Two bands can open at once when the bass changes hands just
    // as the voice filter lifts. Release the trim across that opening.
    if m.kind == TransitionKind::MixRampFade && before < -20.0 && hit > before + 6.0
        && b.vocals.is_empty() && m.bass_swap.is_some() {
        if let Some(duck) = m.vocal_duck.filter(|d| d.until_ms > start_ms && d.until_ms < limit - 1800) {
            start_ms = duck.until_ms;
        }
    }
    let release_limit = if solo || exposed { available.min(limit + SOLO_RELEASE_MS) } else { limit };
    let rise = 10.0 * ratio.log10();
    let mut depth = if exposed { rise.min(12.0) } else { (rise - 2.0).min(10.0) };
    let ms_per_db = if exposed { 500.0 } else { 320.0 };
    let release = |db: f64| (start_ms + (db * ms_per_db) as i64).min(release_limit);
    if !exposed && sings_before(b, m.in_start_ms as f64 + m.in_song_ms(release(depth) as f64)) {
        depth = depth.min(if solo && hit > before + 12.0 { 7.0 } else { 5.5 });
    }
    let end_ms = release(depth);
    // Let an isolated note speak when it is already quieter than
    // the outgoing phrase and fades straight back into silence.
    if hit < before && end_ms > m.duration_ms {
        let landing = m.in_start_ms + m.in_song_ms(end_ms as f64) as i64;
        if head.db(landing, 5).is_some_and(|db| db < hit - 8.0) {
            return;
        }
    }
    if end_ms < start_ms + 550 {
        return;
    }
    depth = depth.min((end_ms - start_ms) as f64 / 200.0);
    if end_ms > m.duration_ms {
        m.lengthen(end_ms.min(limit));
    }
    let lead = if exposed { 250 } else { 700 };
    let approach = Window { start_ms: (at - lead).max(0), end_ms: at };
    m.fader_ride = Some(FaderRide { approach: Some(approach), outgoing: false, window: Window { start_ms, end_ms }, db: -depth as f32 });
}

/// Listen past a pickup. Two 400 ms windows confirm that the band is
/// back. Favor a third so the return can taper underneath the phrase.
/// A deep rest followed by a short answer gets the earlier release.
pub(super) fn recovery(head: &Levels, end: i64, target: f32, horizon: i64, deep: bool) -> Option<(i64, i64)> {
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
