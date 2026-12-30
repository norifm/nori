//! Compare a crowded beat match with a shorter phrase at the original tempos.
use super::{AutoMixSettings, Levels, STEP, TrackAnalysis, TransitionKind, TransitionPlan, VOICE};

fn crowded(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<bool> {
    let swap = m.bass_swap?;
    let hit = swap.at_ms + swap.len_ms;
    // A long fade can already be making room. Count the time at
    // full level after the bass changes hands, excluding the fade.
    if m.kind != TransitionKind::BeatMatched || m.tempo_ratio > 0.94
        || m.in_start_ms > 4_000 || m.out_fade_start_ms - hit < 10_000
        || m.in_loop.is_some() || m.out_loop.is_some() || m.roll.is_some()
        || m.out_unsung_from_ms.is_some() || m.in_key.is_some()
        || b.vocal_start_ms - m.in_start_ms < 6_000 { return None; }
    if !(-60.0..0.0).contains(&a.lufs) || !(-60.0..0.0).contains(&b.lufs) { return None; }
    let old = m.out_start_ms + m.out_heard_ms(hit as f64).round() as i64;
    if a.vocal_end_ms - old < 6_000 { return None; }
    // Require singing at the handoff. A later word on its own doesn't
    // justify giving up a matching drum groove.
    let voice = Levels::ending(a, a.tail.as_ref()?.part(VOICE));
    if voice.db(old - 2_000, 20)? < a.lufs - 14.0 { return None; }

    let mid = Levels::starting(&b.head.as_ref()?.mids);
    let at = m.in_start_ms + m.in_sample_ms(hit as f64).round() as i64;
    let mut loud = 0;
    let mut change = 0.0;
    let mut previous = None::<f32>;
    let mut count = 0;
    // A pulsing bass or a sparse pickup leaves gaps for the old lead.
    // Measure both the level and the movement of the middle frequencies.
    for i in -20..20 {
        let t = (at / STEP + i) * STEP;
        if t < 0 { continue; }
        let db = (mid.db(t, 1)? - b.lufs).max(-30.0);
        if db >= -16.0 { loud += 1; }
        if let Some(last) = previous { change += (db - last).abs(); }
        previous = Some(db);
        count += 1;
    }
    Some(count >= 32 && loud * 2 > count && change <= 3.0 * (count - 1) as f32)
}

fn holds_line(m: &TransitionPlan) -> bool {
    m.kind == TransitionKind::BeatMatched && m.out_unsung_from_ms.is_none()
        && m.in_loop.is_none() && m.out_loop.is_none() && m.roll.is_none()
        && m.held_back.is_some_and(|h| h.part == crate::types::Part::Voice && h.at_ms - h.from_ms >= 2_000)
}

/// A long hold can mute the first words even if the beat match is
/// perfect. If separation isn't ready those words instead compete
/// with the old lead. Look for an entrance that works either way.
fn trades_lines(m: &TransitionPlan, next: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    use super::super::{moves, sung_cut_s};
    use crate::types::MixStyle;
    // Give a band time to establish the new pulse. A short answer
    // needs a real vocal pickup close to the cue and a gradual entry.
    let overlap = next.out_fade_end_ms - next.in_delay_ms;
    let pickup = (0..=8_000).contains(&(b.vocal_start_ms - m.in_start_ms));
    let end = |p: &TransitionPlan| p.out_start_ms + p.out_held_ms().round() as i64;
    let last = a.vocals.last().map_or(a.vocal_end_ms, |line| line.end_ms);
    matches!(next.kind, TransitionKind::ReverbWash | TransitionKind::MixRampFade | TransitionKind::FilterRide)
        && next.held_back.is_none() && next.out_unsung_from_ms.is_none()
        && !next.reverb.is_some_and(|r| r.fill_break)
        && next.in_fade_end_ms - next.in_delay_ms >= 500
        && (overlap >= 5_000 || (overlap >= 2_500 && pickup))
        && end(next) + STEP >= end(m).min(last)
        && next.in_start_ms <= m.in_start_ms.max(b.silence_start_ms) + STEP
        && next.in_start_ms <= b.vocal_start_ms.max(b.silence_start_ms) + STEP
        && !moves::enters_mid_line(b, next.in_start_ms as f64)
        && !b.vocals.iter().any(|v| v.start_ms < next.in_start_ms && v.end_ms > next.in_start_ms)
        && sung_cut_s(next, a, MixStyle::Dj) <= sung_cut_s(m, a, MixStyle::Dj) + STEP as f64 / 1_000.0
        && moves::lead_overlap(next, a, b) <= 0.4
}

/// A downbeat can land in the middle of a word. Check both sides
/// of the singer's return, using the same clock as the separated audio.
/// Insist on a real vocal span as well as an active estimated stem.
fn interrupts_line(m: &TransitionPlan, b: &TrackAnalysis) -> bool {
    let Some(hold) = m.held_back.filter(|_| holds_line(m)) else { return false };
    let source = |t| m.in_start_ms + m.in_sample_ms(t as f64).round() as i64;
    let at = source(hold.at_ms);
    let singing = if b.vocals.is_empty() {
        (b.vocal_start_ms..b.vocal_end_ms).contains(&at)
    } else {
        b.vocals.iter().any(|v| (v.start_ms..v.end_ms).contains(&at))
    };
    if !singing || !(-60.0..0.0).contains(&b.lufs) { return false; }
    let Some(head) = &b.head else { return false };
    let voice = Levels::starting(head.part(VOICE));
    (-3..3).all(|i| {
        let t = hold.at_ms + i * STEP + STEP / 2;
        voice.db(source(t) - STEP / 2, 1).is_some_and(|db| db >= b.lufs - super::moves::LEAD_UNDER_DB)
    })
}

/// Instrumental solos compete even when neither singer is present.
/// Require both bands to lead their own rhythm sections for most of
/// a phrase. A shared accent or a long blend of percussion isn't
/// evidence of competing tunes.
fn two_leads(m: &TransitionPlan, records: &super::Records) -> Option<bool> {
    use super::ear::{BAND, DRUMS, faders};
    let (a, b) = (records.a, records.b);
    let (tail, head) = (a.tail.as_ref()?, b.head.as_ref()?);
    let old = [BAND, DRUMS, VOICE].map(|part| Levels::ending(a, tail.part(part)));
    let new = [BAND, DRUMS, VOICE].map(|part| Levels::starting(head.part(part)));
    let lead = |parts: &[Levels; 3], at| -> Option<f64> {
        let band = parts[0].power(at)?;
        Some(if band > parts[1].power(at)? && band > 4.0 * parts[2].power(at)? { band } else { 0.0 })
    };
    let gains = faders(m, records.gain.sqrt());
    let floor = 10f64.powf(f64::from(a.lufs - 6.0) / 10.0);
    // A long fade can already be making room. Only listen for a
    // quieter second solo if both faders stay open for eight seconds.
    let long = m.out_fade_start_ms - m.in_fade_end_ms >= 8_000;
    let mut recent = 0u32;
    let mut sustained = 0u64;
    for ms in (m.in_delay_ms + STEP / 2..m.out_fade_end_ms).step_by(STEP as usize) {
        let t = ms as f64;
        let [left, right] = gains(t);
        let x = lead(&old, m.out_start_ms + m.out_heard_ms(t).round() as i64)? * left[1].powi(2);
        let y = lead(&new, m.in_start_ms + m.in_sample_ms(t).round() as i64)? * right[1].powi(2);
        // Require 80% of five seconds within 6 dB of both the song
        // and the louder lead, or 80% of eight seconds within 9 dB.
        let threshold = floor.max(0.25 * x.max(y));
        recent = ((recent << 1) | u32::from(x.min(y) > threshold)) & ((1 << 25) - 1);
        if recent.count_ones() >= 20 { return Some(true); }
        if long {
            sustained = ((sustained << 1) | u64::from(x.min(y) > 0.5 * threshold)) & ((1 << 40) - 1);
            if sustained.count_ones() >= 32 { return Some(true); }
        }
    }
    Some(false)
}

fn instrumental(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    m.kind == TransitionKind::BeatMatched && m.out_fade_end_ms - m.in_fade_end_ms >= 10_000
        && m.in_loop.is_none() && m.out_loop.is_none() && m.roll.is_none()
        && m.out_unsung_from_ms.is_none() && m.held_back.is_none()
        && a.vocal_end_ms <= m.out_start_ms && a.vocals.iter().all(|v| v.end_ms <= m.out_start_ms)
        && b.vocal_start_ms == 0 && b.vocal_end_ms == 0 && b.vocals.is_empty()
}

/// An early downbeat can leave an entire closing line past the end
/// of the overlap, even when the fade itself is clear. A late shout
/// or uncertain vocal boundary alone isn't enough to give up the beat.
fn drops_line(m: &TransitionPlan, a: &TrackAnalysis) -> bool {
    if !bends_both(m) || m.held_back.is_some() || !(-60.0..0.0).contains(&a.lufs) { return false; }
    let end = m.out_start_ms + m.out_held_ms().round() as i64;
    let last = a.vocals.last().map_or(a.vocal_end_ms, |line| line.end_ms);
    if last - end < 6_000 { return false; }
    let Some(tail) = a.tail.as_ref() else { return false };
    let voice = Levels::ending(a, tail.part(VOICE));
    (1..=30).filter(|i| voice.db(last - i * STEP, 1)
        .is_some_and(|db| db >= a.lufs - super::moves::LEAD_UNDER_DB))
        .take(10).count() == 10
}

/// Compare finished arrangements. The same alternative at the original
/// tempos can address several problems, so plan it at most once.
pub(in super::super) fn compare(
    m: &TransitionPlan, alternatives: &mut super::super::Alternatives, s: &AutoMixSettings, loose: bool,
) -> Option<(TransitionPlan, Option<super::Found>)> {
    let (a, b) = (alternatives.a, alternatives.b);
    // A phrase exchange can fix this pair yet lose a shuffle audition
    // because it no longer has a beat score. Finish it after selection.
    let playback = matches!(alternatives.search, super::super::Search::Playback);
    let dense = crowded(m, a, b) == Some(true) || (playback && drops_line(m, a));
    let held = holds_line(m);
    let forced = loose && bends_both(m);
    // Try a later phrase if the opening would start halfway through
    // a line. Keep the beat match unless the shorter cue clears it.
    let last = a.vocals.last().map_or(a.vocal_end_ms, |line| line.end_ms.max(a.vocal_end_ms));
    if playback && held && !dense && !forced && alternatives.room.max_len > 14_000
        && a.duration_ms - last >= 2_500 && interrupts_line(m, b) {
        let shorter = AutoMixSettings { max_transition_s: 14.0, ..s.clone() };
        let (mut next, found) = alternatives.try_mix(&shorter)?;
        if found.is_none() && next.out_start_ms >= last
            && trades_lines(m, &next, a, b) && super::verse::keeps_ending(a, m, &next)
            && super::verse::leaves_room(&next, a, b, s.match_loudness) {
            next.reason = "answering the last line with the complete opening phrase".into();
            return Some((next, None));
        }
    }
    let solos = (playback && instrumental(m, a, b))
        .then(|| super::Records::new(a, b, s.match_loudness)).flatten()
        .filter(|r| two_leads(m, r) == Some(true));
    let trial = if dense || forced || held || solos.is_some() {
        let natural = AutoMixSettings { max_tempo_change_pct: 0.0, ..s.clone() };
        alternatives.try_mix(&natural)
    } else { None };
    if dense && trial.as_ref().is_some_and(|(n, found)| found.is_none() && preserves_phrases(m, n, a, b)) {
        let (mut next, _) = trial?;
        next.reason += ", separating a dense opening from the last verse";
        return Some((next, None));
    }
    if let Some(retry) = super::verse::retry(m, alternatives, s, trial.as_ref()) { return Some(retry); }
    let (mut next, None) = trial? else { return None };
    // Two songs apart in tempo should not play side by side for long.
    let brief = next.out_fade_end_ms - next.in_delay_ms <= m.out_fade_end_ms - m.in_delay_ms - 5_000;
    if solos.is_some_and(|r| brief && keeps_lines(m, &next, a, b)
        && next.in_fade_end_ms - next.in_delay_ms >= 500 && two_leads(&next, &r) == Some(false)) {
        next.reason = "trading instrumental phrases at the recorded tempos".into();
    } else if forced && keeps_lines(m, &next, a, b) && (brief || bends_for_nothing(m, &next, a, b, s.match_loudness)) {
        next.reason = "trading phrases at the recorded tempos to avoid a forced beat match".into();
    } else if held && trades_lines(m, &next, a, b) && super::verse::leaves_room(&next, a, b, s.match_loudness) {
        next.reason = "trading vocal phrases at the recorded tempos".into();
    } else {
        return None;
    }
    Some((next, None))
}

fn preserves_phrases(m: &TransitionPlan, next: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let overlap = |p: &TransitionPlan| p.out_fade_end_ms - p.in_delay_ms;
    let end = |p: &TransitionPlan| p.out_start_ms + p.out_held_ms().round() as i64;
    // A long, quiet tail can keep the file playing after the singer
    // has faded out. Judge the final word against the main fade.
    let release = super::super::faded_out(next).1.round() as i64;
    if !matches!(next.kind, TransitionKind::ReverbWash | TransitionKind::FilterRide)
        || next.in_start_ms > m.in_start_ms + 4_000 || next.in_key.is_some()
        || next.in_fade_end_ms - next.in_delay_ms < 500
        || overlap(next) < 5_000 || overlap(next) > overlap(m) - 4_000
        || end(next) < end(m).min(a.silence_end_ms) || release < a.vocal_end_ms
        || next.in_start_ms + overlap(next) > b.vocal_start_ms
        || a.vocals.iter().any(|v| v.end_ms > release)
        || b.vocals.iter().any(|v| v.start_ms < next.in_start_ms + overlap(next)) { return false; }
    // A sparse opening needs the original blend to build momentum.
    // The short handoff has to establish the new part within a second.
    let Some(head) = Levels::intro(b) else { return false; };
    if !head.db(next.in_start_ms, 5).is_some_and(|db| db >= b.lufs - 10.0) { return false; }
    // A single crash after the fader is already open can dominate
    // the whole second. Require sound during the fade itself.
    let fade = next.in_fade_start_ms..next.in_fade_end_ms;
    (0..5).map(|i| i * STEP)
        .filter(|&ms| fade.contains(&(next.in_delay_ms + ms + STEP / 2)))
        .filter(|&ms| head.db(next.in_start_ms + ms, 1).is_some_and(|db| db >= b.lufs - 16.0))
        .take(2).count() == 2
}

pub(in super::super) fn steep_bend(m: &TransitionPlan) -> bool {
    m.kind == TransitionKind::BeatMatched && m.out_glide.is_some() && (m.tempo_ratio - 1.0).abs() + 1e-9 >= 0.08
}

/// When a forced match needs a large tempo change on both decks,
/// compare it with a shorter phrase at the recorded tempos. Keep the
/// match if the alternative skips music or lands on a hard cut.
fn bends_both(m: &TransitionPlan) -> bool {
    // A cut on the old mids paired with a lift on the new vocal
    // has already cleared the first verse. Preserve that answer.
    if m.out_eq.and_then(|eq| eq.mid).is_some_and(|mid| mid.db <= -6.0)
        && m.fader_ride.is_some_and(|r| !r.outgoing && r.db > 0.0) { return false; }
    steep_bend(m) && m.out_unsung_from_ms.is_none() && m.in_loop.is_none() && m.out_loop.is_none()
        && m.out_fade_end_ms - m.in_delay_ms >= 7_500
}

/// A bend is the price of one groove running on from song to song. Where the new song brings hardly any drums and bass, nothing
/// is bought: the match changes the tempo and skips the opening, and `next` plays both as recorded and sounds as clean.
fn bends_for_nothing(m: &TransitionPlan, next: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> bool {
    let Some(intro) = Levels::intro(b) else { return false };
    let enters = |p: &TransitionPlan| p.in_start_ms + p.in_song_ms(p.in_heard_ms() as f64).round() as i64;
    let opening = (enters(next)..enters(m)).step_by(STEP as usize)
        .filter(|&t| intro.db(t, 1).is_some_and(|db| db >= b.lufs - 10.0)).count() as i64 * STEP;
    if opening < 4_000 { return false; }
    let Some(ear) = super::ear::Ear::of(a, b) else { return false };
    let [was, is] = [m, next].map(|p| ear.for_shuffle(p, !glide));
    was.drive < 0.1 && is.cost() <= was.cost()
}

fn keeps_lines(m: &TransitionPlan, next: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let overlap = |p: &TransitionPlan| p.out_fade_end_ms - p.in_delay_ms;
    let end = next.out_start_ms + next.out_fade_end_ms;
    // A room filling a break can leave the first real notes far
    // beyond the overlap. In that case keep the existing beat match.
    matches!(next.kind, TransitionKind::ReverbWash | TransitionKind::MixRampFade | TransitionKind::FilterRide)
        && !next.reverb.is_some_and(|room| room.fill_break)
        && next.in_start_ms <= m.in_start_ms + STEP
        && next.in_start_ms <= b.vocal_start_ms.max(b.silence_start_ms) + STEP
        && (2_500..=overlap(m)).contains(&overlap(next))
        && end + STEP >= a.vocal_end_ms
        && super::verse::keeps_ending(a, m, next)
        && !a.vocals.iter().any(|v| v.end_ms > end)
        && !b.vocals.iter().any(|v| v.start_ms < next.in_start_ms && v.end_ms > next.in_start_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BassSwap, Edge};
    use crate::automix::plan::blank;

    #[test]
    fn a_shorter_overlap_still_bends_both_decks() {
        use crate::types::{Glide, Window};
        let mut m = blank(TransitionKind::BeatMatched, 20_000, 0, 8_464, String::new());
        m.out_fade_end_ms = 5_772;
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 8_464 }, to: 0.956 });
        for ratio in [1.08, 0.92] {
            m.tempo_ratio = ratio;
            assert!(steep_bend(&m));
            assert!(!bends_both(&m), "the long-overlap repair has its own trigger");
        }
        m.tempo_ratio = 1.01;
        assert!(!steep_bend(&m));
    }

    #[test]
    fn a_late_vocal_mark_must_have_audible_words_beyond_the_cut() {
        use crate::types::{Glide, Window};
        let n = Edge::LEVELS;
        let mut tail = Edge { parts: vec![160; 4 * n], ..Default::default() };
        tail.parts[VOICE * n + 258..VOICE * n + 270].fill(32);
        let mut a = TrackAnalysis {
            duration_ms: 60_000, lufs: -12.0, vocal_end_ms: 54_000, tail: Some(tail), ..Default::default()
        };
        let mut m = blank(TransitionKind::BeatMatched, 20_000, 0, 20_000, String::new());
        m.tempo_ratio = 0.91;
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 1.04 });
        assert!(drops_line(&m, &a));
        m.out_start_ms += 10_000;
        assert!(!drops_line(&m, &a));
        m.out_start_ms -= 10_000;
        a.tail.as_mut().unwrap().parts[VOICE * n + 258..VOICE * n + 268].fill(160);
        assert!(!drops_line(&m, &a), "a brief shout");
    }

    #[test]
    fn the_singer_returns_inside_a_sustained_word_on_the_incoming_clock() {
        use crate::types::{HeldBack, Part, VocalSpan};
        let n = Edge::LEVELS;
        let mut m = blank(TransitionKind::BeatMatched, 40_000, 1_000, 20_000, String::new());
        m.in_delay_ms = 2_000;
        m.tempo_ratio = 0.9;
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 5_000, at_ms: 12_000, db: -60.0 });
        let mut head = Edge { parts: vec![160; 4 * n], ..Default::default() };
        // The downbeat at 12 s lands at 10 s in the incoming recording.
        head.parts[VOICE * n + 46..VOICE * n + 54].fill(32);
        let mut b = TrackAnalysis {
            lufs: -12.0, head: Some(head), vocals: vec![VocalSpan { start_ms: 9_000, end_ms: 11_000 }],
            ..Default::default()
        };
        assert!(interrupts_line(&m, &b));
        b.vocals[0].end_ms = 10_000;
        assert!(!interrupts_line(&m, &b));
        b.vocals[0].end_ms = 11_000;
        b.head.as_mut().unwrap().parts[VOICE * n + 48] = 160;
        assert!(!interrupts_line(&m, &b), "a rest lets the singer come back on the beat");
    }

    #[test]
    fn two_instrumental_leads_must_persist_above_the_drums_and_faders() {
        use super::super::{Records, ear::{BAND, DRUMS}};
        use crate::automix::plan::{Alternatives, Room, Search};
        let n = Edge::LEVELS;
        let mut edge = Edge { parts: vec![160; 4 * n], ..Default::default() };
        edge.parts[BAND * n..(BAND + 1) * n].fill(24);
        let a = TrackAnalysis { duration_ms: 60_000, lufs: -12.0, tail: Some(edge.clone()), ..Default::default() };
        let mut b = TrackAnalysis { lufs: -12.0, head: Some(edge), ..Default::default() };
        let mut m = blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        m.in_fade_end_ms = 1_000;
        m.out_fade_start_ms = 18_000;
        let both = |m: &TransitionPlan, b: &TrackAnalysis| two_leads(m, &Records::new(&a, b, false).unwrap());
        assert!(instrumental(&m, &a, &b));
        assert_eq!(both(&m, &b), Some(true));
        // A final 50 ms fragment has no midpoint inside the overlap.
        let short = blank(TransitionKind::ReverbWash, 56_950, 0, 3_050, String::new());
        assert_eq!(both(&short, &b), Some(false));
        let settings = AutoMixSettings { max_transition_s: 20.0, ..Default::default() };
        let room = Room::new(Some(&a), Some(&b), 60_000, 60_000, &settings);
        let mut shortlist = Alternatives::new(&a, &b, room, Search::Shuffle);
        assert!(compare(&m, &mut shortlist, &settings, false).is_none());
        assert!(matches!(shortlist.search, Search::Shuffle), "save the retry for a scored alternative");
        m.in_gain_db = -12.0;
        assert_eq!(both(&m, &b), Some(false));
        m.in_gain_db = 0.0;
        // An 8 dB gap still leaves two audible melodies. The longer
        // window must not veto a short exchange between those solos.
        let band = BAND * n;
        b.head.as_mut().unwrap().parts[band..band + n].fill(40);
        assert_eq!(both(&m, &b), Some(true));
        m.out_fade_start_ms = 8_000;
        assert_eq!(both(&m, &b), Some(false), "a gradual exit already makes room");
        m.out_fade_start_ms = 18_000;
        b.head.as_mut().unwrap().parts[band + 31..band + n].fill(160);
        assert_eq!(both(&m, &b), Some(false));
        b.head.as_mut().unwrap().parts[band..band + n].fill(44);
        assert_eq!(both(&m, &b), Some(false), "a quiet backing part");
        b.head.as_mut().unwrap().parts[band..band + n].fill(24);
        b.head.as_mut().unwrap().parts[DRUMS * n..(DRUMS + 1) * n].fill(20);
        assert_eq!(both(&m, &b), Some(false));
        b.head.as_mut().unwrap().parts[DRUMS * n + 20..DRUMS * n + 39].fill(160);
        assert_eq!(both(&m, &b), Some(false), "a short break between drum passages");
        b.head.as_mut().unwrap().parts.clear();
        assert_eq!(both(&m, &b), None);
    }

    #[test]
    fn trading_sung_lines_needs_time_for_the_pickup_and_both_phrases() {
        use crate::types::{HeldBack, Part};
        let a = TrackAnalysis { silence_end_ms: 60_000, vocal_end_ms: 55_000, ..Default::default() };
        let mut b = TrackAnalysis { vocal_start_ms: 6_000, ..Default::default() };
        let mut m = blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 5_000, at_ms: 12_000, db: -60.0 });
        assert!(holds_line(&m));
        m.held_back.as_mut().unwrap().from_ms = 11_000;
        assert!(!holds_line(&m));
        m.held_back.as_mut().unwrap().from_ms = 5_000;
        m.held_back.as_mut().unwrap().part = Part::Drums;
        assert!(!holds_line(&m));
        m.held_back.as_mut().unwrap().part = Part::Voice;
        let mut next = blank(TransitionKind::ReverbWash, 56_000, 0, 4_000, String::new());
        next.in_fade_end_ms = 1_000;
        assert!(trades_lines(&m, &next, &a, &b));
        next.in_fade_end_ms = 20;
        assert!(!trades_lines(&m, &next, &a, &b));
        next.in_fade_end_ms = 1_000;
        b.vocal_start_ms = 24_000;
        assert!(!trades_lines(&m, &next, &a, &b));
        let mut longer = blank(TransitionKind::ReverbWash, 54_000, 0, 6_000, String::new());
        assert!(trades_lines(&m, &longer, &a, &b));
        longer.in_start_ms = 2_000;
        assert!(!trades_lines(&m, &longer, &a, &b));
        longer.in_start_ms = 0;
        longer.out_start_ms -= 10_000;
        assert!(!trades_lines(&m, &longer, &a, &b));
    }

    #[test]
    fn a_sustained_opening_can_bury_a_line_even_before_the_new_singer_enters() {
        let n = Edge::LEVELS;
        let mut tail = Edge { parts: vec![160; 4 * n], ..Default::default() };
        tail.parts[VOICE * n + 180..VOICE * n + 250].fill(32);
        let mut a = TrackAnalysis {
            duration_ms: 60_000, lufs: -12.0, vocal_end_ms: 50_000, tail: Some(tail), ..Default::default()
        };
        let mut b = TrackAnalysis {
            duration_ms: 60_000, lufs: -12.0, vocal_start_ms: 25_000,
            head: Some(Edge { mids: vec![32; n], ..Default::default() }), ..Default::default()
        };
        let mut m = blank(TransitionKind::BeatMatched, 30_000, 0, 30_000, String::new());
        m.out_fade_start_ms = 25_000;
        m.tempo_ratio = 0.92;
        m.bass_swap = Some(BassSwap { at_ms: 9_000, len_ms: 1_000, cut_hz: 180.0 });
        assert_eq!(crowded(&m, &a, &b), Some(true));
        m.out_fade_start_ms = 16_000;
        assert_ne!(crowded(&m, &a, &b), Some(true));
        m.out_fade_start_ms = 25_000;
        for db in b.head.as_mut().unwrap().mids.iter_mut().step_by(2) { *db = 52; }
        assert_eq!(crowded(&m, &a, &b), Some(false));
        b.head.as_mut().unwrap().mids.fill(32);
        a.tail.as_mut().unwrap().parts.fill(160);
        assert_ne!(crowded(&m, &a, &b), Some(true));
        a.tail = None;
        assert_eq!(crowded(&m, &a, &b), None);
    }

    #[test]
    fn a_tempo_change_can_only_give_way_to_a_complete_phrase() {
        let a = TrackAnalysis { silence_end_ms: 60_000, vocal_end_ms: 58_000, ..Default::default() };
        let b = TrackAnalysis { vocal_start_ms: 4_000, ..Default::default() };
        let m = blank(TransitionKind::BeatMatched, 40_000, 2_000, 20_000, String::new());
        let mut next = blank(TransitionKind::ReverbWash, 54_000, 0, 6_000, String::new());
        assert!(keeps_lines(&m, &next, &a, &b));
        next.reverb = Some(crate::types::Reverb {
            send: crate::types::Window { start_ms: 0, end_ms: 6_000 },
            decay_s: 10.0, wet_db: -10.0, low_cut_hz: 250.0, freeze_ms: 0,
            fill_break: true, phrase_db: None, landing_db: None,
        });
        assert!(!keeps_lines(&m, &next, &a, &b));
        next.reverb = None;
        next.in_delay_ms = 5_000;
        assert!(!keeps_lines(&m, &next, &a, &b));
        next.in_delay_ms = 0;
        next.in_start_ms = 3_000;
        assert!(!keeps_lines(&m, &next, &a, &b));
        next.in_start_ms = 0;
        next.out_start_ms -= 4_000;
        assert!(!keeps_lines(&m, &next, &a, &b));
    }

    #[test]
    fn a_shorter_mix_must_leave_the_ending_and_the_first_line_intact() {
        let a = TrackAnalysis { silence_end_ms: 59_000, vocal_end_ms: 58_000, ..Default::default() };
        let mut b = TrackAnalysis {
            vocal_start_ms: 12_000, lufs: -12.0,
            head: Some(Edge { levels: vec![30; Edge::LEVELS], ..Default::default() }),
            ..Default::default()
        };
        let first = blank(TransitionKind::BeatMatched, 30_000, 0, 30_000, String::new());
        let mut next = blank(TransitionKind::ReverbWash, 52_000, 1_000, 8_000, String::new());
        next.in_fade_end_ms = 3_000;
        assert!(preserves_phrases(&first, &next, &a, &b));
        // Four quiet blocks and a crash at 800 ms pass the RMS gate.
        next.in_fade_end_ms = 700;
        b.head.as_mut().unwrap().levels[5..10].copy_from_slice(&[100, 100, 90, 90, 20]);
        assert!(Levels::intro(&b).unwrap().db(1_000, 5).unwrap() >= b.lufs - 10.0);
        assert!(!preserves_phrases(&first, &next, &a, &b));
        b.head.as_mut().unwrap().levels.fill(60);
        assert!(!preserves_phrases(&first, &next, &a, &b));
        b.head.as_mut().unwrap().levels.fill(30);
        let short = blank(TransitionKind::ReverbWash, 56_000, 1_000, 4_000, String::new());
        assert!(!preserves_phrases(&first, &short, &a, &b));
        next.out_start_ms -= 2_000;
        assert!(!preserves_phrases(&first, &next, &a, &b));
        next.out_start_ms += 2_000;
        next.in_fade_end_ms = 20;
        assert!(!preserves_phrases(&first, &next, &a, &b));
        next.in_fade_end_ms = 3_000;
        next.in_start_ms = 6_000;
        assert!(!preserves_phrases(&first, &next, &a, &b));
    }
}
