//! Keep the closing words of a long blend in front of the incoming
//! band. The new singer may already be held back, but the guitar or
//! keys under them still share the middle with the old singer.

use super::{BandMove, DeckEq, Levels, Records, STEP, TrackAnalysis, TransitionKind, TransitionPlan, VOICE, Window, db, ear, step, takeover};
use crate::types::Part;

/// A riff within 4 dB of a sung block can mask it, as in `band_mask`.
const MASKS: f64 = 0.4;

/// Mid and high cuts, the gentlest first. Most guitars only need the
/// middle. A bright one also covers the consonants. The lows belong to
/// the bass exchange and never move.
const CUTS: [(f32, f32); 5] = [(-3.0, 0.0), (-4.5, 0.0), (-6.0, 0.0), (-6.0, -3.0), (-8.0, -4.0)];

/// Powers of one 200 ms block at the leveled outgoing reference.
struct Block {
    voice: f64,
    /// Kept apart: the old band can bury its own singer.
    backing: f64,
    riff: f64,
    level: f64,
    source: i64,
    /// The old deck's middle, as a share of its power before the mix.
    open: f64,
}

fn listen(m: &TransitionPlan, r: &Records, from: i64, until: i64) -> Option<Vec<Block>> {
    let gains = ear::faders(m, r.gain.sqrt());
    let (tail, head) = (r.a.tail.as_ref()?, r.b.head.as_ref()?);
    let old = [0, 1, 2, 3].map(|i| Levels::ending(r.a, tail.part(i)));
    let new = [0, 1, 2, 3].map(|i| Levels::starting(head.part(i)));
    let (mids, highs) = (Levels::starting(&head.mids), Levels::starting(&head.highs));
    let held = m.held_back.filter(|h| h.part == Part::Voice);
    let solo = gains(0.0)[0][1].powi(2).max(1e-12);
    (from..until).step_by(STEP as usize).map(|t| {
        let wall = (t + STEP / 2) as f64;
        let [l, x] = gains(wall).map(|g| g.map(|g| g * g));
        let source = m.out_start_ms + m.out_heard_ms(wall).round() as i64;
        let y = m.in_start_ms + m.in_sample_ms(wall).round() as i64;
        // The stems carry no spectrum of their own. Share the cut by
        // the recorded balance, so a bright riff keeps what a mid cut
        // would leave of it.
        let (mid, high) = (mids.power(y)?, highs.power(y)?);
        let bright = high / (mid + high).max(1e-12);
        let upper = x[1] * (1.0 - bright) + x[2] * bright;
        let voice = old[VOICE].power(source)? * l[1];
        let backing = old[ear::BAND].power(source)? * l[1];
        let riff = new[ear::BAND].power(y)? * upper;
        let singer = if held.is_some_and(|h| (h.from_ms..h.at_ms).contains(&t)) { 0.0 } else { new[VOICE].power(y)? * upper };
        let level = voice + backing + riff + singer + old[ear::DRUMS].power(source)? * l[1] + new[ear::DRUMS].power(y)? * upper
            + 0.6 * (old[ear::BASS].power(source)? * l[0] + new[ear::BASS].power(y)? * x[0]);
        Some(Block { voice, backing, riff, level, source, open: l[1] / solo })
    }).collect()
}

/// When the incoming singer is first heard, in wall time. Bleed from a
/// loud guitar reaches the voice part, so look for more than one hit.
fn answer(m: &TransitionPlan, b: &TrackAnalysis, from: i64, until: i64) -> Option<i64> {
    let voice = Levels::starting(b.head.as_ref()?.part(VOICE));
    let held = m.held_back.filter(|h| h.part == Part::Voice);
    let floor = 10f64.powf(f64::from(b.lufs - 12.0) / 10.0);
    let mut hits = Vec::new();
    for t in (from..until).step_by(STEP as usize) {
        let y = m.in_start_ms + m.in_sample_ms((t + STEP / 2) as f64).round() as i64;
        if held.is_some_and(|h| (h.from_ms..h.at_ms).contains(&t)) || voice.power(y)? <= floor { continue; }
        hits.push(t);
        // Three of five blocks, counted from the first of them.
        if let [.., first, _, last] = hits[..] {
            if last - first < 5 * STEP { return Some(first); }
        }
    }
    let first = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms).max(0) as f64).round() as i64;
    let sings = b.vocal_end_ms > b.vocal_start_ms && b.vocal_start_ms >= m.in_start_ms && held.is_none();
    Some(if sings { first.min(until) } else { until })
}

pub(super) fn protect(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> Option<TransitionPlan> {
    let from = m.in_heard_ms();
    // These either move the same bands or play a clock or sound that
    // the block estimate does not follow.
    if m.kind != TransitionKind::BeatMatched || m.in_eq.is_some() || m.out_eq.is_some() || m.mid_dip.is_some()
        || m.vocal_duck.is_some() || m.in_low_pass.is_some() || m.in_high_pass.is_some() || m.out_unsung_from_ms.is_some()
        || m.in_loop.is_some() || m.out_loop.is_some() || m.roll.is_some() || m.brake.is_some() || m.opening.is_some()
        || m.out_fade_end_ms - from < 12_000 || a.vocal_end_ms <= m.out_start_ms
        || !(60.0..=210.0).contains(&a.outro_bpm) { return None; }
    let records = Records::new(a, b, glide)?;
    let limit = answer(m, b, from, m.out_fade_end_ms)?;
    let before = listen(m, &records, from, limit)?;
    let floor = 10f64.powf(f64::from(a.lufs - 12.0) / 10.0);
    // A voice well below its own band is a backing part or bleed. One
    // already 6 dB into the old fade is meant to be leaving.
    let sung: Vec<_> = before.iter().map(|x| x.source < a.vocal_end_ms + STEP && x.open > 0.25
        && x.voice > floor && x.voice >= 0.25 * x.backing).collect();
    let last = from + (sung.iter().rposition(|&s| s)? as i64 + 1) * STEP;
    let beat = (60_000.0 / a.outro_bpm / m.out_ratio_at(last as f64)).round() as i64;
    // Open over two beats after the word. Finish before the next
    // singer, and before the old deck leaves the new one alone.
    let end_ms = (last + 2 * beat).min(limit);
    let window = Window { start_ms: end_ms - 2 * beat, end_ms };
    // The new riff only matters where it also stands up to the old band.
    let hides = |x: &Block, sung: bool| sung && x.riff >= MASKS * x.voice.max(x.backing);
    let masked = |blocks: &[Block], from: usize| blocks.iter().zip(&sung).skip(from).filter(|(x, s)| hides(x, **s)).count();
    // A drop can cover just the last line of a clear phrase. Judge the
    // closing five seconds alone, then the blend as a whole.
    let closing = ((last - from) / STEP - 25).max(0) as usize;
    let lost = |from: usize, least: usize| {
        let n = masked(&before, from);
        n >= least && 2 * n >= sung.iter().skip(from).filter(|&&s| s).count()
    };
    let since = if lost(closing, 8) { closing } else if lost(0, 20) { 0 } else { return None };
    let buried = masked(&before, since);
    if window.start_ms < from + 4_000 { return None; }
    // Past two bars the new song needs its own middle to carry the drop.
    let swap = m.bass_swap?;
    if window.start_ms > swap.at_ms + swap.len_ms + 8 * beat { return None; }
    let clarity = |blocks: &[Block]| {
        let lost = || blocks.iter().zip(&before).zip(&sung).filter(|((_, x), s)| hides(x, **s)).map(|((x, _), _)| x);
        10.0 * (lost().map(|x| x.voice).sum::<f64>() / lost().map(|x| x.riff + x.backing).sum::<f64>().max(1e-10)).log10()
    };
    let shape = |blocks: &[Block]| {
        let level: Vec<_> = blocks.iter().map(|x| x.level).collect();
        (level.windows(5).map(db).fold(f64::INFINITY, f64::min), step(&level), db(&level))
    };
    let (low, jump, body) = shape(&before);
    let clear = clarity(&before);
    for (mid, high) in CUTS {
        let band = |db: f32| (db < 0.0).then_some(BandMove { window, db });
        let mut next = m.clone();
        next.in_eq = Some(DeckEq { low: None, mid: band(mid), high: band(high) });
        let after = listen(&next, &records, from, limit)?;
        let (hole, change, level) = shape(&after);
        if hole < low - 2.0 || change > jump + 1.0 || level < body - 2.5 { return None; }
        if 2 * masked(&after, since) > buried || clarity(&after) < clear + 1.5 { continue; }
        next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
        next.reason += ", holding the new band under the closing words";
        return Some(next);
    }
    None
}

/// A delayed drop leaves the run-up under the closing words. Hold it
/// back like the band of a long blend. The trial may already ease the
/// old band, so its cut is left out here and restored for the final check.
pub(super) fn hold_run_up(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) {
    let plain = TransitionPlan { out_eq: None, ..m.clone() };
    if let Some(held) = protect(&plain, a, b, glide) {
        m.in_eq = held.in_eq;
        m.takeover_ms = takeover(m, a, b).or(m.takeover_ms);
    }
}

/// The other direction: an instrumental ending can play on over most
/// of the new song's first verse. Once the drop has landed, step its
/// band back as the first word arrives. Both cues, both clocks and the
/// whole ending stay where they are.
pub(super) fn clear_line(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> Option<TransitionPlan> {
    let swap = m.bass_swap?;
    if m.kind != TransitionKind::BeatMatched || m.in_eq.is_some() || m.out_eq.is_some() || m.mid_dip.is_some()
        || m.vocal_duck.is_some() || m.in_low_pass.is_some() || m.in_high_pass.is_some() || m.out_unsung_from_ms.is_some()
        || m.in_loop.is_some() || m.out_loop.is_some() || m.roll.is_some() || m.brake.is_some() || m.opening.is_some()
        || m.held_back.is_some() || m.fader_ride.is_some() || m.out_fade_end_ms - m.in_delay_ms < 18_000
        || !(60.0..=210.0).contains(&a.outro_bpm)
        || b.vocal_start_ms <= m.in_start_ms || b.vocal_end_ms <= b.vocal_start_ms { return None; }
    let line = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).round() as i64;
    let beat = (60_000.0 / a.outro_bpm / m.out_ratio_at(line as f64)).round() as i64;
    let window = Window { start_ms: line - 4 * beat, end_ms: line };
    let old = m.out_start_ms + m.out_heard_ms(window.start_ms as f64).round() as i64;
    if line < swap.at_ms + swap.len_ms || window.start_ms < m.in_fade_end_ms || line + 8_000 > m.out_fade_end_ms
        || a.vocal_end_ms > old || a.vocals.iter().any(|v| v.end_ms > old) { return None; }
    let [closing, masked] = super::masked_ms(m, a, b, glide)?;
    let records = Records::new(a, b, glide)?;
    let before = super::measure(&records, m, line)?;
    // The word timing can miss the old singer. Any voice left in the
    // recording needs both bands to stay where they are.
    if closing > STEP || masked < 4_000 || before.buried < 8 { return None; }
    for (mid, high) in [(-6.0, -3.0), (-9.0, -4.0), (-12.0, -6.0)] {
        let mut next = m.clone();
        let band = |db| Some(BandMove { window, db });
        next.out_eq = Some(DeckEq { low: None, mid: band(mid), high: band(high) });
        let after = super::measure(&records, &next, line)?;
        // The verse has to carry the mix without the riff. A deeper cut
        // only makes a hole or a jump worse.
        if after.level < f64::from(a.lufs) - 3.0 || after.jump > before.jump.max(6.0) { return None; }
        if 2 * super::masked_ms(&next, a, b, glide)?[1] > masked || 4 * after.buried > before.buried { continue; }
        next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
        next.reason += ", stepping the old band back for the new singer";
        return Some(next);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BassSwap, Edge, HeldBack};

    const N: usize = Edge::LEVELS;

    /// The old singer finishes 13 s into a 20 s blend. A new guitar
    /// comes up with the drop at 9 s, while its own singer waits.
    fn blend() -> (TransitionPlan, TrackAnalysis, TrackAnalysis) {
        let edge = || Edge { parts: vec![160; 4 * N], levels: vec![30; N], mids: vec![32; N], highs: vec![72; N], ..Edge::default() };
        let (mut tail, mut head) = (edge(), edge());
        tail.parts[VOICE * N + 150..VOICE * N + 215].fill(32);
        tail.parts[ear::BAND * N..(ear::BAND + 1) * N].fill(40);
        head.parts[ear::BAND * N + 45..(ear::BAND + 1) * N].fill(32);
        for part in [&mut tail.parts, &mut head.parts] { part[..N].fill(32); }
        let song = TrackAnalysis { duration_ms: 60_000, lufs: -12.0, outro_bpm: 120.0, ..Default::default() };
        let a = TrackAnalysis { vocal_start_ms: 1_000, vocal_end_ms: 43_000, tail: Some(tail), ..song.clone() };
        let b = TrackAnalysis { head: Some(head), ..song };
        let mut m = crate::automix::plan::blank(TransitionKind::BeatMatched, 30_000, 0, 20_000, String::new());
        m.in_fade_end_ms = 2_000;
        m.out_fade_start_ms = 16_000;
        m.bass_swap = Some(BassSwap { at_ms: 9_000, len_ms: 500, cut_hz: 180.0 });
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 15_000, db: -60.0 });
        (m, a, b)
    }

    #[test]
    fn use_a_drumless_release_instead_of_stretching_the_last_line_over_a_drop() {
        let (mut m, mut a, mut b) = blend();
        m.tempo_ratio = 1.08;
        b.vocal_start_ms = 5_000;
        b.vocal_end_ms = 42_000;
        let edge = a.tail.as_mut().unwrap();
        edge.bass_percent = vec![10; N];
        b.head.as_mut().unwrap().bass_percent = vec![10; N];
        edge.parts[215..].fill(120);
        edge.levels[220..].fill(44);
        let room = super::super::Room::new(Some(&a), Some(&b), 60_000, 60_000, &crate::types::AutoMixSettings { max_transition_s: 20., ..Default::default() });
        let trial = |a: &TrackAnalysis, b: &TrackAnalysis| super::super::release(&m, a, b, room, false);
        let next = trial(&a, &b).expect("a clear ringing chord under the pickup");
        assert_eq!((next.out_start_ms, next.in_start_ms, next.tempo_ratio), (43_000, 0, 1.0));
        assert!(next.held_back.is_none() && next.in_fade_end_ms < b.vocal_start_ms);
        let mut drums = a.clone();
        drums.tail.as_mut().unwrap().parts[225..235].fill(28);
        assert!(trial(&drums, &b).is_none());
        let mut quiet = b.clone();
        let silence = quiet.head.as_mut().unwrap();
        silence.levels.fill(160);
        silence.mids.fill(160);
        silence.highs.fill(160);
        assert!(trial(&a, &quiet).is_none());
        b.vocal_start_ms = 500;
        assert!(trial(&a, &b).is_none());
    }

    #[test]
    fn a_new_guitar_steps_back_until_the_last_word_even_when_its_singer_waits() {
        let (m, a, mut b) = blend();
        let next = protect(&m, &a, &b, true).expect("four seconds of the last line are buried");
        let eq = next.in_eq.unwrap();
        let mid = eq.mid.unwrap();
        assert_eq!(mid.window, Window { start_ms: 13_000, end_ms: 14_000 });
        assert!(mid.db <= -4.0 && eq.low.is_none() && eq.high.is_none(), "a dark riff only gives up its middle");
        // Everything but the new equalizer stays where it was.
        let kept = TransitionPlan { in_eq: None, takeover_ms: m.takeover_ms, reason: m.reason.clone(), ..next };
        assert_eq!(kept, m);

        // Cutting the middle alone leaves the edge of a bright guitar.
        b.head.as_mut().unwrap().highs.fill(32);
        let eq = protect(&m, &a, &b, true).unwrap().in_eq.unwrap();
        assert!(eq.high.unwrap().db < 0.0 && eq.high.unwrap().db > eq.mid.unwrap().db && eq.low.is_none());
        assert_eq!(eq.high.unwrap().window, eq.mid.unwrap().window);
    }

    #[test]
    fn the_new_band_opens_before_its_own_singer() {
        let (mut m, a, mut b) = blend();
        m.held_back.as_mut().unwrap().at_ms = 13_400;
        assert_eq!(protect(&m, &a, &b, true).unwrap().in_eq.unwrap().mid.unwrap().window.end_ms, 14_000, "the held singer has not begun");
        b.head.as_mut().unwrap().parts[VOICE * N + 67..].fill(32);
        assert_eq!(protect(&m, &a, &b, true).unwrap().in_eq.unwrap().mid.unwrap().window.end_ms, 13_400);
        m.held_back = None;
        b.head.as_mut().unwrap().parts[VOICE * N + 20..VOICE * N + 67].fill(32);
        assert!(protect(&m, &a, &b, true).is_none(), "two singers are another problem");
    }

    #[test]
    fn a_clear_or_doubtful_line_keeps_the_original_mix() {
        let (m, a, b) = blend();
        let refuses = |change: &dyn Fn(&mut TransitionPlan, &mut TrackAnalysis, &mut TrackAnalysis), why: &str| {
            let (mut m, mut a, mut b) = (m.clone(), a.clone(), b.clone());
            change(&mut m, &mut a, &mut b);
            assert!(protect(&m, &a, &b, true).is_none(), "{why}");
        };
        let fill = |s: &mut Option<Edge>, part: usize, at: std::ops::Range<usize>, level: u8| {
            s.as_mut().unwrap().parts[part * N + at.start..part * N + at.end].fill(level);
        };
        refuses(&|_, _, b| fill(&mut b.head, ear::BAND, 0..N, 44), "the riff is already under the voice");
        refuses(&|_, _, b| fill(&mut b.head, ear::BAND, 51..N, 160), "a short accent can answer the singer");
        refuses(&|_, a, _| fill(&mut a.tail, VOICE, 0..N, 60), "bleed is not a singer");
        refuses(&|_, a, _| fill(&mut a.tail, ear::BAND, 0..N, 22), "the old band covers its own singer");
        refuses(&|_, a, _| a.vocal_end_ms = 0, "no known last word");
        refuses(&|m, _, _| (m.out_fade_start_ms, m.out_fade_end_ms) = (4_000, 13_000), "the old singer is fading out");
        refuses(&|m, _, _| m.bass_swap.as_mut().unwrap().at_ms = 6_000, "too long after the drop");
        refuses(&|m, _, _| m.in_eq = Some(DeckEq::default()), "the band already moves");
        refuses(&|m, _, _| m.kind = TransitionKind::ReverbWash, "not locked");
        refuses(&|_, _, b| b.head.as_mut().unwrap().mids.clear(), "missing levels");
        refuses(&|_, a, _| a.tail = None, "missing parts");
    }

    /// The old singer is done. Their band plays on over a verse that
    /// starts just after the drop.
    fn verse() -> (TransitionPlan, TrackAnalysis, TrackAnalysis) {
        let (mut m, mut a, mut b) = blend();
        m.held_back = None;
        a.vocal_end_ms = 25_000;
        let tail = a.tail.as_mut().unwrap();
        tail.parts[VOICE * N..].fill(160);
        tail.parts[ear::BAND * N..(ear::BAND + 1) * N].fill(24);
        (tail.levels, tail.mids, tail.bass_percent) = (vec![22; N], vec![22; N], vec![10; N]);
        (b.vocal_start_ms, b.vocal_end_ms) = (10_500, 50_000);
        let head = b.head.as_mut().unwrap();
        head.parts[ear::BAND * N..(ear::BAND + 1) * N].fill(44);
        head.parts[VOICE * N + 52..].fill(28);
        (head.levels, head.mids, head.bass_percent) = (vec![28; N], vec![30; N], vec![10; N]);
        (m, a, b)
    }

    #[test]
    fn the_old_riff_steps_back_as_the_new_verse_starts() {
        let (m, a, b) = verse();
        let next = clear_line(&m, &a, &b, true).expect("the riff covers the opening lines");
        let eq = next.out_eq.unwrap();
        assert_eq!(eq.mid.unwrap().window, Window { start_ms: 8_500, end_ms: 10_500 });
        assert!(eq.low.is_none() && eq.high.unwrap().db > eq.mid.unwrap().db);
        let masked = |m: &TransitionPlan| super::super::masked_ms(m, &a, &b, true).unwrap()[1];
        assert!(2 * masked(&next) <= masked(&m));
        // Neither the cues, the clocks nor the ending move.
        let kept = TransitionPlan { out_eq: None, takeover_ms: m.takeover_ms, reason: m.reason.clone(), ..next };
        assert_eq!(kept, m);
    }

    #[test]
    fn a_riff_that_may_belong_there_is_left_alone() {
        let (m, a, b) = verse();
        assert!(clear_line(&m, &a, &b, true).is_some());
        let refuses = |change: &dyn Fn(&mut TransitionPlan, &mut TrackAnalysis, &mut TrackAnalysis), why: &str| {
            let (mut m, mut a, mut b) = (m.clone(), a.clone(), b.clone());
            change(&mut m, &mut a, &mut b);
            assert!(clear_line(&m, &a, &b, true).is_none(), "{why}");
        };
        refuses(&|_, a, _| a.vocal_end_ms = 41_000, "the old singer is not done");
        refuses(&|_, a, _| a.tail.as_mut().unwrap().parts[VOICE * N..].fill(28), "an unmarked old singer");
        refuses(&|_, a, _| a.tail.as_mut().unwrap().parts[ear::BAND * N..(ear::BAND + 1) * N].fill(44), "a quiet riff");
        refuses(&|_, _, b| b.vocal_start_ms = 6_000, "the line comes before the drop");
        refuses(&|m, _, _| (m.out_fade_start_ms, m.out_fade_end_ms) = (14_000, 18_000), "the riff is about to leave");
        refuses(&|m, _, _| m.out_eq = Some(DeckEq::default()), "the band already moves");
        refuses(&|_, a, _| a.tail = None, "missing parts");
        refuses(&|_, _, b| {
            let head = b.head.as_mut().unwrap();
            head.levels.fill(80);
            head.mids.fill(80);
        }, "the verse cannot carry the mix");
    }
}
