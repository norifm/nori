//! The same pair on every grid that could carry it, and the best mix found on them.
use super::*;

/// Two songs matched on the beat.
#[derive(Clone)]
pub(super) struct Matched {
    /// Its window's score ([`worth`]).
    pub(super) worth: f64,
    /// How long both may sing in it ([`shared_s`]).
    pub(super) shared_s: f64,
    /// How much of the last word may be let go in it, seconds.
    pub(super) cut_s: f64,
    /// The next song's drop, or where it fills out or starts to sing, lands on the swap.
    pub(super) lands: bool,
    /// Only the wider tempo split needs an instrumental run-up.
    pub(super) needs_intro: bool,
    /// How long the two are on one beat, bars and ms of the outgoing song.
    pub(super) bars: f64,
    pub(super) ms: f64,
    pub(super) plan: TransitionPlan,
    /// The best window beside it that lets the old singer finish, where this one takes them away ([`last_line`]).
    pub(super) waits: Option<Box<Matched>>,
    /// The windows beside it that are other arrangements ([`second`]).
    pub(super) second: Vec<Matched>,
    /// A grid winner or its best different window, before the final corrections.
    pub(super) shortlisted: bool,
    /// How much of its score is what the ear charged it. None where it was not heard.
    pub(super) ear: Option<f64>,
}

impl Matched {
    pub(super) fn found(&self, loose: bool) -> Found {
        Found { loose, worth: self.worth, lands: self.lands, ear: self.ear }
    }

    /// Over before it is heard as a mix, and nothing lands in it.
    pub(super) fn short(&self) -> bool {
        !self.lands && (self.bars < SHORT_BARS || self.ms < SHORT_MS)
    }

    /// What a listener would miss in it, so that a move without the beat may be better.
    pub(super) fn fault(&self, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) -> Option<String> {
        let p = &self.plan;
        let cut = (sung_cut_s(p, a, s.style) - self.cut_s).max(0.0);
        let overlap = (both_sing_s(p, a, b, s) - self.shared_s).max(0.0);
        let sunk = bridge::sag(p, a, b).unwrap_or(0.0);
        if cut > 0.0 {
            Some(format!("beat match loses {cut:.1} s of singing"))
        } else if overlap > 0.0 {
            Some(format!("beat match overlaps {overlap:.1} s of lead vocals"))
        } else if sunk > SAG_MOST {
            Some(format!("beat match sinks {sunk:.0} dB s under the songs"))
        } else {
            (s.style != MixStyle::Dj && !b.vocals.is_empty() && p.in_start_ms > b.vocal_start_ms).then(|| "beat match skips the first word".into())
        }
    }

    /// The window can appear to lose a line that the final plan leaves at
    /// a measured rest. Check that plan with both faders and both voices.
    pub(super) fn playable(mut self, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<Self> {
        let fault = self.fault(a, b, s).is_some();
        if fault && !s.part_singers {
            return None;
        }
        self.plan = self.finished(a, b, room, s);
        if bridge::loses_both_leads(&self.plan, b) { return None; }
        if fault && (self.plan.out_unsung_from_ms.is_none() || self.fault(a, b, s).is_some()) {
            return None;
        }
        Some(self)
    }

    pub(super) fn finished(&self, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> TransitionPlan {
        let mut p = self.plan.clone();
        let (a, b) = in_one_metre(a, b, room.loose);
        let (beats, ear) = (warp::Kept::of(&a, &b), ear::Ear::of(&a, &b));
        finish_matched(&mut p, &a, &b, room, s, Known { beats: &beats, ear: ear.as_ref() });
        p
    }
}

/// Both songs as the last steps of a mix need them, worked out once for every window that is tried.
#[derive(Clone, Copy)]
pub(super) struct Known<'x> {
    pub(super) beats: &'x warp::Kept,
    pub(super) ear: Option<&'x ear::Ear>,
}

/// How far into the old song its beats are known to be the ones `p` is locked to, ms: past a grid laid over them where it
/// follows them one by one, and on over bars without a beat.
pub(super) fn beats_hold(p: &TransitionPlan, a: &TrackAnalysis, beats: &warp::Kept) -> i64 {
    let bar = bar_ms(a) as i64;
    let follows = !p.in_rates.is_empty() || !p.out_rates.is_empty();
    let grid = if a.outro_grid_to_ms > 0 && !follows { a.outro_grid_to_ms } else { i64::MAX };
    let kept = beats.out.last().map_or(i64::MAX, |x| x.at_ms + bar).min(grid);
    if moves::drums_end(a).is_some_and(|t| t <= kept) {
        return a.silence_end_ms;
    }
    let after = a.outro_bars.iter().position(|x| x.start_ms > kept).map_or(&[][..], |i| &a.outro_bars[i..]);
    after.iter().take_while(|x| moves::beatless(x)).last().map_or(kept, |x| x.start_ms + bar)
}

/// When the outro reaches a point in the recording, in ms from the start
/// of the mix. Round the grid and the fade alike. Otherwise a fraction
/// of a millisecond after a glide can turn bars of a fade into a quiet tail.
pub(super) fn outro_in_mix(p: &TransitionPlan, song_ms: f64) -> i64 {
    p.wall_of_out_heard(song_ms - p.out_start_ms as f64).round() as i64
}

/// Where the old song starts to slow down, ms into `p`.
pub(super) fn slows_at(p: &TransitionPlan, room: Room) -> i64 {
    room.slows.map_or(i64::MAX, |t| outro_in_mix(p, t))
}

/// An old song that still plays goes down over bars after its bass has gone, and not with it: the mix is made longer by
/// what that takes, as far as its music, its beats and the longest mix allow.
pub(super) fn let_go_slowly(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, beats: &warp::Kept) {
    let Some(swap) = p.bass_swap.filter(|_| p.out_tail.is_none() && p.roll.is_none() && p.brake.is_none() && p.out_loop.is_none()) else { return };
    let gone = swap.at_ms + swap.len_ms;
    let bar = bar_ms(a);
    let most = outro_in_mix(p, beats_hold(p, a, beats).min(a.silence_end_ms) as f64);
    let end = (gone + (LET_GO_BARS.1 * bar) as i64).min(most).min(room.max_len + p.in_delay_ms).min(slows_at(p, room));
    if end - p.out_fade_end_ms < (0.5 * bar) as i64 || !bridge::plays_on(p, a, end) {
        return;
    }
    // Not into its next line, which would be left halfway.
    let song = |t: i64| p.out_start_ms as f64 + p.out_heard_ms(t as f64);
    if sings_after(a, song(p.out_fade_end_ms)) && a.outro_bars.iter().any(|x| x.voice >= SOONER_VOICE && (song(p.out_fade_end_ms)..song(end)).contains(&(x.start_ms as f64))) {
        return;
    }
    let mut longer = p.clone();
    longer.lengthen(end);
    longer.out_fade_start_ms = longer.out_fade_start_ms.max(gone).min(end - (DJ_FALL_BARS * bar) as i64).max(p.out_fade_start_ms);
    longer.out_fade_end_ms = end;
    // The beats together until here part where the song is let run on.
    let swapped = (swap.at_ms + swap.len_ms) as f64;
    if warp::check(&longer, beats, swapped).is_err() && warp::check(p, beats, swapped).is_ok() {
        return;
    }
    if longer.in_key.is_none_or(|k| key_returns(&longer, f64::from(k.semitones), b, room.in_dur, s.style).is_some()) {
        *p = longer;
    }
}

/// A song that sings to its last bar stays up to the last word, and is gone with it at full level: once the next one has
/// the bass it comes down over its last bars instead, every word still heard. All the way down where its singer is gone.
pub(super) fn ease_out(p: &mut TransitionPlan, a: &TrackAnalysis) {
    let Some(swap) = p.bass_swap.filter(|_| p.out_tail.is_none() && p.roll.is_none() && p.brake.is_none()) else { return };
    let bars = |n: f64| (n * bar_ms(a)) as i64;
    let gone = swap.at_ms + swap.len_ms;
    // Let the last fill resolve. Holding an undrummed coda at full level
    // through the next phrase masks the new band's accents.
    if p.out_fade_end_ms > gone + bars(5.0) && moves::drums_end(a).is_some_and(|t| {
        (p.wall_of_out_heard((t - p.out_start_ms) as f64) - gone as f64).abs() <= bar_ms(a)
    }) {
        p.out_fade_start_ms = p.out_fade_start_ms.min(gone + bars(1.0));
        p.out_fade_end_ms = gone + bars(5.0);
        if let Some(lp) = &mut p.low_pass {
            lp.end_ms = lp.end_ms.min(p.out_fade_end_ms).max(lp.start_ms);
        }
    }
    let end = p.out_fade_end_ms;
    let from = gone.max(end - bars(DJ_FALL_BARS)).max(p.in_heard_ms());
    // Where it has a bar or two left after its last word it goes down over those.
    if end - from < bars(LET_GO_BARS.0) || end - p.out_fade_start_ms >= bars(LET_GO_BARS.0) {
        return;
    }
    let unsung = p.out_unsung_from_ms.is_some_and(|ms| p.out_start_ms as f64 + p.out_heard_ms(from as f64) >= ms as f64);
    p.out_fade_start_ms = from;
    if !unsung {
        p.out_tail = Some(Tail { db: LAST_WORDS_DB, end_ms: end });
        p.out_fade_end_ms = end - MIN_FADE_MS;
    }
}

/// The best mix on the beat over the other stretches of either end ([`other_grids`]), finished, when it is better than
/// the one over the grids in use and nothing would be missed in it.
pub(super) fn other_stretches((a, mut passed): (&TrackAnalysis, Option<&mut second::Passed<'_>>), (b, incs): (&TrackAnalysis, &[TrackAnalysis]), room: Room, s: &AutoMixSettings, short_cause: &str, by_beats: bool, whole: (&TrackAnalysis, &TrackAnalysis)) -> Option<Matched> {
    let outs = other_grids(a, true, room.loose);
    // The short blend tries the original grids separately. The loose DJ pass
    // includes them here, even when there are no other stretches.
    if !room.loose && outs.is_empty() && incs.is_empty() {
        return None;
    }
    let mut best: Option<Matched> = None;
    for (i, x) in core::iter::once(a).chain(&outs).enumerate() {
        for (j, y) in core::iter::once(b).chain(incs).enumerate() {
            if !grid_ok(x) || !grid_ok(y) {
                continue;
            }
            let over = best.as_ref().map(|b| b.worth).into_iter().chain(room.over).reduce(f64::max);
            let Ok(mut m) = matched_pair((x, y), Room { over, ..room }, s, short_cause, by_beats || i + j > 0, whole, passed.as_mut().is_some_and(|p| p.search())) else { continue };
            let (line, second) = (m.waits.take(), std::mem::take(&mut m.second));
            if let Some(passed) = &mut passed {
                let finish = |mut m: Matched| {
                    m = m.playable(x, y, room, s)?;
                    if i + j > 0 { m.worth -= outside_grid_cost(&m.plan, (x, y), (a, b), drift_limit(s)); }
                    Some(m)
                };
                // A shortened copy has forgotten what is sung past its exit.
                if let Some(line) = line.filter(|_| room.line.is_none()) { passed.waits.loose(*line, finish); }
                for m in second.into_iter().filter_map(finish) { passed.other(true, m); }
            }
            if best.as_ref().is_some_and(|b| b.worth >= m.worth) {
                continue;
            }
            if let Some(mut m) = m.playable(x, y, room, s) {
                if s.style == MixStyle::Dj && i + j > 0 {
                    m.worth -= outside_grid_cost(&m.plan, (x, y), (a, b), drift_limit(s));
                    if over.is_some_and(|score| score >= m.worth) {
                        continue;
                    }
                }
                let before = best.replace(m);
                if let Some((passed, m)) = passed.as_mut().zip(before) {
                    if room.line.is_none() { passed.beaten(true, m); } else { passed.other(true, m); }
                }
            }
        }
    }
    best
}

/// A short stretch can lock perfectly while the rest of the mix plays on two beats.
/// Check the same marks playback uses. The window has paid for its own loose beats
/// already. Allow one more brief disagreement where the tracker changed grids.
pub(super) fn outside_grid_cost(p: &TransitionPlan, stretch: (&TrackAnalysis, &TrackAnalysis), whole: (&TrackAnalysis, &TrackAnalysis), max_change: f64) -> f64 {
    let apart = |a: &TrackAnalysis, b: &TrackAnalysis| {
        let mut mix = p.clone();
        warp::settle(&mut mix, a, b, max_change);
        warp::apart_s(&mix, a, b)
    };
    let (a, b) = in_one_metre(whole.0, whole.1, p.kind == TransitionKind::BeatMatched);
    let heard = apart(&a, &b);
    if heard <= 2.0 * APART_FREE_S {
        return 0.0;
    }
    let paid = apart(stretch.0, stretch.1).max(APART_FREE_S);
    APART_COST * (heard - paid - APART_FREE_S).max(0.0)
}

/// Whether a DJ cues the incoming song in at `t` (ms), past [`MAX_SKIP_MS`] of it: what goes unheard is the quiet opening
/// of a song made for it, on a machine's beat or with a drop to come (a guitar that opens a ballad is the song),
/// with a sample or two of a voice at most, and not more than [`CUED_PAST_MS`] or a quarter of the song.
pub(super) fn cues_past(b: &TrackAnalysis, t: f64) -> bool {
    let (unheard, heard) = b.intro_bars.split_at(b.intro_bars.partition_point(|x| (x.start_ms as f64) < t));
    let mean = |bars: &[crate::types::BarProfile], of: fn(&crate::types::BarProfile) -> f32| bars.iter().map(of).sum::<f32>() / bars.len().max(1) as f32;
    let quiet = mean(unheard, |x| x.level_db);
    let skips = t - b.silence_start_ms as f64;
    (skips <= MAX_SKIP_MS as f64 || b.drop_ms as f64 >= t || b.stability >= MACHINE_STABILITY) && skips <= CUED_PAST_MS.min((music_end(b, b.duration_ms) - b.silence_start_ms) as f64 / 4.0) && !unheard.is_empty() && !heard.is_empty()
        && mean(unheard, |x| x.voice) <= CUED_PAST_SUNG && quiet <= -QUIET_OPENING_DB && quiet <= mean(heard, |x| x.level_db) - QUIET_OPENING_DB
}

/// The most of a quiet opening a DJ cues past, and how far under the song it is.
pub(crate) const CUED_PAST_MS: f64 = 62_000.0;
pub(super) const CUED_PAST_SUNG: f32 = 0.2;
/// The steadiness of a whole song only machines keep.
pub(super) const MACHINE_STABILITY: f32 = 0.9;
pub(super) const QUIET_OPENING_DB: f32 = 3.0;

/// The mean level of the [`FULL_BARS`] bars from `t`, dB against the song's; None where they are not all profiled.
pub(super) fn level_from(bars: &[crate::types::BarProfile], t: f64, bar: f64) -> Option<f32> {
    let sum = (0..FULL_BARS).map(|i| moves::bar_at(bars, t + (i as f64 + 0.5) * bar).map(|x| x.level_db)).sum::<Option<f32>>()?;
    Some(sum / FULL_BARS as f32)
}

/// How far the next song is under the last one once that has left, dB past what is free.
pub(super) fn lands_under(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let (bar, bar_in) = (bar_ms(a), bar_ms(b));
    let before = level_from(&a.outro_bars, p.out_start_ms as f64 - FULL_BARS as f64 * bar, bar);
    let after = level_from(&b.intro_bars, p.in_start_ms as f64 + p.in_song_ms(p.out_fade_end_ms.min(p.duration_ms) as f64), bar_in);
    before.zip(after).map_or(0.0, |(before, after)| f64::from(before.min(0.0) - after - ENERGY_FREE_DB).clamp(0.0, 12.0))
}

/// Per dB of [`lands_under`] for a move that shares no tempo.
pub(super) const SINKS_COST: f64 = 0.16;

/// Where the opening rises to the song's own level and stays there for bars, ms.
pub(super) fn fills_out(b: &TrackAnalysis) -> Option<f64> {
    let bars = &b.intro_bars;
    let mean = |r: std::ops::Range<usize>| bars.get(r).map(|x| x.iter().map(|b| b.level_db).sum::<f32>() / x.len().max(1) as f32);
    (2..bars.len()).find(|&i| {
        mean(i..i + FULL_BARS).zip(mean(i.saturating_sub(8)..i)).is_some_and(|(after, before)| after >= -ENERGY_FREE_DB && bars[i].level_db >= -ENERGY_FREE_DB && after - before >= FULL_RISE_DB)
    }).map(|i| bars[i].start_ms as f64)
}

/// Bars a level is taken over, and how far under the song's own is still full.
pub(super) const FULL_BARS: usize = 4;
pub(super) const ENERGY_FREE_DB: f32 = 2.0;
/// The rise over the eight bars before that tells filling out from a song already full.
pub(super) const FULL_RISE_DB: f32 = 2.5;

/// How long both songs may sing at once, seconds. A DJ lays a short opening under the last line for its drop to land
/// on the bar after it, and the EQ keeps the voices apart. Not over words whose times are known.
pub(super) fn shared_s(landing: Landing, a: &TrackAnalysis, b: &TrackAnalysis, prof: &Profile) -> f64 {
    if prof.lands_on_voice && a.vocals.is_empty() && b.vocals.is_empty() && matches!(landing, Landing::Drop | Landing::IntroEnd) { 2.0 } else { 0.0 }
}

/// A song counted in three as one counted in four: two of its bars are one of these, their six beats heard against four.
/// The bars of the two songs then start together, which is what is heard. None without its beats.
pub(super) fn in_fours(x: &TrackAnalysis, outro: bool) -> Option<TrackAnalysis> {
    let (beats, bars) = if outro { (&x.outro_beats, &x.outro_bars) } else { (&x.intro_beats, &x.intro_bars) };
    let beats = super::super::curve::cleaned(beats);
    // Of its bars every other starts one: those its phrases start on.
    let phrases: Vec<i64> = phrase::starts(bars, !outro).into_iter().map(|i| bars[i].start_ms).collect();
    let from = beats.iter().position(|b| b.downbeat)?;
    let starts = |from: usize| beats[from..].iter().step_by(6).filter(|b| phrases.iter().any(|t| (t - b.at_ms).abs() <= FOURS_NEAR_MS)).count();
    let from = if beats.len() > from + 3 && starts(from + 3) > starts(from) { from + 3 } else { from };
    let four: Vec<crate::types::Beat> = (0..).map(|k| (k, from + 3 * k / 2)).take_while(|&(_, i)| i + 1 < beats.len()).map(|(k, i)| {
        let (x, y) = (beats[i], beats[i + 1]);
        if k % 2 == 0 { crate::types::Beat { downbeat: k % 4 == 0, ..x } } else { crate::types::Beat { at_ms: (x.at_ms + y.at_ms) / 2, downbeat: false, sure: x.sure && y.sure } }
    }).collect();
    let grid = TrackAnalysis { bpm: x.bpm * 4.0 / 6.0, beats_per_bar: 4, beat_offset_ms: four.first()?.at_ms as f64, downbeat_phase: 0, ..x.clone() };
    Some(if outro { TrackAnalysis { outro_beats: four, ..grid } } else { TrackAnalysis { intro_beats: four, ..grid } })
}

/// How far a phrase of it starts from a beat it starts on, ms.
pub(super) const FOURS_NEAR_MS: i64 = 150;

/// Both songs in bars of four where only one of them was counted so, as they are mixed: two bars of two make one of four, and
/// a tracker unsure of a bar often hears two. The backbeats meet either way. Bars of three only in a `loose` mix.
pub(super) fn in_one_metre<'x>(a: &'x TrackAnalysis, b: &'x TrackAnalysis, loose: bool) -> (Cow<'x, TrackAnalysis>, Cow<'x, TrackAnalysis>) {
    let counted = |x: &'x TrackAnalysis, other: &TrackAnalysis, outro: bool| {
        let fours = match (bar_beats(x), bar_beats(other)) {
            (2, 4) => Some(TrackAnalysis { beats_per_bar: 4, ..x.clone() }),
            (3, 4) if loose => in_fours(x, outro),
            _ => None,
        };
        fours.map_or(Cow::Borrowed(x), Cow::Owned)
    };
    (counted(a, b, true), counted(b, a, false))
}

pub(super) fn matched_pair((a, b): (&TrackAnalysis, &TrackAnalysis), room: Room, s: &AutoMixSettings, short_cause: &str, by_beats: bool, whole: (&TrackAnalysis, &TrackAnalysis), collect: bool) -> Result<Matched, String> {
    let (a, b) = in_one_metre(a, b, room.loose);
    let (a, b) = (&*a, &*b);
    let laid = |m: &mut Matched| {
        let p = &mut m.plan;
        if s.filter_effects && bridge::spent_lock(p, a, b) {
            return Err("the ending has faded below the incoming beat".to_string());
        }
        end_lines(p, a, b, room, s);
        if m.needs_intro && !room_to_accelerate(m.finished(a, b, room, s), whole.0, whole.1, drift_limit(s)) {
            return Err("not enough steady instrumental bars for the tempo change".into());
        }
        Ok(())
    };
    let matched = |song: &TrackAnalysis, cause: &str| {
        let mut m = beat_matched(a, song, room, s, cause, by_beats, collect)?;
        m.waits = m.waits.take().and_then(|mut w| laid(&mut w).ok().map(|()| w));
        m.second.retain_mut(|w| laid(w).is_ok());
        laid(&mut m).map(|()| m)
    };
    if let Some(st) = key_shift(a, b).filter(|_| s.keep_pitch) {
        let keyed = transposed(b, st);
        let v = pair_gate(a, &keyed, room.out_dur);
        match matched(&keyed, if v.clash { v.cause } else { v.short_cause }) {
            Ok(mut m) => {
                let keyed = |p: &mut TransitionPlan| (s.style != MixStyle::Dj || !spoils_chord(p, a, b, st)) && in_key(p, st, b, room.in_dur, s.style);
                if keyed(&mut m.plan) {
                    m.waits = m.waits.take().and_then(|mut w| keyed(&mut w.plan).then_some(w));
                    m.second.retain_mut(|w| keyed(&mut w.plan));
                    return Ok(m);
                }
            }
            Err(e) if e == BEHIND => return Err(e),
            Err(_) => {}
        }
    }
    matched(b, short_cause)
}
