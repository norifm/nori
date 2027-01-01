//! Place an echo between the last whole word or hit and the answer.

use super::*;

const STEP: i64 = Edge::LEVEL_MS;
/// The first whole word after the repeats is this far above them, dB.
const CLEAR_DB: f64 = 12.0;
/// Further down than this the echo might as well stop. Leave cleanly instead.
const DEEPEST_DUCK_DB: f32 = -24.0;
/// A beat this far under the one before it is that one ringing out, dB.
const RINGS_DB: f64 = 6.0;

/// Whether the recordings themselves back the echo. Older rows have no levels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Evidence { Measured, Missing }

/// One measured part of a song, relative to how loud the song is.
struct Heard<'a> {
    levels: bridge::Levels<'a>,
    /// Where its first block starts. The closing minute counts back from the song's end, so rarely on a whole block.
    first: i64,
    lufs: f64,
}

impl<'a> Heard<'a> {
    fn ending(a: &TrackAnalysis, data: &'a [u8]) -> Self {
        Self { levels: bridge::Levels::ending(a, data), first: (a.duration_ms - data.len() as i64 * STEP).max(0), lufs: a.lufs.into() }
    }

    fn block(&self, ms: i64) -> i64 {
        ms - (ms - self.first).rem_euclid(STEP)
    }

    fn power(&self, ms: i64) -> Option<f64> {
        self.levels.power(ms).map(|p| p * 10f64.powf(-0.1 * self.lufs))
    }

    /// The loudest moment, dB. None if any of it was not measured.
    fn peak(&self, from: i64, to: i64) -> Option<f64> {
        let mut top = 0f64;
        for t in (from..to).step_by(STEP as usize) { top = top.max(self.power(t)?); }
        Some(10.0 * top.max(1e-12).log10())
    }

    fn sings(&self, ms: i64) -> bool {
        self.power(ms).is_some_and(|p| 10.0 * p.log10() >= -f64::from(LEAD_UNDER_DB))
    }
}

/// Where the last whole word or hit of the beat before `exit` starts. None for a rest, a chord dying away, and a line
/// that begins before the beat or runs on past it: repeated, half a word is a stutter.
fn call(tail: &Heard, voice: &Heard, from: i64, exit: i64) -> Option<i64> {
    let loudest = tail.peak(from, exit)?;
    if loudest < f64::from(EFFECT_SOURCE_DB) || tail.peak(2 * from - exit, from).is_some_and(|before| loudest < before - RINGS_DB)
        || voice.sings(exit + STEP / 2) { return None; }
    let Some(mut start) = (1..=(exit - from + STEP - 1) / STEP).map(|n| exit + STEP / 2 - n * STEP).find(|&t| voice.sings(t)) else { return Some(from) };
    while start >= from - STEP && voice.sings(start - STEP) { start -= STEP; }
    // The blocks are too coarse to time an attack inside the first one. A word on the beat still counts as whole.
    let start = voice.block(start);
    (start + STEP > from).then_some(start.max(from))
}

/// The first thing of the next song that needs the room to itself, song ms: a word, marked or only heard, or a pickup
/// with no drums behind it.
fn exposed(b: &TrackAnalysis, head: &Heard, cue: i64) -> Option<i64> {
    let marked = (b.vocal_end_ms > cue).then_some(b.vocal_start_ms);
    let sung = lead_from(b, cue).map(|t| t - STEP / 2);
    let beat = ((bar_ms(b) / bar_beats(b) as f64) as i64).max(2 * STEP);
    let bare = no_drums(b, cue as f64, (cue + beat) as f64) && head.peak(cue, cue + beat).is_some_and(|db| db >= f64::from(EFFECT_SOURCE_DB));
    [marked, sung, bare.then_some(cue)].into_iter().flatten().min().map(|t| t.max(cue))
}

/// Send only the last whole word or hit, leave its first repeat alone, and have the later ones down by the time the next
/// song's first word plays. None when the recordings show nothing to repeat or no room to repeat it in.
pub(super) fn place(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beat: f64, s: &AutoMixSettings) -> Option<Evidence> {
    // A quiet head is started early once the move is chosen.
    let mut played = m.clone();
    pre_roll(&mut played, b);
    let (evidence, echo) = fit(&played, m.echo?, a, b, beat, s)?;
    m.echo = Some(echo);
    Some(evidence)
}

/// The same for an echo-out laid out in full. It may have moved whole bars since, onto another beat of the song, and its
/// faders may have been touched. False where it has nothing to repeat now, or no room.
pub(in crate::automix::plan) fn still_fits(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) -> bool {
    let (Some(mut echo), Some((beat, _))) = (m.echo, beat_of(a)) else { return true };
    // Its times are rounded to whole milliseconds.
    let exit = m.out_start_ms as f64 + m.out_heard_ms(m.out_fade_start_ms as f64);
    if sings_after(a, exit + 2.0) { return false; }
    echo.duck = Some(resting_duck(m, b, beat, bar_beats(a) as f64 * beat));
    match fit(m, echo, a, b, beat, s) {
        None => return false,
        Some((Evidence::Missing, _)) => {}
        Some((Evidence::Measured, echo)) => m.echo = Some(echo),
    }
    true
}

/// The repeats against the next song over the first beat of its `word`, as the faders have both and before any duck, dB.
fn stands_over(m: &TransitionPlan, echo: &Echo, tail: &Heard, head: &Heard, word: i64, beat: i64) -> Option<f64> {
    let send = echo.send?;
    let gains = fader_gains(m, 0.0, 0.0);
    let (mut inc, mut wet) = (0.0, 0.0);
    for t in (word + STEP / 2..word + beat.max(2 * STEP)).step_by(STEP as usize) {
        let y = m.in_start_ms + m.in_sample_ms(t as f64).round() as i64;
        inc += head.power(y)? * gains(t as f64).1.powi(2);
        for k in 1.. {
            let sent = t - k * echo.delay_ms.max(1);
            if sent < send.start_ms { break; }
            if sent >= send.end_ms { continue; }
            let db = f64::from(echo.wet_db) + 20.0 * (k - 1) as f64 * f64::from(echo.feedback).log10();
            let x = m.out_start_ms + m.out_heard_ms(sent as f64).round() as i64;
            wet += tail.power(x)? * gains(sent as f64).0.powi(2) * 10f64.powf(0.1 * db);
        }
    }
    Some(10.0 * (wet.max(1e-12) / inc.max(1e-12)).log10())
}

fn measured(x: &TrackAnalysis) -> bool { x.lufs.is_finite() && x.lufs > -60.0 }

/// Any other echo, once it is laid out: its repeats step back for the first word of the next song, as an echo-out's do.
/// False where that word comes under the first of them, or is too quiet to be cleared. Songs without levels keep theirs.
pub(in crate::automix::plan) fn make_room(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let (Some(mut echo), Some(edge), Some(opening)) = (m.echo, &a.tail, &b.head) else { return true };
    let Some(send) = echo.send.filter(|_| echo.duck.is_none() && measured(a) && measured(b)) else { return true };
    let marked = (b.vocal_end_ms > m.in_start_ms).then_some(b.vocal_start_ms);
    let heard = lead_from(b, m.in_start_ms).map(|t| t - STEP / 2);
    let Some(word) = [marked, heard].into_iter().flatten().min() else { return true };
    let word = m.wall_of_in_song((word.max(m.in_start_ms) - m.in_start_ms) as f64).round() as i64;
    if word >= m.duration_ms { return true; }
    let tail = Heard::ending(a, &edge.levels);
    let head = Heard { levels: bridge::Levels::starting(&opening.levels), first: 0, lufs: b.lufs.into() };
    let Some(over) = stands_over(m, &echo, &tail, &head, word, echo.delay_ms) else { return true };
    let db = -(over + f64::from(a.lufs - b.lufs - m.in_gain_db).max(0.0) + CLEAR_DB) as f32;
    if db >= 0.0 { return true; }
    let answered = send.end_ms + echo.delay_ms;
    if word < answered + DECLICK_MS as i64 || db < DEEPEST_DUCK_DB { return false; }
    let len_ms = (echo.delay_ms / 2).min(word - answered);
    echo.duck = Some(Duck { at_ms: word - len_ms, len_ms, db });
    m.echo = Some(echo);
    true
}

/// `send` cut to what can be repeated of the old song: a word that starts and ends in it, or what is played after one
/// that was already on. None for part of a line. As it is where nobody has listened for the singer.
pub(super) fn whole(m: &TransitionPlan, a: &TrackAnalysis, send: Window) -> Option<Window> {
    let Some(edge) = a.tail.as_ref().filter(|x| !x.parts.is_empty() && measured(a)) else { return Some(send) };
    let voice = Heard::ending(a, edge.part(ear::VOICE));
    let source = |t: i64| m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
    let (from, to) = (source(send.start_ms), source(send.end_ms));
    let blocks = || (voice.block(from)..to).step_by(STEP as usize);
    if !blocks().any(|t| voice.sings(t)) { return Some(send); }
    let on = voice.sings(from) && voice.sings(from - STEP);
    let start = if on { blocks().find(|&t| !voice.sings(t))? } else { blocks().find(|&t| voice.sings(t))?.max(from) };
    // Still on as the send closes, or back again after the first word.
    if voice.sings(to - 1) && voice.sings(to - 1 + STEP) || on && (start..to).step_by(STEP as usize).any(|t| voice.sings(t))
        || to - start < (to - from) / 3 { return None; }
    Some(Window { start_ms: m.wall_of_out_heard((start - m.out_start_ms) as f64).round() as i64, ..send })
}

fn fit(m: &TransitionPlan, mut echo: Echo, a: &TrackAnalysis, b: &TrackAnalysis, beat: f64, s: &AutoMixSettings) -> Option<(Evidence, Echo)> {
    let (Some(edge), Some(opening)) = (&a.tail, &b.head) else { return Some((Evidence::Missing, echo)) };
    if edge.levels.is_empty() || opening.levels.is_empty() || !measured(a) || !measured(b) { return Some((Evidence::Missing, echo)); }
    let tail = Heard::ending(a, &edge.levels);
    let voice = Heard::ending(a, edge.part(ear::VOICE));
    let head = Heard { levels: bridge::Levels::starting(&opening.levels), first: 0, lufs: b.lufs.into() };
    let source = |t: i64| m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
    let from = source(0);
    // Nobody has listened for the singer: a marked line may be cut anywhere.
    if edge.parts.is_empty() && sings_after(a, from as f64) { return None; }
    let call = call(&tail, &voice, from, source(m.out_fade_start_ms))?;
    let gains = fader_gains(m, 0.0, 0.0);
    // A next word in the fall is cut off by the fader, and what is left of it sings against the repeats.
    let falling = (m.out_fade_start_ms + STEP / 2..m.out_fade_end_ms).step_by(STEP as usize).take_while(|&t| gains(t as f64).0 >= 0.5);
    if falling.map(source).any(|t| voice.sings(t) && voice.sings(t + STEP)) { return None; }
    // The next downbeat belongs to the next song, so the send closes on it.
    let send = Window { start_ms: m.wall_of_out_heard((call - m.out_start_ms) as f64).round() as i64, end_ms: m.out_fade_start_ms };
    echo.send = Some(send);
    let word = exposed(b, &head, m.in_start_ms).map(|t| m.wall_of_in_song((t - m.in_start_ms) as f64).round() as i64);
    if let Some(word) = word.filter(|&t| t < m.duration_ms) {
        let answered = send.end_ms + echo.delay_ms;
        if word < answered + DECLICK_MS as i64 { return None; }
        let mut duck = echo.duck?;
        duck.at_ms = duck.at_ms.min(word - duck.len_ms).max(answered);
        duck.len_ms = duck.len_ms.min(word - duck.at_ms).max(DECLICK_MS as i64);
        let short = if s.match_loudness { f64::from(a.lufs - b.lufs - m.in_gain_db).max(0.0) } else { 0.0 };
        let over = stands_over(m, &echo, &tail, &head, word, beat.round() as i64)? + short + CLEAR_DB;
        duck.db = duck.db.min(-over as f32);
        if duck.db < DEEPEST_DUCK_DB { return None; }
        echo.duck = Some(duck);
    }
    Some((Evidence::Measured, echo))
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: usize = Edge::LEVELS;
    /// The old song leaves on this downbeat. Its beat is half a second.
    const EXIT: i64 = 236_000;

    fn song(bpm: f64) -> TrackAnalysis {
        let bar = 240_000.0 / bpm;
        let bars = |from: f64| (0..32).map(|i| BarProfile { start_ms: (from + f64::from(i) * bar).round() as i64, pulse: 1.0, ..Default::default() }).collect();
        let mut parts = vec![24; 4 * N];
        parts[ear::VOICE * N..].fill(160);
        let edge = Edge { levels: vec![22; N], parts, ..Edge::default() };
        TrackAnalysis {
            duration_ms: 240_000, bpm, bpm_confidence: 0.9, stability: 0.9, downbeat_confidence: 0.8, beats_per_bar: 4, lufs: -11.0,
            silence_end_ms: EXIT, mixramp_end_ms: EXIT, intro_bars: bars(0.0), outro_bars: bars(EXIT as f64 - 32.0 * bar),
            head: Some(edge.clone()), tail: Some(edge), ..Default::default()
        }
    }

    fn pair() -> (TrackAnalysis, TrackAnalysis) {
        let mut b = song(170.0);
        sing(&mut b, 4_000, 20_000);
        (song(120.0), b)
    }

    fn sing(b: &mut TrackAnalysis, from: i64, to: i64) {
        (b.vocal_start_ms, b.vocal_end_ms) = (from, to);
        voice(b.head.as_mut().unwrap(), from, to, 24);
    }

    fn voice(edge: &mut Edge, from: i64, to: i64, level: u8) {
        edge.parts[ear::VOICE * N..][(from / 200) as usize..(to / 200) as usize].fill(level);
    }

    fn at(ms: i64) -> i64 { ms - 180_000 }

    fn settings() -> AutoMixSettings {
        AutoMixSettings { style: MixStyle::Dj, beat_match: false, max_transition_s: 16.0, ..Default::default() }
    }

    fn echo(a: &TrackAnalysis, b: &TrackAnalysis) -> Option<Move> {
        let s = settings();
        echo_out(&Pair { a, b: Some(b), room: Room::new(Some(a), Some(b), a.duration_ms, b.duration_ms, &s), s: &s, why_not: "" })
    }

    fn send(m: &TransitionPlan) -> (i64, i64) {
        let w = m.echo.unwrap().send.unwrap();
        (m.out_start_ms + w.start_ms, m.out_start_ms + w.end_ms)
    }

    #[test]
    fn only_the_last_hit_is_repeated_not_the_next_bar() {
        let (a, b) = pair();
        let m = echo(&a, &b).unwrap().plan;
        assert_eq!(send(&m), (EXIT - 500, EXIT));
        let e = m.echo.unwrap();
        assert!(e.send.unwrap().end_ms + e.delay_ms <= m.in_delay_ms + b.vocal_start_ms);
    }

    #[test]
    fn a_rest_or_a_dying_ring_is_not_an_echo_source() {
        let (mut a, b) = pair();
        a.tail.as_mut().unwrap().levels[(at(EXIT) / 200 - 3) as usize..].fill(200);
        assert!(echo(&a, &b).is_none(), "a rest before the downbeat");
        a.tail.as_mut().unwrap().levels[(at(EXIT) / 200 - 3) as usize..].fill(40);
        assert!(echo(&a, &b).is_none(), "a chord on its way out");
    }

    #[test]
    fn a_closing_word_is_sent_whole_or_not_at_all() {
        let (mut a, b) = pair();
        (a.vocal_start_ms, a.vocal_end_ms) = (20_000, EXIT);
        let tail = a.tail.as_mut().unwrap();
        voice(tail, at(EXIT - 4_000), at(EXIT - 800), 24);
        voice(tail, at(EXIT - 400), at(EXIT), 24);
        assert_eq!(send(&echo(&a, &b).unwrap().plan), (EXIT - 400, EXIT));
        // The blocks count back from the end of a song of any length.
        let odd = TrackAnalysis { duration_ms: a.duration_ms + 100, ..a.clone() };
        assert_eq!(send(&echo(&odd, &b).unwrap().plan), (EXIT - 300, EXIT));
        let mut held = a.clone();
        voice(held.tail.as_mut().unwrap(), at(EXIT - 800), at(EXIT - 400), 24);
        assert!(echo(&held, &b).is_none(), "the send opens inside a line");
        voice(a.tail.as_mut().unwrap(), at(EXIT), at(EXIT + 400), 24);
        assert!(echo(&a, &b).is_none(), "the word is not over");
    }

    #[test]
    fn a_filter_out_does_not_fall_over_a_line_the_marks_cut_short() {
        let (mut a, b) = pair();
        // The marks stop on the exit, as they do where a recorded fade starts. The fader is half way down 1.3 s before it.
        (a.vocal_start_ms, a.vocal_end_ms) = (20_000, EXIT);
        let filtered = |a: &TrackAnalysis| {
            let s = settings();
            filter_out(&Pair { a, b: Some(&b), room: Room::new(Some(a), Some(&b), a.duration_ms, b.duration_ms, &s), s: &s, why_not: "" })
        };
        let sung = |from: i64, to: i64| {
            let mut a = a.clone();
            voice(a.tail.as_mut().unwrap(), at(from), at(to), 24);
            a
        };
        let line = sung(EXIT - 5_000, EXIT + 2_000);
        assert!(filtered(&line).is_none(), "a line under the fall");
        let p = crate::automix::plan::plan(Some(&line), Some(&b), 240_000, 240_000, &settings());
        assert!(!matches!(p.kind, TransitionKind::FilterOut | TransitionKind::EchoOut), "{}", p.reason);
        // Over before the fader is down, or only the last word: filtered away as before.
        let m = filtered(&sung(EXIT - 8_000, EXIT - 1_400)).unwrap().plan;
        assert_eq!(m.out_start_ms + m.out_fade_end_ms, EXIT);
        assert!(filtered(&sung(EXIT - 600, EXIT)).is_some());
        // Nobody has listened for the singer: the marks are all there is.
        let mut marked = line.clone();
        marked.tail.as_mut().unwrap().parts.clear();
        assert!(filtered(&marked).is_some());
    }

    #[test]
    fn a_rise_lets_go_once_a_line_the_marks_missed_is_over() {
        // The marks end long before the song does, the singer does not. A bar is two seconds.
        let (mut a, mut b) = pair();
        (a.silence_end_ms, a.mixramp_end_ms) = (240_000, 232_000);
        (a.vocal_start_ms, a.vocal_end_ms) = (20_000, 200_000);
        a.outro_bars = (0..32).map(|i| BarProfile { start_ms: 176_000 + i * 2_000, pulse: 1.0, ..Default::default() }).collect();
        sing(&mut b, 40_000, 60_000);
        let s = settings();
        let rises = |a: &TrackAnalysis, b: &TrackAnalysis| rise(&Pair { a, b: Some(b), room: Room::new(Some(a), Some(b), a.duration_ms, b.duration_ms, &s), s: &s, why_not: "" }).unwrap().plan;
        let first = rises(&a, &b);
        let exit = first.out_start_ms + first.out_fade_start_ms;
        let sung = |to: i64| {
            let mut a = a.clone();
            voice(a.tail.as_mut().unwrap(), at(exit - 3_000), at(to), 24);
            a
        };
        assert_eq!(rises(&sung(exit + 1_000), &b), first, "only the end of a word");
        for bars in 1..=2 {
            let later = rises(&sung(exit + 2_000 * bars), &b);
            assert!(later.reason.ends_with("once the line is over"), "{}", later.reason);
            // The same mix, whole bars later.
            assert_eq!(later.out_start_ms - first.out_start_ms, 2_000 * bars);
            assert_eq!(TransitionPlan { out_start_ms: first.out_start_ms, reason: first.reason.clone(), ..later }, first);
        }
        assert_eq!(rises(&sung(240_000), &b), first, "a line to the end of the song leaves no later exit");
        // The old song is gone behind the line and the new one rests there: later is a hole.
        let line = sung(exit + 2_000);
        let (mut gone, mut rests) = (line.clone(), b.clone());
        gone.tail.as_mut().unwrap().levels[at(exit + 1_600) as usize / 200..].fill(110);
        rests.head.as_mut().unwrap().levels[first.out_fade_start_ms as usize / 200..].fill(70);
        rests.head.as_mut().unwrap().levels[first.out_fade_start_ms as usize / 200 + 20..].fill(22);
        assert_eq!(rises(&gone, &rests).out_start_ms, first.out_start_ms, "a cut is not traded for a hole");
        // Timed words say where the line ends, and marks alone say nothing else.
        let mut timed = line.clone();
        timed.vocals.push(crate::types::VocalSpan { start_ms: 190_000, end_ms: 200_000 });
        assert_eq!(rises(&timed, &b).out_start_ms, first.out_start_ms);
        let mut marked = line;
        marked.tail.as_mut().unwrap().parts.clear();
        assert_eq!(rises(&marked, &b).out_start_ms, first.out_start_ms);
    }

    #[test]
    fn a_first_word_waits_out_the_loud_repeat() {
        let (a, mut b) = pair();
        for first in [0, 400] {
            sing(&mut b, first, 20_000);
            assert!(echo(&a, &b).is_none(), "a word {first} ms in is under the first repeat");
        }
        let (a, mut b) = pair();
        sing(&mut b, 600, 20_000);
        let e = echo(&a, &b).unwrap().plan.echo.unwrap();
        assert!(e.duck.unwrap().at_ms >= e.send.unwrap().end_ms + e.delay_ms, "one whole answer");
        // The marker can miss a wordless call.
        b.vocal_start_ms = 9_000;
        voice(b.head.as_mut().unwrap(), 0, 600, 24);
        assert!(echo(&a, &b).is_none(), "a call before the first marked word");
        let (a, mut b) = pair();
        b.head.as_mut().unwrap().parts[..5].fill(160);
        assert!(echo(&a, &b).is_none(), "a pickup without drums is exposed");
    }

    #[test]
    fn the_repeats_step_back_before_the_word_on_the_clock_it_plays_on() {
        let (a, mut b) = pair();
        sing(&mut b, 1_600, 20_000);
        // Its quiet head starts under the last beat instead of on the downbeat.
        b.mixramp_start_ms = 1_500;
        let mut m = echo(&a, &b).unwrap().plan;
        pre_roll(&mut m, &b);
        assert_eq!(m.in_delay_ms, 0);
        let duck = m.echo.unwrap().duck.unwrap();
        assert_eq!(duck.at_ms + duck.len_ms, 1_600);
        // A murmured line needs them further down, a buried one is left alone.
        let (a, mut b) = pair();
        sing(&mut b, 800, 20_000);
        b.head.as_mut().unwrap().levels.fill(50);
        assert!(echo(&a, &b).unwrap().plan.echo.unwrap().duck.unwrap().db < ECHO_DUCK_DB);
        b.head.as_mut().unwrap().levels.fill(80);
        assert!(echo(&a, &b).is_none());
    }

    #[test]
    fn the_planner_echoes_a_clear_hit_and_leaves_an_early_word_alone() {
        let (a, mut b) = pair();
        let s = AutoMixSettings { filter_effects: false, ..settings() };
        let play = |b: &TrackAnalysis| crate::automix::plan::plan(Some(&a), Some(b), 240_000, 240_000, &s);
        let p = play(&b);
        assert_eq!(p.kind, TransitionKind::EchoOut, "{}", p.reason);
        assert_eq!(send(&p), (EXIT - 500, EXIT));
        sing(&mut b, 0, 20_000);
        let p = play(&b);
        assert!(p.echo.is_none(), "{}", p.reason);
    }

    /// What the mixer makes of the plan: one whole answer before the word, none of the new bar.
    #[test]
    fn the_rendered_repeats_are_down_by_the_word() {
        let (a, mut b) = pair();
        sing(&mut b, 600, 20_000);
        let m = echo(&a, &b).unwrap().plan;
        let word = m.in_delay_ms + b.vocal_start_ms - m.in_start_ms;
        let render = |from: i64, to: i64| {
            let mut out: Vec<f32> = (0..m.duration_ms * 48).map(|i| if (from * 48..to * 48).contains(&i) { (i as f32 * 0.13).sin() * 0.5 } else { 0.0 }).collect();
            let silence = vec![0f32; out.len()];
            let mut mixer = crate::automix::mixer::Mixer::new(48_000, 1);
            mixer.configure(&m);
            mixer.process(&mut out, &silence);
            move |from: i64, to: i64| {
                let x = &out[from as usize * 48..to as usize * 48];
                10.0 * (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64).max(1e-12).log10()
            }
        };
        let hit = render(0, m.in_delay_ms);
        let dry = hit(50, 200);
        assert!(hit(m.in_delay_ms + 50, m.in_delay_ms + 450) > dry - 9.0, "the answer is heard");
        assert!(hit(word, word + 500) < dry - CLEAR_DB, "the word is clear");
        let next = render(m.in_delay_ms, m.in_delay_ms + 500);
        assert!(next(m.out_fade_end_ms + 20, m.duration_ms) < -80.0, "the new bar is not repeated");
    }

    /// Rows from before levels were stored say nothing about the hit.
    #[test]
    fn unmeasured_songs_echo_only_for_want_of_a_clean_exit() {
        let (mut a, mut b) = pair();
        (a.head, a.tail, b.head, b.tail) = (None, None, None, None);
        let unheard = echo(&a, &b).unwrap().worth;
        assert!(unheard < FILTER_OUT_WORTH && unheard > FADE_WORTH);
        (a.vocal_start_ms, a.vocal_end_ms) = (300, EXIT - 5_000);
        (b.vocal_start_ms, b.vocal_end_ms) = (300, 20_000);
        let play = |filter_effects| crate::automix::plan::plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { filter_effects, ..settings() });
        assert_eq!(play(false).kind, TransitionKind::EchoOut, "two singers and no filter to thin one");
        assert!(play(true).echo.is_none(), "{}", play(true).reason);
    }

    /// Two bars sooner than [`EXIT`], where the planner leaves a song whose last hits sink.
    const EARLY: i64 = EXIT - 4_000;

    /// An ending over the song's own level sinks for its last bar.
    fn sinking() -> (TrackAnalysis, TrackAnalysis) {
        let (mut a, b) = pair();
        a.lufs = -18.0;
        let tail = a.tail.as_mut().unwrap();
        tail.levels.fill(16);
        tail.levels[(at(EXIT - 2_000) / 200) as usize..].fill(44);
        (a, b)
    }

    fn leveled(filter_effects: bool) -> AutoMixSettings { AutoMixSettings { filter_effects, match_loudness: true, ..settings() } }

    fn exit(m: &TransitionPlan) -> i64 { m.out_start_ms + m.out_fade_start_ms }

    /// Played by a row nobody has listened to for a singer, whose marks are all there is.
    fn marked(a: &TrackAnalysis, b: &TrackAnalysis) -> TransitionPlan {
        let mut a = a.clone();
        a.tail.as_mut().unwrap().parts.clear();
        crate::automix::plan::plan(Some(&a), Some(b), 240_000, 240_000, &leveled(false))
    }

    /// The echo as it is played once it leaves at [`EARLY`]; None where it no longer fits.
    fn sooner(a: &TrackAnalysis, b: &TrackAnalysis) -> Option<TransitionPlan> {
        let s = leveled(false);
        let room = Room::new(Some(a), Some(b), a.duration_ms, b.duration_ms, &s);
        let mut moves = vec![echo_out(&Pair { a, b: Some(b), room, s: &s, why_not: "" }).unwrap()];
        crate::automix::plan::leave_sooner(&mut moves, a, b, room);
        let mut m = moves.into_iter().map(|m| m.plan).find(|m| exit(m) == EARLY).expect("two bars sooner");
        still_fits(&mut m, a, b, &s).then_some(m)
    }

    #[test]
    fn an_echo_that_leaves_bars_sooner_repeats_what_plays_there() {
        let (a, b) = sinking();
        let p = marked(&a, &b);
        assert!(p.kind == TransitionKind::EchoOut && p.reason.contains("2 bars sooner"), "{}", p.reason);
        assert_eq!(send(&p), (EARLY - 500, EARLY));
        // Its last beat holds nothing to repeat. The song is still left before it sinks.
        let mut rest = a.clone();
        rest.tail.as_mut().unwrap().levels[(at(EARLY) / 200 - 3) as usize..(at(EARLY) / 200) as usize].fill(200);
        let p = marked(&rest, &b);
        assert!(p.echo.is_none() || exit(&p) != EARLY, "a rest is sent: {p:?}");
        assert!(exit(&p) <= EXIT - 2_000, "{p:?}");
        // One singer half way through the beat, one who sings on.
        for to in [EARLY - 200, EARLY + 600] {
            let sung = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: to, ..a.clone() };
            let p = marked(&sung, &b);
            assert!(p.echo.is_none() || exit(&p) > to, "a line to {to} is cut: {p:?}");
        }
    }

    #[test]
    fn a_word_where_the_echo_leaves_sooner_is_sent_whole_or_not_at_all() {
        let (a, b) = sinking();
        assert_eq!(send(&sooner(&a, &b).unwrap()), (EARLY - 500, EARLY));
        let line = |from: i64, to: i64, marked: i64| {
            let mut a = a.clone();
            (a.vocal_start_ms, a.vocal_end_ms) = (20_000, marked);
            voice(a.tail.as_mut().unwrap(), at(from), at(to), 24);
            sooner(&a, &b)
        };
        assert_eq!(send(&line(EARLY - 400, EARLY, EARLY).unwrap()), (EARLY - 400, EARLY), "a whole closing word");
        assert!(line(EARLY - 1_600, EARLY - 200, EARLY - 200).is_none(), "half a word");
        assert!(line(EARLY - 400, EARLY + 600, EARLY).is_none(), "a word the marks cut short");
        assert!(line(EARLY + 200, EARLY + 1_000, EARLY).is_none(), "the next word begins as the fader falls");
        assert!(line(EARLY + 1_600, EARLY + 2_400, EARLY + 2_400).is_none(), "the line goes on");
        assert!(line(EARLY - 3_000, EARLY - 1_000, EARLY - 1_000).is_some(), "a line well before the beat");
        let mut rest = a.clone();
        rest.tail.as_mut().unwrap().levels[(at(EARLY) / 200 - 3) as usize..(at(EARLY) / 200) as usize].fill(200);
        assert!(sooner(&rest, &b).is_none(), "a rest");
    }

    /// The hit two bars sooner is far louder than the one the echo was made for.
    #[test]
    fn the_louder_repeats_of_an_earlier_hit_still_clear_the_word() {
        let (mut a, mut b) = sinking();
        a.tail.as_mut().unwrap().levels[..(at(EXIT - 2_000) / 200) as usize].fill(10);
        sing(&mut b, 600, 20_000);
        let s = leveled(false);
        let made = echo_out(&Pair { a: &a, b: Some(&b), room: Room::new(Some(&a), Some(&b), 240_000, 240_000, &s), s: &s, why_not: "" }).unwrap().plan;
        let mut stale = made.clone();
        stale.out_start_ms -= 4_000;
        let moved = sooner(&a, &b).unwrap();
        let word = moved.in_delay_ms + 600;
        // A tone as loud as each song is measured there, matched as the mixer matches them.
        let clear = |m: &TransitionPlan| {
            let tone = |db: f64, on: &dyn Fn(i64) -> bool| -> Vec<f32> {
                let peak = 2f64.sqrt() * 10f64.powf(db / 20.0);
                (0..m.duration_ms * 48).map(|i| if on(i / 48) { ((i as f64 * 0.13).sin() * peak) as f32 } else { 0.0 }).collect()
            };
            let play = |mut out: Vec<f32>, inc: Vec<f32>| {
                let mut mixer = crate::automix::mixer::Mixer::new(48_000, 1);
                mixer.configure(m);
                mixer.process(&mut out, &inc);
                let x = &out[word as usize * 48..(word as usize + 500) * 48];
                10.0 * (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64).max(1e-12).log10()
            };
            let wet = play(tone(-5.0, &|ms| ms < m.out_fade_start_ms), vec![0.0; m.duration_ms as usize * 48]);
            play(vec![0.0; m.duration_ms as usize * 48], tone(-11.0, &|ms| ms >= 0)) - wet
        };
        assert!(clear(&moved) >= CLEAR_DB - 0.5, "{:.1} dB clear: {:?}", clear(&moved), moved.echo);
        assert!(clear(&stale) < CLEAR_DB - 2.0, "{:.1} dB with the levels of the old beat", clear(&stale));
    }

    /// The mix is finished after the echo is made: a rise out of a quiet ending is eased by turning the next song down.
    #[test]
    fn the_repeats_follow_a_fader_that_turns_the_word_down() {
        let (a, mut b) = pair();
        sing(&mut b, 600, 20_000);
        let mut m = echo(&a, &b).unwrap().plan;
        let as_made = m.clone();
        assert!(still_fits(&mut m, &a, &b, &settings()) && m == as_made, "nothing moved");
        m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 3_000, end_ms: 4_000 }, db: -12.0 });
        assert!(still_fits(&mut m, &a, &b, &settings()));
        let (before, after) = (as_made.echo.unwrap().duck.unwrap(), m.echo.unwrap().duck.unwrap());
        assert!(after.db < before.db - 1.0 && after.at_ms == before.at_ms, "{before:?} to {after:?}");
        b.head.as_mut().unwrap().levels.fill(44);
        assert!(!still_fits(&mut m, &a, &b, &settings()), "a murmur turned down as well");
        // Without levels it plays as it was made.
        let (a, b) = (TrackAnalysis { tail: None, ..a }, TrackAnalysis { head: None, ..b });
        let mut m = as_made.clone();
        assert!(still_fits(&mut m, &a, &b, &settings()) && m == as_made);
    }

    /// The rows tests/pipeline/levels.rs plays as its echo-out.
    #[test]
    fn a_short_unmeasured_pair_still_echoes_into_an_early_singer() {
        let ms = 60_000;
        let row = |bpm: f64| TrackAnalysis {
            duration_ms: ms, bpm, bpm_confidence: 1.0, beat_offset_ms: 250.0, stability: 1.0, downbeat_confidence: 1.0, beats_per_bar: 4,
            lufs: -14.0, silence_end_ms: ms, mixramp_end_ms: ms, intro_end_ms: 250, outro_start_ms: ms - 16_000, outro_bpm: bpm,
            outro_bpm_confidence: 1.0, outro_beat_offset_ms: 250.0, outro_stability: 1.0, intro_bpm: bpm, intro_bpm_confidence: 1.0,
            intro_beat_offset_ms: 250.0, intro_stability: 1.0, vocal_start_ms: 300, ..Default::default()
        };
        let bars: Vec<BarProfile> = (0..30).map(|i| BarProfile {
            start_ms: 250 + i * 2_000, pulse: 1.0, repeat1: Some(0.9), repeat4: Some(0.9), repeat8: Some(0.9), ..Default::default()
        }).collect();
        let a = TrackAnalysis { vocal_end_ms: ms - 7_000, ..row(120.0) };
        let b = TrackAnalysis { vocal_end_ms: 20_000, intro_bars: bars.clone(), outro_bars: bars, ..row(123.0) };
        let p = crate::automix::plan::plan(Some(&a), Some(&b), ms, ms, &AutoMixSettings { filter_effects: false, ..settings() });
        assert_eq!(p.kind, TransitionKind::EchoOut, "{}", p.reason);
    }
}
