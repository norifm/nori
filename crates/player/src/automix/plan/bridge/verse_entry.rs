use super::balance::{LIFT_CREST_DB, LIFT_FREE_DB, LIFT_MS_PER_DB};
use super::run_up::PRESENT_OVER_DB;
use super::singers::LATER_LEAST_MS;
use super::super as plan;
use super::takeover::takeover;
use super::verse;
use super::{Levels, STEP};
use crate::automix::mixer::{deck_gains, LIFT_RELEASE_MS};
use crate::automix::plan::{Room, sings_after};
use crate::types::{BassSwap, DeckEq, FaderRide, Reverb, TrackAnalysis, TransitionPlan, Window};

/// A riser should arrive before the first word. If the verse itself
/// starts the build, thin the old band on the way in instead.
pub(in super::super) fn clear_riser(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, out_duration: i64, max_change: f64) {
    use crate::types::{BandMove, Tail};
    let (Some(noise), Some(swap), Some(ride)) = (m.noise, m.bass_swap, m.fader_ride) else { return };
    if m.held_back.is_some() || m.out_unsung_from_ms.is_some() || m.out_tail.is_some() || m.in_eq.is_some()
        || m.reverb.is_some() || m.echo.is_some() || m.in_loop.is_some() || m.out_loop.is_some()
        || m.low_pass.is_none() || m.high_pass.is_none() || ride.outgoing || b.vocal_end_ms <= b.vocal_start_ms
        || b.vocal_start_ms <= m.in_start_ms || b.drop_ms <= b.vocal_start_ms {
        return;
    }
    let line = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).round() as i64;
    let first = noise.window.start_ms;
    let hit = noise.window.end_ms;
    let drum = (plan::bar_ms(a) / plan::bar_beats(a) as f64 / m.out_ratio_at(m.in_delay_ms as f64)).round() as i64;
    if !(250..=800).contains(&drum) { return; }
    let eq = |window, mid, high| {
        let band = |db| Some(BandMove { window, db });
        Some(DeckEq { low: None, mid: band(mid), high: band(high) })
    };
    if let Some(mut pickup) = verse::line_at_drop(m, a, b, out_duration, max_change) {
        pickup.takeover_ms = takeover(&pickup, a, b);
        *m = pickup;
        return;
    }

    let send = if line < first && ride.db < 0.0 && m.out_glide.is_some() && m.out_eq.is_some() {
        // A drumless pickup under a final guitar riff. Keep the low
        // pulse until the swap, without another sweep over the singer.
        let entry = m.in_delay_ms;
        let until = swap.at_ms + swap.len_ms;
        if m.in_start_ms > 2 * STEP || entry < drum || !(drum..=4 * drum).contains(&(line - entry))
            || m.out_fade_start_ms < entry + 12 * drum || until < entry + 20 * drum || until > m.duration_ms
            || a.vocal_end_ms.abs_diff(m.out_start_ms + m.out_heard_ms(entry as f64) as i64) > drum as u64
            || !plan::moves::no_drums(b, m.in_start_ms as f64, b.vocal_start_ms as f64)
            || a.vocals.iter().any(|v| v.end_ms > m.out_start_ms + m.out_heard_ms(line as f64) as i64) {
            return;
        }
        let window = Window { start_ms: entry - drum / 2, end_ms: line };
        m.out_eq = eq(window, -5.0, -3.0);
        m.fader_ride = None;
        m.out_fade_start_ms = entry + 4 * drum;
        m.out_fade_end_ms = entry + 9 * drum;
        m.out_tail = Some(Tail { db: -5.0, end_ms: until });
        window
    } else {
        // Double-time drums can keep hitting between syllables even
        // with the bass gone. Finish their fill before the slower line.
        let end = hit + 8 * drum;
        let out = m.out_start_ms + m.out_heard_ms(end as f64) as i64;
        if ride.db <= 0.0 || m.in_delay_ms != 0 || m.out_eq.is_some() || a.bpm < 160.0 || b.bpm > 110.0
            || a.vocal_end_ms > m.out_start_ms || first < 16 * drum || line <= swap.at_ms + 2 * drum
            || line >= hit || hit - line > 6 * drum || end > m.out_fade_start_ms || b.drop_ms - b.vocal_start_ms > 2_000
            || !plan::moves::no_drums(b, m.in_start_ms as f64, m.in_start_ms as f64 + m.in_song_ms(first as f64))
            || plan::Ending::of(a, if out_duration > 0 { out_duration } else { a.duration_ms }).skipped(out as f64) > plan::MAX_SKIP_MS as f64 {
            return;
        }
        m.out_eq = eq(Window { start_ms: first - 2 * drum, end_ms: line }, -8.0, -12.0);
        m.out_fade_start_ms = first + drum;
        m.out_fade_end_ms = end;
        Window { start_ms: first, end_ms: line - drum }
    };
    m.noise = None;
    m.high_pass = None;
    m.low_pass = None;
    m.reverb = Some(Reverb {
        send, decay_s: 3.4, wet_db: -6.0, low_cut_hz: 370.0,
        freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
    });
    m.reason = m.reason.replace("a riser into it", "clearing the band before the first line");
}

/// A wordless refrain can restart on the very beat the next singer
/// needs. Play the quiet riff leading up to that beat, leaving on a
/// measured breath. Both decks still reach the phrase on the same beat.
fn before_hum(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, voice: &Levels, duration: i64) {
    use crate::types::BandMove;
    let (Some(first), Some(ride)) = (b.intro_bars.first(), m.fader_ride) else { return };
    let entry = m.in_delay_ms;
    let cue = first.start_ms;
    let riff = m.in_start_ms - cue;
    if cue < b.silence_start_ms || cue > STEP || !(4_000..=10_000).contains(&riff)
        || m.in_start_ms.abs_diff(b.vocal_start_ms) > STEP as u64 || m.in_fade_start_ms != entry
        || m.out_eq.is_some() || m.in_key.is_some() || m.bend.is_some() || !m.in_rates.is_empty() || !m.out_rates.is_empty()
        || m.out_glide.is_some_and(|g| (g.to - 1.0).abs() > 0.03)
        || a.vocals.is_empty() || first.level_db < -15.0 || first.low_db > -15.0
        || !plan::moves::no_drums(b, cue as f64, m.in_start_ms as f64) {
        return;
    }
    let delay = entry - (riff as f64 / m.tempo_ratio).round() as i64;
    let end = entry - 3 * STEP / 2;
    let leave = m.out_start_ms + m.out_heard_ms(end as f64).round() as i64;
    if delay < 0 || end < 2_000 || a.vocals.iter().any(|v| v.end_ms > leave - 600)
        || voice.db(leave - STEP * 3 / 2, 2).is_none_or(|db| db > a.lufs - 15.0)
        || voice.db(leave - 1_500, 5).is_none_or(|db| db < a.lufs - 8.0)
        || plan::Ending::of(a, duration).skipped(leave as f64) > plan::MAX_SKIP_MS as f64 {
        return;
    }
    m.in_start_ms = cue;
    m.in_delay_ms = delay;
    m.in_fade_start_ms = delay;
    m.in_fade_end_ms = end - 150;
    m.out_fade_start_ms = end - 600;
    m.out_fade_end_ms = end;
    m.bass_swap = Some(BassSwap { at_ms: end - 400, len_ms: 350, cut_hz: plan::BASS_CUT_HZ });
    m.highs_in = None;
    m.high_pass = None;
    m.low_pass = None;
    m.vocal_duck = None;
    m.noise = None;
    let window = Window { start_ms: end - 2_000, end_ms: end - STEP };
    let band = Some(BandMove { window, db: -4.0 });
    m.out_eq = Some(DeckEq { low: None, mid: band, high: band });
    m.fader_ride = Some(FaderRide { window: Window { start_ms: entry, end_ms: entry + 1_600 }, db: -1.5, ..ride });
    m.takeover_ms = Some(end);
    m.reason = m.reason.replace("a riser into it", "opening riff before the refrain returns");
}

/// An instrumental outro can keep its beat under the next verse. When
/// a long run-up to the drop buries that verse, open on its first word
/// and move the outgoing band behind it. Neither playback clock moves.
pub(in super::super) fn open_verse(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, out_duration: i64) {
    use crate::types::BandMove;
    let Some(swap) = m.bass_swap else { return };
    let Some(noise) = m.noise else { return verse::release_stop(m, a, b) };
    if b.vocal_end_ms <= b.vocal_start_ms
        || b.head.as_ref().is_none_or(|head| head.part(plan::ear::VOICE).is_empty())
        || m.in_loop.is_some() || m.out_loop.is_some() || m.held_back.is_some() || m.out_unsung_from_ms.is_some()
        || m.in_eq.is_some() || m.in_high_pass.is_some() || m.in_low_pass.is_some() || m.out_tail.is_some()
        || m.reverb.is_some() || m.echo.is_some() || m.roll.is_some() || m.opening.is_some()
        || m.high_pass.is_none() || m.low_pass.is_none() {
        return;
    }
    let Some(tail) = a.tail.as_ref() else { return };
    let part = |index| {
        let data = tail.part(index);
        Levels { start: (a.duration_ms - data.len() as i64 * STEP).max(0), data }
    };
    let entry = m.in_delay_ms;
    let Some(first) = plan::moves::first_lead(b) else { return };
    let pickup = b.vocal_start_ms.min(first) - m.in_start_ms;
    let line = m.wall_of_in_song(pickup as f64).round() as i64;
    let at = line.max(entry + STEP / 2);
    let swap_end = swap.at_ms + swap.len_ms;
    let out = |t| m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
    let Some(ride) = m.fader_ride else {
        // The riser can cover a short call that precedes the beat.
        // Let the instrumental build into the call over the old groove.
        let bar = (plan::bar_ms(b) / m.tempo_ratio).round() as i64;
        if m.vocal_duck.is_some() || m.out_eq.is_some() || m.highs_in.is_some()
            || first.abs_diff(b.vocal_start_ms) > (5 * STEP) as u64 || line < entry + 2 * bar
            || m.in_fade_start_ms < line + bar / 2 || m.out_fade_start_ms <= line || swap.at_ms <= line + bar
            || noise.window.start_ms >= line || noise.window.end_ms <= line || a.vocal_end_ms >= out(entry)
            || !plan::moves::no_drums(b, m.in_start_ms as f64, b.vocal_start_ms as f64) {
            return;
        }
        m.in_fade_start_ms = entry;
        m.in_fade_end_ms = line - bar / 4;
        let window = Window { start_ms: line - bar, end_ms: line + bar / 2 };
        let band = |db| Some(BandMove { window, db });
        m.out_eq = Some(DeckEq { low: None, mid: band(-5.0), high: band(-2.5) });
        m.noise = None;
        m.reason = m.reason.replace("a riser into it", "opening call over the old groove");
        m.takeover_ms = takeover(m, a, b);
        return;
    };
    if ride.outgoing || ride.approach.is_some() || ride.db > -6.0 || m.in_fade_end_ms - m.in_fade_start_ms < 4_000 {
        return;
    }
    let onset = out(at);
    // Timed lyrics can miss a hummed ending or a pickup before the
    // first verse. Listen to both recordings where the faders open.
    if a.vocal_end_ms > out(at - 1_000) || a.vocals.iter().any(|v| v.end_ms > out(at - 1_000))
        || (1..=6).filter(|i| plan::moves::next_leads(m, b, (at + i * STEP) as f64)).count() < 5 {
        return;
    }
    let duration = if out_duration > 0 { out_duration } else { a.duration_ms };
    let voice = part(plan::ear::VOICE);
    let Some(sung) = voice.db(onset, 2_000 / STEP) else { return };
    if sung > a.lufs - 12.0 {
        if sung > a.lufs - 6.0 { before_hum(m, a, b, &voice, duration); }
        return;
    }
    if b.vocal_start_ms - first > 2 * plan::bar_ms(b) as i64 {
        // A sung motif introduces the verse. Keep the whole buildup,
        // easing the band back where the motif gives way to words.
        let hit = noise.window.end_ms;
        if m.out_eq.is_some() || m.highs_in.is_some() || m.vocal_duck.is_some() || m.in_fade_start_ms != entry
            || m.in_fade_end_ms >= noise.window.start_ms || hit < 2_300 || hit > m.out_fade_start_ms
            || at > entry + 2 * STEP || pickup < -2 * STEP || first < m.in_start_ms - STEP
            || b.drop_ms.abs_diff(b.vocal_start_ms) > (2 * STEP) as u64
            || (m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64) - hit as f64).abs() > 400.0 {
            return;
        }
        let window = Window { start_ms: hit - 2_300, end_ms: hit };
        let band = |db| Some(BandMove { window, db });
        m.in_fade_end_ms = entry + 140;
        m.out_eq = Some(DeckEq { low: None, mid: band(-5.0), high: band(-3.0) });
        m.fader_ride = Some(FaderRide { db: -3.0, ..ride });
        m.noise = None;
        m.reason = m.reason.replace("a riser into it", "sung pickup into the verse");
        m.takeover_ms = takeover(m, a, b);
        return;
    }
    if pickup < -2 * STEP || at + 3_000 > m.in_fade_end_ms || at + 4_000 > noise.window.start_ms
        || at + 6_000 > swap.at_ms || swap_end > m.duration_ms || ride.window.start_ms < at + 2_000
        || m.out_fade_start_ms < at + 1_000 || m.out_fade_end_ms < at + 2_000
        || b.vocal_end_ms < b.vocal_start_ms + 3_000 {
        return;
    }
    // A long guitar intro may already be audible before its singer.
    // Never close it again to make a later entrance.
    let start = (at - 3_000).max(entry);
    if start > m.in_fade_start_ms { return; }
    let release = swap_end.min(m.out_fade_end_ms);
    let clear = plan::Ending::of(a, duration).skipped(out(release) as f64) <= plan::MAX_SKIP_MS as f64;
    let window = Window { start_ms: (at - 1_350).max(0), end_ms: at + 180 };
    let band = |db| Some(BandMove { window, db });
    m.in_fade_start_ms = start;
    m.in_fade_end_ms = at;
    m.highs_in = None;
    m.vocal_duck = None;
    if clear {
        m.out_eq = Some(DeckEq { low: None, mid: band(-10.0), high: band(-6.0) });
        m.fader_ride = Some(FaderRide { db: -1.5, ..ride });
        m.noise = None;
        m.out_fade_start_ms = at + 900;
        m.out_fade_end_ms = release;
        m.reason = m.reason.replace("a riser into it", "first verse over the closing drums");
    } else {
        // When the drums can carry the whole transition, keep their
        // punch but leave more space for the new voice in the middle.
        let driving = [plan::ear::DRUMS, plan::ear::BASS].into_iter()
            .all(|i| part(i).db(onset, 2_000 / STEP).is_some_and(|db| db > a.lufs - 2.0));
        let (mid, high) = if driving { (-16.0, -7.0) } else { (-6.0, -3.0) };
        m.out_eq = Some(DeckEq { low: None, mid: band(mid), high: band(high) });
        m.fader_ride = Some(FaderRide { db: -3.0, ..ride });
        m.reason += ", first verse over the closing band";
    }
    m.takeover_ms = takeover(m, a, b);
}

/// Moving the first line back can leave two bands at full volume until
/// the last three beats. Give the incoming groove the last two bars,
/// leaving the old singer in front until the handoff.
pub(in super::super) fn trade_last_line(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, bounds: Room, max_change: f64) {
    use crate::types::{Band, BandMove, Echo, Tail};
    let (Some(swap), Some(head)) = (m.bass_swap, &b.head) else { return };
    let end = m.out_heard_until_ms() as i64;
    let beat = (plan::bar_ms(a) / plan::bar_beats(a) as f64 / m.out_ratio_at(m.in_delay_ms as f64)).round() as i64;
    let free = swap.at_ms + swap.len_ms;
    let first = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64);
    if b.vocal_start_ms < 4_000 || b.vocal_end_ms <= b.vocal_start_ms || m.brake.is_some() || m.out_glide.is_some_and(|g| g.window.end_ms > m.in_delay_ms)
        || m.in_loop.is_some() || m.out_loop.is_some() || m.roll.is_some() || m.held_back.is_some()
        || m.out_unsung_from_ms.is_some() || m.in_eq.is_some() || m.mid_dip.is_some()
        || m.opening.is_some() || m.in_low_pass.is_some() || m.in_high_pass.is_some() || m.vocal_duck.is_some()
        || m.echo.is_some() || m.reverb.is_some() || m.fader_ride.is_some_and(|r| r.outgoing || r.db < 0.0)
    {
        return;
    }
    let before = b.vocal_start_ms - 4_000;
    let level = |data: &[u8]| Levels { start: 0, data }.db(before, 4_000 / STEP);
    let (Some(intro), Some(drums)) = (level(&head.levels), level(head.part(plan::ear::DRUMS))) else { return };
    if m.out_eq.is_some() {
        if let Some(q) = expose_figure(m, a, b, free, intro, drums) {
            *m = q;
        }
        return;
    }
    if let Some(q) = quiet_figure(m, a, b, intro, drums, max_change) {
        *m = q;
        return;
    }
    if !(300..=800).contains(&beat) || end - free < 8 * beat || end - m.out_fade_start_ms > 4 * beat
        || m.in_delay_ms < 2 * beat || (first - end as f64).abs() > beat as f64 {
        return;
    }
    let band = |from, to, db| BandMove { window: Window { start_ms: free.max(end - from * beat), end_ms: end - to * beat }, db };
    let room = |width, decay_s, wet_db| Reverb {
        send: Window { start_ms: end - width * beat, end_ms: end }, decay_s, wet_db, low_cut_hz: 400.0,
        freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
    };
    if drums >= b.lufs - 5.0 && m.out_tail.is_some() {
        if m.bend.is_some() || m.fader_ride.is_some() { return; }
        let Some(mut next) = delay_intro(m, a, b, beat, bounds.max_len) else { return };
        let delay = next.in_delay_ms - m.in_delay_ms;
        if free + delay > end - 4 * beat { return; }
        next.out_fade_start_ms = (free + delay).max(end - 7 * beat);
        next.out_fade_end_ms = end - beat / 2;
        next.out_tail = Some(Tail { db: -5.0, end_ms: end });
        next.out_eq = Some(DeckEq { high: Some(band(14, 4, -4.0)), ..Default::default() });
        let mid = band(2, -1, -3.0);
        next.in_eq = Some(DeckEq { low: None, mid: Some(mid), high: Some(band(3, 0, -2.0)) });
        let dotted = delay > 3 * beat && 3 * beat <= 2_000;
        next.echo = Some(Echo {
            delay_ms: if dotted { 3 * beat / 2 } else { beat }, feedback: 0.56, wet_db: if dotted { -3.0 } else { -5.0 }, duck: None,
            send: Some(Window { start_ms: end - beat - 300, end_ms: end - 100 }),
            band: Some(Band { low_hz: 350.0, high_hz: 6_600.0 }),
        });
        next.reverb = Some(room(3, 4.8, -3.0));
        if !plan::moves::make_room(&mut next, a, b) { next.echo = None; }
        next.reason += ", one bar of drums between the voices";
        *m = next;
    } else {
        if intro < b.lufs - 4.0 {
            if !carry_quiet_verse(m, b, end, beat, intro, drums) { return; }
            // Even fully lifted, a sparse riff can be much quieter than
            // the chorus. Bring the chorus down over several bars and
            // let the singer answer on the release.
            let at = |t| m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
            let limit = bounds.out_dur.min(a.silence_end_ms);
            let last = Levels::outro(a).and_then(|tail| tail.db(at(end) - 4_000, 4_000 / STEP));
            let lifted = intro + m.in_gain_db + m.fader_ride.map_or(0.0, |r| r.db);
            if last.is_some_and(|db| db + m.out_gain_db > lifted + 8.0)
                && !sings_after(a, at(end - beat) as f64) && at(end + 2 * beat) <= limit && end + 2 * beat <= bounds.max_len
                && m.in_fade_end_ms <= end - 14 * beat && m.in_rates.is_empty() && m.out_rates.is_empty()
            {
                m.bass_swap = Some(BassSwap { at_ms: end - 4 * beat, len_ms: 3 * beat, ..swap });
                m.out_fade_start_ms = end - 14 * beat;
                m.out_fade_end_ms = end;
                m.out_tail = Some(Tail { db: -7.0, end_ms: end + 2 * beat });
                m.out_eq = Some(DeckEq { low: None, mid: Some(band(16, 1, -1.5)), high: Some(band(16, 1, -8.0)) });
                m.lengthen(end + 2 * beat);
                m.takeover_ms = takeover(m, a, b);
                m.reason += ", quiet verse on the release";
                return;
            }
            // Over a quiet figure, let the last word ring out. Leave
            // one bar of the figure by itself before the first line.
            if let Some(mut next) = delay_intro(m, a, b, beat, bounds.max_len) {
                let until = end + 2 * beat;
                let at = m.out_start_ms + next.out_heard_ms(until as f64).ceil() as i64;
                if at <= limit && until + beat <= next.duration_ms && next.in_fade_end_ms <= end - 4 * beat {
                    next.bass_swap = Some(BassSwap { at_ms: end - 4 * beat, len_ms: 3 * beat, ..swap });
                    next.out_fade_start_ms = end - 4 * beat;
                    next.out_fade_end_ms = end;
                    next.out_tail = Some(Tail { db: -5.0, end_ms: until });
                    next.out_eq = Some(DeckEq { low: None, mid: Some(band(6, 0, -1.5)), high: Some(band(9, 1, -5.0)) });
                    next.reverb = Some(room(4, 3.0, -5.0));
                    next.reason += ", a bar of the quiet riff before the verse";
                    *m = next;
                    return;
                }
            }
        } else if m.out_tail.is_none() || intro < b.lufs - 1.0 {
            return;
        }
        // The mid cut also turns the singer down. Leave the last
        // syllable within 9 dB of the line until the final beat.
        m.out_fade_start_ms = free.max(end - 12 * beat);
        m.out_fade_end_ms = end - beat.min(420);
        m.out_tail = Some(Tail { db: -6.0, end_ms: end });
        m.out_eq = Some(DeckEq { low: None, mid: Some(band(12, 3, -3.0)), high: Some(band(14, 4, -6.0)) });
        m.reverb = Some(room(9, 4.8, -4.0));
        m.reason += ", easing the band under the last line";
    }
}

/// Move the entire incoming deck by one of its bars. Keep the two
/// grooves locked through the extra beats, including at half time.
fn delay_intro(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beat: i64, max_len: i64) -> Option<TransitionPlan> {
    let swap = m.bass_swap?;
    if !m.in_rates.is_empty() || !m.out_rates.is_empty() || m.highs_in.is_some()
        || m.low_pass.is_some() || m.high_pass.is_some() || m.noise.is_some() {
        return None;
    }
    let delay = (plan::bar_ms(b) / m.tempo_ratio).round() as i64;
    if delay > max_len - m.duration_ms || (delay - 2 * beat).abs().min((delay - 4 * beat).abs()) > 40 { return None; }
    let mut next = m.clone();
    next.in_delay_ms += delay;
    next.in_fade_start_ms += delay;
    next.in_fade_end_ms += delay;
    if let Some(bend) = &mut next.bend {
        if bend.start_ms < m.in_delay_ms { return None; }
        bend.start_ms += delay;
        bend.end_ms += delay;
    }
    if let Some(lift) = &mut next.fader_ride {
        if lift.approach.is_some() { return None; }
        lift.window.start_ms += delay;
        lift.window.end_ms += delay;
    }
    next.bass_swap = Some(BassSwap { at_ms: swap.at_ms + delay, ..swap });
    next.lengthen(m.duration_ms + delay);
    next.takeover_ms = m.takeover_ms.map(|t| t + delay);
    // The EQ crossover may start between beats. Anchor the check on
    // a real attack, then verify every beat heard on both decks.
    let beats = plan::warp::Kept::of(a, b);
    let anchor = beats.inc.iter().find(|x| x.sure && x.at_ms > m.in_start_ms)?;
    let wall = next.wall_of_in_song((anchor.at_ms - m.in_start_ms) as f64);
    if !plan::warp::entrance_holds(&next, &beats, wall) { return None; }
    Some(next)
}

/// A loud hook can mask a sparse picked figure even with both faders up.
/// If the verse stays quiet, ease the hook down through the last line
/// and leave the plucks exposed before the first word. Keep the beat.
fn expose_figure(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, at: i64, intro: f32, drums: f32) -> Option<TransitionPlan> {
    use crate::automix::mixer::RIDE_MOST_DB;
    use crate::types::BandMove;
    let eq = m.out_eq?;
    if eq.low.is_some() || eq.mid != eq.high || eq.mid?.window.start_ms != m.in_heard_ms() || eq.mid?.db < -3.0
        || intro >= b.lufs - 4.0 || drums >= b.lufs - 12.0 { return None; }
    let ride = m.fader_ride.filter(|r| r.approach.is_none() && r.db > 0.0 && r.window.end_ms > m.duration_ms)?;
    let swap = m.bass_swap?;
    let beat = (plan::bar_ms(b) / plan::bar_beats(b) as f64 / m.in_ratio_at(at as f64)).round() as i64;
    let first = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).round() as i64;
    let last = m.wall_of_out_heard((a.vocal_end_ms - m.out_start_ms) as f64).round() as i64;
    if !(300..=800).contains(&beat) || m.in_gain_db <= 0.0 || b.lufs <= -60.0 || a.lufs - b.lufs < 9.0
        || at - m.in_heard_ms() < 24 * beat || first < at || first > at + 8 * beat || last > swap.at_ms
        || m.out_fade_end_ms < at + 4 * beat || m.out_tail.is_some() || m.highs_in.is_some() || m.noise.is_some() || m.high_pass.is_some() {
        return None;
    }
    let hand = m.out_start_ms + m.out_heard_ms(at as f64).round() as i64;
    let old = Levels::outro(a)?.db(hand - 4_000, 4_000 / STEP)?;
    let short = old - (intro + m.in_gain_db + ride.db);
    if short < 6.0 { return None; }
    let mut q = m.clone();
    q.in_gain_db = (a.lufs - b.lufs).min(12.0);
    q.in_fade_end_ms = q.in_fade_end_ms.max(q.in_heard_ms() + 16 * beat);
    q.out_fade_start_ms = (at - 14 * beat).max(last - 2 * beat);
    q.out_fade_end_ms = at + 4 * beat;
    q.low_pass = None;
    let window = Window { start_ms: at - 22 * beat, end_ms: at - 7 * beat };
    let band = |db| Some(BandMove { window, db });
    q.out_eq = Some(DeckEq { low: None, mid: band(-6.0), high: band(-4.0) });
    // Account for the moving trim and the release after the overlap.
    // A single loud entrance or a missing measurement cancels the lift.
    q.fader_ride = None;
    let levels = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let mut db = (ride.db + 0.5 * short).min(RIDE_MOST_DB);
    let until = ride.window.end_ms.min(q.duration_ms + LIFT_RELEASE_MS);
    let back = until - q.duration_ms;
    db = db.min(back as f32 / LIFT_MS_PER_DB);
    {
        let gains = deck_gains(&q);
        for t in (q.in_heard_ms()..until).step_by(STEP as usize) {
            let song = q.in_start_ms + q.in_sample_ms(t as f64).round() as i64;
            if t >= first && levels.db(song, 5)? >= b.lufs - LIFT_FREE_DB { return None; }
            let base = levels.db(song, 1)? + (20.0 * gains((t + STEP) as f64).1.log10()) as f32;
            let held = ((until - t) as f32 / back as f32).min(1.0);
            db = db.min((PRESENT_OVER_DB - LIFT_CREST_DB - base) / held);
        }
    }
    if db < ride.db { return None; }
    q.fader_ride = Some(FaderRide { window: Window { start_ms: q.duration_ms, end_ms: until }, db, ..ride });
    q.takeover_ms = takeover(&q, a, b);
    q.reason += ", quiet figure under the last line";
    Some(q)
}

/// Sparse plucks cannot carry the bottom end on their own. Keep the
/// bass until the last phrase and release the lift into a quiet verse.
fn carry_quiet_verse(m: &mut TransitionPlan, b: &TrackAnalysis, end: i64, beat: i64, intro: f32, drums: f32) -> bool {
    let Some(swap) = m.bass_swap else { return false };
    let at = end - 10 * beat;
    // The decks stay on their original clocks. Only move the
    // crossover where there is no competing low beat.
    if at < swap.at_ms + swap.len_ms || drums > b.lufs - 12.0 { return false; }
    let Some(ride) = quiet_lift(m, b, intro, end) else { return false };
    m.bass_swap = Some(BassSwap { at_ms: at, len_ms: 3 * beat, ..swap });
    m.fader_ride = Some(ride);
    true
}

/// Check the whole release, including the first few lines. A loud
/// chorus or a single sharp attack can use up the headroom.
fn quiet_lift(m: &TransitionPlan, b: &TrackAnalysis, intro: f32, end: i64) -> Option<FaderRide> {
    let ride = m.fader_ride.filter(|r| r.db > 0.0 && !r.outgoing)?;
    let levels = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let verse = b.vocal_start_ms;
    let back = 16_000;
    let through = (m.in_start_ms + m.in_song_ms((end + back) as f64).ceil() as i64).max(verse + back);
    let quiet = (verse..through).step_by(STEP as usize).all(|t| levels.db(t, 5).is_some_and(|db| db < b.lufs - LIFT_FREE_DB));
    if !quiet { return None; }
    let peak = (m.in_start_ms..through).step_by(STEP as usize).filter_map(|t| levels.db(t, 1)).fold(f32::NEG_INFINITY, f32::max);
    let db = (ride.db + b.lufs - intro).min(7.5).min(-LIFT_CREST_DB - peak - m.in_gain_db.max(0.0));
    let window = Window { start_ms: end, end_ms: end + back };
    (db >= ride.db).then_some(FaderRide { window, db, ..ride })
}

/// When a quiet picked figure follows a loud ending, keep the old
/// bass underneath it. Leave a bar of the figure on its own if the
/// last note is still fading where the first word would land.
fn quiet_figure(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, intro: f32, drums: f32, max_change: f64) -> Option<TransitionPlan> {
    use crate::types::{BandMove, Tail};
    let swap = m.bass_swap?;
    let first = b.vocal_start_ms - m.in_start_ms;
    if first < 8_000 || b.lufs <= -60.0 || a.lufs - b.lufs < 8.0 || intro > b.lufs - 4.0 || drums > b.lufs - 12.0
        || m.out_glide.is_some() || m.highs_in.is_some() || m.noise.is_some() || m.high_pass.is_some()
        || !(70.0..=180.0).contains(&b.intro_bpm) || plan::bar_beats(b) != 4 {
        return None;
    }
    let bar = 240_000.0 / b.intro_bpm;
    let beat = (bar / (4.0 * m.tempo_ratio)).round() as i64;
    let line = m.wall_of_in_song(first as f64).round() as i64;
    let last = m.wall_of_out_song((a.vocal_end_ms - m.out_start_ms) as f64).round() as i64;
    let buried = m.in_fade_start_ms > line + beat;
    let fading = last > m.out_fade_start_ms + beat && line.abs_diff(last) < (2 * beat) as u64 && swap.at_ms < last - 8 * beat;
    if !buried && !fading {
        // The last drums can mask a quiet singer even with the
        // fader open. Leave two bars of overlap after the first
        // word. Keep the existing bass exchange on its beat.
        let bars = ((m.in_song_ms(m.out_fade_end_ms as f64) - first as f64) / bar).round() - 2.0;
        let fade = m.in_fade_end_ms - m.in_fade_start_ms;
        if bars < 1.0 || m.in_delay_ms <= 0 || m.in_fade_start_ms != m.in_delay_ms
            || fade <= 0 || fade > 4 * beat + STEP || last > m.out_fade_start_ms { return None; }
        let delay = m.wall_of_in_song(bars * bar).round() as i64;
        if delay + fade > swap.at_ms { return None; }
        let mut q = m.clone();
        if !verse::place_pickup(&mut q, a, b, swap.at_ms, delay, fade, max_change) { return None; }
        let at = q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64).round() as i64;
        q.fader_ride = Some(quiet_lift(&q, b, intro, at + 4 * beat)?);
        q.reason.push_str(", two bars under a quiet first line");
        q.takeover_ms = takeover(&q, a, b);
        return Some(q);
    }

    // When the fader was closed well into the verse, move just enough
    // bars to have the singer come in on the exchange itself.
    let bars = if buried { ((m.in_song_ms(m.in_fade_start_ms as f64) - first as f64) / bar).round().max(1.0) } else { 1.0 };
    let delay = m.wall_of_in_song(bars * bar).round() as i64;
    let mut q = m.clone();
    q.in_delay_ms = delay;
    let hit = if buried { q.wall_of_in_song(first as f64).round() as i64 } else { last };
    if hit < last - beat || hit < 18 * beat || hit + beat > m.out_heard_until_ms() as i64 || delay >= hit - 10 * beat { return None; }
    q.fader_ride = Some(quiet_lift(m, b, intro, hit)?);
    let band = |db| Some(BandMove { window: Window { start_ms: hit - 18 * beat, end_ms: hit - beat }, db });
    q.in_fade_start_ms = if buried { hit - 16 * beat } else { delay };
    q.in_fade_end_ms = if buried { hit - 8 * beat } else { delay + 4 * beat };
    if q.in_fade_start_ms < delay || q.in_fade_end_ms > hit - 4 * beat { return None; }
    q.out_fade_start_ms = hit - if buried { 12 } else { 7 } * beat;
    q.out_fade_end_ms = if buried { hit + beat } else { hit };
    q.out_tail = Some(Tail { end_ms: (m.out_heard_until_ms() as i64).min(q.out_fade_end_ms + 5 * beat), db: -8.0 });
    q.out_eq = Some(DeckEq { low: None, mid: band(-2.0), high: band(-6.0) });
    let end = if buried { hit } else { hit - 2 * beat };
    q.bass_swap = Some(BassSwap { at_ms: end - 4 * beat, len_ms: 4 * beat, ..swap });
    q.low_pass = None;
    if !buried {
        q.reverb = Some(Reverb {
            send: Window { start_ms: hit - 6 * beat, end_ms: hit }, decay_s: 3.8, wet_db: -4.0, low_cut_hz: 370.0,
            freeze_ms: beat.min(600), fill_break: false, phrase_db: None, landing_db: None,
        });
    }
    let beats = plan::warp::Kept::of(a, b);
    let anchor = verse::pickup_anchor(&q, &beats, end, delay)?;
    q.in_delay_ms = verse::NUDGES_MS.into_iter().map(|offset| delay + offset).find(|&start| {
        if start > q.in_fade_start_ms { return false; }
        q.in_delay_ms = start;
        plan::warp::entrance_holds(&q, &beats, anchor)
    })?;
    q.reason.push_str(", a sparse pickup under the last phrase");
    q.takeover_ms = takeover(&q, a, b);
    Some(q)
}

/// A sung opening without drums can wait as a whole. Bring its first line in on the handoff instead of playing
/// straight through the line behind a closed fader. Only move by whole bars and leave a drop or a loop where it was.
pub(in super::super) fn answer(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beats: &plan::warp::Kept) -> Option<TransitionPlan> {
    let swap = m.bass_swap?.at_ms;
    let cue = m.in_start_ms as f64;
    let first = (b.vocal_start_ms - m.in_start_ms) as f64;
    if first < plan::MIN_FADE_MS as f64 || b.vocal_end_ms <= b.vocal_start_ms || m.opening.is_some()
        || m.in_loop.is_some() || m.out_loop.is_some() || m.held_back.is_some() || m.roll.is_some() || m.in_key.is_some()
    {
        return None;
    }
    let mut q = m.clone();
    plan::hold_tempo(&mut q);
    let bar = plan::bar_ms(b);
    let by = ((q.in_song_ms(swap as f64) - first) / bar).round() * bar;
    let delay = q.wall_of_in_song(by).round() as i64;
    if delay < m.in_heard_ms() + LATER_LEAST_MS || delay >= swap || m.bend.is_some_and(|bend| delay > bend.start_ms) {
        return None;
    }
    let end = cue + q.in_song_ms(q.out_fade_end_ms as f64);
    if b.drop_ms > 0 && (cue..end).contains(&(b.drop_ms as f64)) {
        return None;
    }
    // A kick in the last bar can disappear in the average over the whole opening.
    let mut t = cue;
    while t < end {
        if !plan::moves::no_drums(b, t, (t + bar).min(end)) {
            return None;
        }
        t += bar;
    }
    q.in_delay_ms = delay;
    let at = q.wall_of_in_song(first).round() as i64;
    let beat = plan::bar_ms(a) / plan::bar_beats(a) as f64;
    // A passing syllable is no entrance. Where the old beat continues, the new pairing must still hold.
    if at.min(swap) - delay < plan::MIN_FADE_MS || at.abs_diff(swap) > beat.round() as u64
        || sings_after(a, q.out_start_ms as f64 + q.out_heard_ms(at as f64))
        || !(0..3).all(|i| plan::moves::next_leads(&q, b, (at + i * 2 * STEP) as f64))
    {
        return None;
    }
    (q.in_fade_start_ms, q.in_fade_end_ms) = (delay, at.min(swap));
    q.vocal_duck = None;
    if beats.out.last().is_some_and(|x| (x.at_ms - q.out_start_ms) as f64 > q.out_heard_ms(delay as f64)) {
        plan::warp::check(&q, beats, swap as f64).ok()?;
    }
    Some(q)
}
