//! What a mix may leave unheard. A few seconds of either song are the price of any mix ([`MAX_SKIP_MS`]). A DJ
//! goes further only where nothing the listener waits for is lost: not the last chorus, a returning hook, a line that may
//! still be sung, or a large part of a short song.

use super::{CLASH_LEAST_S, DROP_SKIP_COST, Ending, HOLE_FREE, MAX_SKIP_MS, Room, SAG_FREE, SINKS_DB, bar_ms, bridge, ear, fades_out, hidden_track, moves, music_end, opening_cost, sung_cut_s};
use crate::automix::mixer::outgoing_fader;
use crate::types::{AutoMixSettings, BarProfile, Edge, TrackAnalysis, TransitionPlan};

/// Bars of a passage that must be heard before the next song may cover it.
const HEARD_BARS: f64 = 2.0;
/// A returning phrase is preceded by this many bars without it. One that is going round already has been heard.
const AWAY_BARS: usize = 8;
/// The most of a song's music a long skip may leave out: a quarter.
const SHARE: f64 = 4.0;
/// Singing past the exit shorter than this can be the last word ringing, ms.
const LINE_MS: f64 = 4_000.0;

/// Whether the outgoing song is left where its listener can let it go. `slows`: where its ending starts to slow, past which
/// no shared beat is possible.
pub(super) fn keeps_ending(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, duration: i64, slows: Option<f64>) -> bool {
    let ending = Ending::of(a, duration);
    let left = heard_to(p);
    let end = music_to(a, duration);
    // A phrase retry can erase the entire vocal even inside the normal skip budget.
    // Check the original first word, before the shortened copy forgets it.
    if left <= a.vocal_start_ms as f64 && a.vocal_start_ms < a.vocal_end_ms && (a.vocal_start_ms as f64) < end { return false; }
    if hides_drop(a, end, left) && !drops_together(p, a, b) { return false; }
    let skipped = ending.skipped(p.out_start_ms as f64 + p.out_held_ms());
    if skipped <= MAX_SKIP_MS as f64 { return true; }
    if hook_returns(&a.outro_bars, left, end) { return false; }
    // It has come down for good, or its fade has begun: that is the outro.
    let rest = || a.outro_bars.iter().filter(|x| x.start_ms as f64 >= left && (x.start_ms as f64) < end);
    if rest().next().is_some() && rest().all(|x| x.level_db < -SINKS_DB) || fades_out(a, left).is_some() { return true; }
    if skipped > ending.skipped(a.silence_start_ms as f64) / SHARE { return false; }
    // The stem checks answer where a voice was listened for. Without one, singing marked past the exit is not silence.
    // An ending that slows has no beat to wait for.
    let sings_on = a.vocal_end_ms as f64 - left >= LINE_MS;
    !sings_on || voice_known(a) || slows.is_some_and(|t| t <= a.vocal_end_ms as f64)
}

/// Whether the next song covers the last drop of `a` before it has played, without a drop of its own on that beat.
pub(super) fn covers_drop(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, duration: i64) -> bool {
    a.last_drop_ms > 0 && hides_drop(a, music_to(a, duration), heard_to(p)) && !drops_together(p, a, b)
}

/// Whether `later`, which lets the last drop play, is as good to hear as `p`, which covers it. It has to be clean: no word
/// lost, no two singers, no hole, and the old song ringing out or let go over a bar. What it may be worse by beyond that is
/// what a skipped drop costs. Two songs nobody has listened to are told apart by their bars.
pub(super) fn worth_waiting(p: &TransitionPlan, later: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> bool {
    let rings = later.reverb.is_some() || later.echo.is_some() || (later.out_fade_end_ms - later.out_fade_start_ms) as f64 >= bar_ms(a);
    if !rings || !keeps_ending(later, a, b, room.out_dur, room.slows) || !keeps_opening(later, b, room.in_dur)
        || sung_cut_s(later, a, s.style) > 0.0 || moves::lead_overlap(later, a, b) > moves::lead_overlap(p, a, b).min(CLASH_LEAST_S)
        || opening_cost(later, b, s.style) > opening_cost(p, b, s.style) {
        return false;
    }
    let Some(ear) = ear::Ear::of(a, b) else {
        return bridge::sag(later, a, b).is_some_and(|sag| sag <= SAG_FREE);
    };
    let [now, then] = [p, later].map(|p| ear.for_shuffle(p, !s.match_loudness));
    ear.hole(later) <= HOLE_FREE && then.voices_s <= CLASH_LEAST_S && then.cut_s == 0.0 && then.holes_s == 0.0
        && then.cost() <= now.cost() + DROP_SKIP_COST
}

/// Whether the outgoing song, heard to `left` with its music on to `end`, is gone before its last drop has played.
fn hides_drop(a: &TrackAnalysis, end: f64, left: f64) -> bool {
    let (drop, heard) = (a.last_drop_ms as f64, HEARD_BARS * bar_ms(a));
    drop > 0.0 && drop + 2.0 * heard <= end && left < drop + heard
}

/// Where the song's own music ends, ms. What follows a long gap is another recording.
fn music_to(a: &TrackAnalysis, duration: i64) -> f64 {
    hidden_track(a, duration).map_or_else(|| Ending::of(a, duration).music_end, |(gap, _)| gap)
}

/// Whether enough of the incoming song is left once it has been cued in.
pub(super) fn keeps_opening(p: &TransitionPlan, b: &TrackAnalysis, duration: i64) -> bool {
    let end = music_end(b, duration);
    let (music, skipped) = (end - b.silence_start_ms, p.in_start_ms - b.silence_start_ms);
    (skipped <= MAX_SKIP_MS || skipped as f64 <= music as f64 / SHARE)
        && (end - p.in_start_ms) as f64 >= 2.0 * p.in_song_ms(p.duration_ms as f64)
}

/// The last of the outgoing song played within 6 dB of its level, song ms. Under a tail turned low it is a murmur.
pub(super) fn heard_to(p: &TransitionPlan) -> f64 {
    let fader = outgoing_fader(p);
    let (mut up, mut down) = (0.0, p.out_heard_until_ms());
    if fader(down) >= 0.5 { up = down; }
    while down - up > 10.0 {
        let t = 0.5 * (up + down);
        if fader(t) >= 0.5 { up = t } else { down = t }
    }
    let read = p.out_song_ms(up);
    p.out_start_ms as f64 + p.out_loop.map_or(read, |l| l.held(read))
}

/// Both last drops on one beat: the incoming one takes the place of the outgoing one on purpose.
fn drops_together(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let Some(swap) = p.bass_swap.filter(|_| b.drop_ms > 0) else { return false };
    let hit = (swap.at_ms + swap.len_ms) as f64;
    let beat = bar_ms(a) / super::bar_beats(a) as f64;
    (p.out_start_ms as f64 + p.out_heard_ms(hit) - a.last_drop_ms as f64).abs() <= beat
        && (p.in_start_ms as f64 + p.in_song_ms(hit) - b.drop_ms as f64).abs() <= beat
}

/// Whether a phrase known from earlier in the song comes back after `left`, having been away.
fn hook_returns(bars: &[BarProfile], left: f64, end: f64) -> bool {
    bars.iter().enumerate().any(|(i, x)| {
        x.reprise && x.start_ms as f64 >= left && (x.start_ms as f64) < end
            && i >= AWAY_BARS && !bars[i - AWAY_BARS..i].iter().any(|y| y.reprise)
    })
}

/// Whether `next` leaves the outgoing song before a returning phrase that `now` still plays.
pub(super) fn hook_between(a: &TrackAnalysis, next: &TransitionPlan, now: &TransitionPlan) -> bool {
    hook_returns(&a.outro_bars, heard_to(next), heard_to(now))
}

fn voice_known(a: &TrackAnalysis) -> bool {
    !a.vocals.is_empty() || a.tail.as_ref().is_some_and(|t| t.part(ear::VOICE).len() as i64 * Edge::LEVEL_MS >= a.duration_ms - a.vocal_end_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automix::plan::blank;
    use crate::types::{BassSwap, OutLoop, Tail, TransitionKind, VocalSpan};

    const LENGTH: i64 = 240_000;

    /// Two-second bars over the last 80 seconds.
    fn song() -> TrackAnalysis {
        let outro_bars = (0..40).map(|i| BarProfile { start_ms: 160_000 + i * 2_000, pulse: 1.0, ..Default::default() }).collect();
        TrackAnalysis { duration_ms: LENGTH, silence_end_ms: LENGTH, bpm: 120.0, bpm_confidence: 0.9, stability: 0.9, beats_per_bar: 4, lufs: -9.0, outro_bars, ..Default::default() }
    }

    /// At full level to `at`, gone two bars later.
    fn leaves(at: i64) -> TransitionPlan {
        let mut p = blank(TransitionKind::BeatMatched, at - 8_000, 0, 12_000, String::new());
        (p.out_fade_start_ms, p.out_fade_end_ms) = (8_000, 12_000);
        p
    }

    fn keeps(p: &TransitionPlan, a: &TrackAnalysis) -> bool {
        keeps_ending(p, a, &song(), LENGTH, None)
    }

    #[test]
    fn a_chorus_counts_as_heard_only_at_its_own_level() {
        let a = TrackAnalysis { last_drop_ms: 210_000, ..song() };
        assert!(!keeps(&leaves(205_000), &a) && keeps(&leaves(214_000), &a));
        // A murmur under the next song is not the chorus. A blend that keeps it up is.
        let mut p = leaves(205_000);
        p.lengthen(24_000);
        p.out_tail = Some(Tail { db: -12.0, end_ms: 24_000 });
        assert!(!keeps(&p, &a));
        p.out_tail = None;
        (p.out_fade_start_ms, p.out_fade_end_ms) = (18_000, 24_000);
        assert!(keeps(&p, &a), "heard to {}", heard_to(&p));
        // Going round four bars before it, the song never gets there however long the mix is.
        p.out_loop = Some(OutLoop { at_ms: 0, ms: 8_000, rounds: None });
        assert!(!keeps(&p, &a));
        // The next song's drop on that same beat is a trade.
        let mut p = leaves(210_000);
        p.bass_swap = Some(BassSwap { at_ms: 7_900, len_ms: 100, cut_hz: 180.0 });
        let b = TrackAnalysis { drop_ms: 8_000, ..song() };
        assert!(keeps_ending(&p, &a, &b, LENGTH, None) && !keeps(&p, &a));
        // Past a long gap another recording begins. Its drop is not this song's.
        let a = TrackAnalysis { last_drop_ms: 230_000, gap_ms: 215_000, exit_ms: 215_000, gap_end_ms: 229_000, ..song() };
        assert!(keeps(&leaves(211_000), &a));
    }

    #[test]
    fn a_hook_that_comes_back_is_waited_for() {
        let mut a = song();
        a.outro_bars[30].reprise = true;
        assert!(!keeps(&leaves(205_000), &a) && keeps(&leaves(222_000), &a));
        // One that has been going round is heard already.
        for i in [18, 22, 26] { a.outro_bars[i].reprise = true; }
        assert!(keeps(&leaves(205_000), &a));
    }

    #[test]
    fn a_long_outro_may_be_left() {
        let mut a = TrackAnalysis { duration_ms: 100_000, silence_end_ms: 100_000, ..song() };
        a.outro_bars.iter_mut().for_each(|x| x.start_ms -= 140_000);
        let p = leaves(60_000);
        assert!(!keeps_ending(&p, &a, &song(), 100_000, None), "over a third of a short song");
        a.outro_bars.iter_mut().filter(|x| x.start_ms >= 60_000).for_each(|x| x.level_db = -8.0);
        assert!(keeps_ending(&p, &a, &song(), 100_000, None));
    }

    #[test]
    fn an_unknown_voice_is_not_silence() {
        let p = leaves(205_000);
        let mut a = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 236_000, ..song() };
        assert!(!keeps(&p, &a));
        // Rows from before the parts were measured have an edge without them.
        a.tail = Some(Edge { levels: vec![18; Edge::LEVELS], ..Edge::default() });
        assert!(!keeps(&p, &a));
        // Listened for, it is up to the checks that read it. Nothing sung there is silence.
        a.tail.as_mut().unwrap().parts = vec![180; 4 * Edge::LEVELS];
        assert!(keeps(&p, &a));
        a.tail = None;
        assert!(keeps(&p, &TrackAnalysis { vocal_end_ms: 0, ..a.clone() }) && keeps(&p, &TrackAnalysis { vocal_end_ms: 206_000, ..a.clone() }));
        assert!(keeps(&p, &TrackAnalysis { vocals: vec![VocalSpan { start_ms: 190_000, end_ms: 200_000 }], ..a.clone() }));
        // Slowing under its last line, it has no later beat to share.
        assert!(keeps_ending(&p, &a, &song(), LENGTH, Some(215_000.0)));
    }
}
