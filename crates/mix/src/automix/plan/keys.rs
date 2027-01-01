//! Bringing the incoming song into the key and tuning of the outgoing one.
use super::*;

/// The fewest semitones that bring a clashing incoming key (trusted keys at least [`KEY_CLASH`] apart) next to the
/// outgoing one on the Camelot wheel, the nearer result first. Different modes cannot always
/// reach a compatible key within two semitones.
pub(super) fn key_shift(a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i32> {
    if a.key_confidence.min(b.key_confidence) < KEY_MIN_CONFIDENCE {
        return notes_shift(a, b);
    }
    camelot_dist(a, b).filter(|d| *d >= KEY_CLASH)?;
    [1, -1, 2, -2]
        .into_iter()
        .filter_map(|s| key_distance(a.key, transposed_key(b.key, s)).filter(|d| *d <= 1).map(|d| (s, d)))
        .min_by_key(|&(s, d)| (s.abs(), d))
        .map(|(s, _)| s)
}

/// Protect a closing vocal from a conflicting accompaniment. The two
/// minute-long pitch profiles alone are too coarse to veto a drum blend.
pub(super) fn spoils_chord(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, shift: i32) -> bool {
    let start = p.in_heard_ms() as f64;
    let end = p.out_heard_until_ms();
    if end <= start { return false; }
    let from = p.out_start_ms + p.out_heard_ms(start).round() as i64;
    let to = p.out_start_ms + p.out_heard_ms(end).round() as i64;
    let overlap = |lo, hi| hi > lo && hi > from && lo < to;
    if !overlap(a.vocal_start_ms, a.vocal_end_ms)
        || !a.vocals.is_empty() && !a.vocals.iter().any(|v| overlap(v.start_ms, v.end_ms)) {
        return false;
    }
    let (Some(tail), Some(head)) = (&a.tail, &b.head) else { return false };
    harmony_fit(&tail.harmony, &head.harmony).is_some_and(|fit| fit >= NOTES_AGREE)
        && harmony_fit(&tail.harmony, &transposed_notes(&head.harmony, shift)).is_some_and(|fit| fit < NOTES_RUB)
}

/// The same by the notes the two ends play, where a key is not sure: the shift that makes two that rub go together.
pub(super) fn notes_shift(a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i32> {
    let (tail, head) = (&a.tail.as_ref()?.harmony, &b.head.as_ref()?.harmony);
    let own = harmony_fit(tail, head).filter(|&f| f < NOTES_RUB)?;
    [1, -1, 2, -2]
        .into_iter()
        .filter_map(|st| Some((st, harmony_fit(tail, &transposed_notes(head, st))? - NOTES_SHIFT_COST * f64::from(i32::abs(st)))))
        .max_by(|x, y| x.1.total_cmp(&y.1))
        .filter(|&(_, fit)| fit >= NOTES_AGREE && fit - own >= NOTES_AGREE)
        .map(|(st, _)| st)
}

/// Twelve notes from C, `st` semitones up.
pub(super) fn transposed_notes(notes: &[f32], st: i32) -> Vec<f32> {
    let n = notes.len() as i32;
    (0..n).map(|i| notes[(i - st).rem_euclid(n) as usize]).collect()
}

/// `b` as it plays `st` semitones up: its key and its opening's notes.
pub(super) fn transposed(b: &TrackAnalysis, st: i32) -> TrackAnalysis {
    let mut keyed = TrackAnalysis { key: transposed_key(b.key, st), ..b.clone() };
    if let Some(head) = &mut keyed.head {
        head.harmony = transposed_notes(&head.harmony, st);
    }
    keyed
}

/// What two ends moved into one key have in common at least ([`harmony_fit`]), about two steps on the Camelot wheel, and
/// what a further shift has to win by.
pub(super) const NOTES_AGREE: f64 = 0.3;
pub(super) const NOTES_SHIFT_COST: f64 = 0.05;

/// Beats of the incoming song a key shift takes to glide back per semitone: slowly enough not to sound like a sag.
pub(super) const KEY_RAMP_BEATS: f64 = 32.0;

/// Play in a compatible key only when the return to the recorded pitch fits before the first
/// line. It starts after the tail and follows the incoming deck's clock through loops and bends.
pub(super) fn in_key(p: &mut TransitionPlan, st: i32, b: &TrackAnalysis, duration: i64, style: MixStyle) -> bool {
    let Some(ramp_ms) = key_returns(p, f64::from(st), b, duration, style) else { return false };
    p.in_key = Some(KeyShift { semitones: st as f32, ramp_ms });
    p.reason += &format!(", in key: {st:+} semitone{}", if st.abs() == 1 { "" } else { "s" });
    true
}

/// How long the incoming song takes to glide back from `st` semitones off after `p`, ms, where it is back in its
/// own key in time ([`in_key`]).
pub(super) fn key_returns(p: &TransitionPlan, st: f64, b: &TrackAnalysis, duration: i64, style: MixStyle) -> Option<i64> {
    if !b.bpm.is_finite() || b.bpm <= 0.0 {
        return None;
    }
    let ramp_ms = (KEY_RAMP_BEATS * st.abs() * 60_000.0 / b.bpm).round() as i64;
    let restored = p.in_start_ms as f64 + p.in_song_ms(p.duration_ms as f64 + ramp_ms as f64);
    // Reserve the last third for the next mix, plus a bar to settle. Once the actual
    // outgoing cue is known the engine can end the glide earlier if it needs to.
    let ending = Ending::of(b, duration);
    let reserve = (duration / 3).min(60_000);
    if ending.skipped(restored + bar_ms(b)) < reserve as f64 {
        return None;
    }
    // A slow return still changes the singer's register throughout the
    // opening verse. Reserve a beat for pickups ahead of timed lyrics.
    // Back up missing or late lyric boundaries with the measured lead.
    let safe = restored + if style == MixStyle::Dj { 60_000.0 / b.bpm } else { 0.0 };
    if sings_before(b, safe) || (style == MixStyle::Dj && (b.vocals.iter().any(|v| (v.start_ms as f64) < safe)
        || moves::lead_from(b, p.in_start_ms).is_some_and(|t| (t as f64) < safe))) {
        return None;
    }
    // A synth can play in the matched key, but a slow bend back to
    // concert pitch is exposed if its lead continues past the handoff.
    let return_at = p.in_start_ms as f64 + p.in_song_ms(p.duration_ms as f64);
    if b.vocal_end_ms == 0 && b.intro_bars.iter().any(|bar| {
        let start = bar.start_ms as f64;
        start < restored && start + bar_ms(b) > return_at && moves::lead_voice(&b.intro_bars, start)
    }) {
        return None;
    }
    Some(ramp_ms)
}

/// Camelot distance when both keys are trusted; where one is not, [`KEY_FAR`] for two ends whose notes rub, and None for
/// no reason to keep them apart.
pub(in crate::automix) fn camelot_dist(a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i32> {
    if a.key_confidence >= KEY_MIN_CONFIDENCE && b.key_confidence >= KEY_MIN_CONFIDENCE {
        return key_distance(a.key, b.key);
    }
    (harmony_fit(&a.tail.as_ref()?.harmony, &b.head.as_ref()?.harmony)? < NOTES_RUB).then_some(KEY_FAR)
}

/// [`harmony_fit`] below which two songs are as good as in keys far apart.
pub(super) const NOTES_RUB: f64 = -0.05;

/// The next song tuned to the old one while they play together, on top of any change of key: bands tune by ear, and two
/// of them 30 cents apart are sour at the same note. It glides back to its own after the mix.
pub(super) fn in_tune(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, duration: i64, s: &AutoMixSettings) {
    let (Some(tail), Some(head)) = (&a.tail, &b.head) else { return };
    if !p.keep_pitch || !s.filter_effects || tail.tuning == 0.0 || head.tuning == 0.0 {
        return;
    }
    // Keys and notes are named against each song's own tuning: two in one key are this far apart, even past half a semitone.
    let off = f64::from(tail.tuning - head.tuning);
    let semitones = p.in_key.map_or(0.0, |k| f64::from(k.semitones)) + off;
    if off.abs() < OUT_OF_TUNE {
        return;
    }
    if let Some(ramp_ms) = key_returns(p, semitones, b, if duration > 0 { duration } else { b.duration_ms }, s.style) {
        p.in_key = Some(KeyShift { semitones: semitones as f32, ramp_ms });
        p.reason += &format!(", tuned by {:+.0} cents", off * 100.0);
    }
}

/// Two songs nearer than this in tuning are left as they are, semitones.
pub(super) const OUT_OF_TUNE: f64 = 0.08;
