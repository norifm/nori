use super::bass_intro::{bass_cue, over_bass};
use super::coda::quiet_coda;
use super::entry::{bass_share, ease_entry, ease_rise, late_rise, settle};
use super::lead;
use super::lead::count_in;
use super::recorded_fade::{over_quiet_intro, recorded_release};
use super::response::{finish_response, late_band, leaves_playing};
use super::rests::{
    catch_answer, hold_through_pickup, leave_answer_clear, preroll, prime, returning_chord, ring_through_rest,
};
use super::run_up::{come_under, rises_db, room_for_verse, RunUp, UNDER_MOST_DB, verse_over_beat};
use super::singers::{
    after_fade, after_refrain, answer_rest, cuts_refrain, hold_singer, keep_voices_apart, loses_both_leads,
    part_singers, separation_cost, under_fader,
};
use super::super::DJ_DRIFT_LIMIT;
use super::takeover::{faded_beat, held_note, last_note, lead_pickup, spent_lock, stop_preroll, takeover};
use super::verse_entry::{answer, clear_riser, open_verse, trade_last_line};
use super::{Levels, opening_line, protect_pickup, STEP, support};
use crate::automix::mixer::deck_gains;
use crate::automix::plan::Room;
use crate::types::BarProfile;
use crate::types::{
    AutoMixSettings, BassSwap, DeckEq, Edge, FadeCurve, FaderRide, HeldBack, Opening, Part, Reverb,
    TrackAnalysis, TransitionKind, TransitionPlan, VocalDuck, Window,
};

fn bass_intro_tracks() -> (TrackAnalysis, TrackAnalysis) {
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![24; n], parts: vec![160; 4 * n], bass_percent: vec![0; n], ..Default::default() };
    // At 54 s the last strong block gives way to six seconds of decay.
    tail.levels[267..274].copy_from_slice(&[30, 36, 42, 48, 54, 60, 68]);
    tail.levels[274..].fill(80);
    let a = TrackAnalysis {
        duration_ms: 60_000, silence_end_ms: 60_000, vocal_end_ms: 51_000, bpm: 120.0, lufs: -12.0,
        tail: Some(tail), ..Default::default()
    };
    let b = TrackAnalysis {
        duration_ms: 240_000, silence_end_ms: 240_000, vocal_start_ms: 90_000, vocal_end_ms: 200_000,
        bpm: 95.0, lufs: -12.0, head: Some(Edge {
            levels: vec![24; n], bass_percent: vec![98; n], mids: vec![70; n], highs: vec![90; n],
            parts: vec![160; 4 * n], ..Default::default()
        }), ..Default::default()
    };
    (a, b)
}

fn bass_intro_plan(a: &TrackAnalysis, b: &TrackAnalysis) -> TransitionPlan {
    let room = Room { out_dur: a.duration_ms, in_dur: b.duration_ms, max_len: 40_000, slows: None, loose: false, line: None, over: None };
    let s = AutoMixSettings { style: crate::types::MixStyle::Dj, filter_effects: true, bass_swap: true, ..Default::default() };
    let p = over_bass(a, b, room, &s).unwrap();
    assert_eq!((p.in_start_ms, p.duration_ms), (50_000, 40_000));
    assert_eq!(p.in_start_ms + p.duration_ms, b.vocal_start_ms);
    assert!(p.tempo_ratio == 1.0 && p.in_rates.is_empty() && p.out_rates.is_empty());
    assert_eq!(p.takeover_ms, Some(p.out_fade_end_ms));
    assert!(p.out_fade_end_ms - p.out_fade_start_ms >= 300);
    p
}

#[test]
fn bass_intro_keeps_the_last_bar_until_the_new_record_has_an_answer() {
    let (mut a, mut b) = bass_intro_tracks();
    let mix = |a: &TrackAnalysis, b: &TrackAnalysis| {
        let room = Room { out_dur: a.duration_ms, in_dur: b.duration_ms, max_len: 40_000, slows: None, loose: false, line: None, over: None };
        let s = AutoMixSettings { style: crate::types::MixStyle::Dj, filter_effects: true, bass_swap: true, ..Default::default() };
        over_bass(a, b, room, &s).unwrap()
    };
    a.stop_ms = 56_000;
    a.vocal_end_ms = 45_000;
    let t = a.tail.as_mut().unwrap();
    t.levels.fill(24);
    t.highs = vec![68; Edge::LEVELS];
    t.bass_percent.fill(75);
    t.parts[..Edge::LEVELS].fill(28);
    // A noise tail without a pulse is already dissolving on its own.
    assert_eq!(mix(&a, &b).in_start_ms, 50_000);
    a.outro_stability = 0.9;
    let p = mix(&a, &b);
    assert_eq!(p.out_start_ms + p.out_heard_until_ms() as i64, a.stop_ms);
    let answer = b.vocal_start_ms - p.in_start_ms;
    assert_eq!(answer, p.duration_ms - 750);
    assert_eq!(p.takeover_ms, Some(answer));
    let swap = p.bass_swap.unwrap();
    assert_eq!((swap.at_ms, swap.len_ms), (answer, 750));
    assert_eq!(p.out_tail.unwrap().end_ms, p.duration_ms);
    assert!(p.low_pass.is_none());
    assert_eq!(p.out_fade_start_ms, p.duration_ms - 3_000);
    a.tail.as_mut().unwrap().bass_percent[..270].fill(30);
    assert!(mix(&a, &b).out_tail.is_none());

    // A sustained bright chord has no kick to keep. Close its top
    // over two bars without starting the volume fade that early.
    let t = a.tail.as_mut().unwrap();
    t.bass_percent.fill(75);
    t.parts[..Edge::LEVELS].fill(88);
    t.highs.fill(36);
    let p = mix(&a, &b);
    assert_eq!(p.out_fade_start_ms, p.duration_ms - 2_000);
    assert_eq!(p.low_pass.unwrap().start_ms, p.duration_ms - 4_000);
    assert_eq!(p.out_fade_end_ms, p.duration_ms);
    assert_eq!(p.in_start_ms, 50_750);

    // Leave the entire pickup alone if it means skipping beyond
    // the measured bass, a quarter of B, or a late word on A.
    b.vocal_start_ms = 100_000;
    assert_eq!(mix(&a, &b).in_start_ms, 60_000);
    b.vocal_start_ms = 90_000;
    b.duration_ms = 200_000;
    assert_eq!(mix(&a, &b).in_start_ms, 50_000);
    b.duration_ms = 240_000;
    a.vocals.push(crate::types::VocalSpan { start_ms: 54_000, end_ms: 55_900 });
    assert_eq!(mix(&a, &b).in_start_ms, 50_000);
    a.vocals.clear();
    a.tail.as_mut().unwrap().parts.clear();
    assert_eq!(mix(&a, &b).in_start_ms, 50_000);
}

#[test]
fn bass_intro_gives_the_last_note_room_before_answering_an_abrupt_release() {
    let (a, b) = bass_intro_tracks();
    let p = bass_intro_plan(&a, &b);
    assert_eq!(p.out_start_ms + p.duration_ms, 56_000);
    assert_eq!(p.out_start_ms + p.out_fade_start_ms, 54_000);
    assert_eq!(p.out_fade_end_ms, p.duration_ms);
    let swap = p.bass_swap.unwrap();
    assert_eq!(p.out_start_ms + swap.at_ms + swap.len_ms / 2, 54_000);
    assert_eq!(p.in_high_pass.unwrap().end_ms, swap.at_ms);
    assert!(swap.at_ms + swap.len_ms <= p.out_fade_end_ms);
    let mut riff = b.clone();
    riff.head.as_mut().unwrap().mids[30] = 24;
    assert!(bass_cue(&riff, p.duration_ms).is_none());
}

#[test]
fn bass_intro_respects_four_bars_and_the_remaining_skip_budget() {
    let (mut a, b) = bass_intro_tracks();
    a.bpm = 144.0;
    a.vocal_end_ms = 0;
    a.tail.as_mut().unwrap().levels.copy_within(6.., 0);
    let p = bass_intro_plan(&a, &b);
    assert_eq!(p.out_start_ms + p.duration_ms, 52_800 + 2_080);

    // A cold stop already skips ten seconds. Another 3.92 s is
    // within budget, another 5.12 s would cut too much.
    a.stop_ms = 50_000;
    a.tail.as_mut().unwrap().levels.copy_within(44.., 0);
    assert_eq!(bass_intro_plan(&a, &b).out_start_ms + 40_000, 46_080);
    a.tail.as_mut().unwrap().levels.copy_within(6.., 0);
    let p = bass_intro_plan(&a, &b);
    assert_eq!(p.out_start_ms + p.out_fade_end_ms, a.stop_ms);
}

#[test]
fn bass_intro_leaves_gradual_fades_returns_and_held_words_alone() {
    let (a, b) = bass_intro_tracks();
    for change in [
        |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels[262..270].fill(40),
        |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels[270..280].fill(54),
        |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels[285] = 58,
        |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels.truncate(299),
        |a: &mut TrackAnalysis| a.silence_start_ms = 16_001,
        |a: &mut TrackAnalysis| a.vocals.push(crate::types::VocalSpan { start_ms: 53_000, end_ms: 55_000 }),
        |a: &mut TrackAnalysis| {
            a.vocal_end_ms = 53_400;
            a.vocals.push(crate::types::VocalSpan { start_ms: 50_000, end_ms: a.vocal_end_ms });
            a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + 265..][..9].fill(32);
        },
    ] {
        let mut other = a.clone();
        change(&mut other);
        let p = bass_intro_plan(&other, &b);
        assert_eq!(p.out_start_ms + p.out_fade_end_ms, 60_000);
        assert_eq!(p.bass_swap.unwrap().len_ms, 2_000);
    }
}

#[test]
fn bass_intro_closes_only_existing_space_after_an_instrumental_swell() {
    let (mut a, b) = bass_intro_tracks();
    a.vocal_end_ms = 55_000;
    let levels = &mut a.tail.as_mut().unwrap().levels;
    levels[..276].fill(24);
    levels[276..286].fill(86);
    levels[286..291].copy_from_slice(&[82, 78, 74, 70, 66]);
    levels[291..].copy_from_slice(&[62, 58, 54, 48, 46, 40, 36, 30, 32]);
    let p = bass_intro_plan(&a, &b);
    assert_eq!(p.out_start_ms + p.out_fade_end_ms, 60_000);
    assert_eq!(p.out_start_ms + p.out_fade_start_ms, 59_400);
    assert_eq!(p.out_start_ms + p.duration_ms, 61_000);
    assert_eq!(p.in_high_pass.unwrap().end_ms, p.bass_swap.unwrap().at_ms);
    for change in [
        |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels[276..291].fill(48),
        |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels[295] = 26,
        |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels[291..297].fill(60),
        |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().parts[4 * Edge::LEVELS - 2] = 32,
        |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().bass_percent[299] = 90,
    ] {
        let mut other = a.clone();
        change(&mut other);
        let p = bass_intro_plan(&other, &b);
        assert_eq!(p.out_start_ms + p.duration_ms, 62_000);
    }
    a.vocal_end_ms = 50_000;
    let p = bass_intro_plan(&a, &b);
    assert_eq!(p.out_start_ms + p.duration_ms, 60_000);
    assert_eq!(p.out_fade_start_ms, 34_000);
}

#[test]
fn a_quiet_solo_can_answer_the_refrain_in_a_measured_rest() {
    let n = Edge::LEVELS;
    let mut tail = Edge { parts: vec![32; 4 * n], ..Edge::default() };
    tail.parts[3 * n + 258..3 * n + 260].fill(72);
    let mut a = TrackAnalysis {
        duration_ms: 60_000, silence_end_ms: 60_000, exit_ms: 48_000, vocal_end_ms: 59_000, bpm: 120.0, lufs: -14.0,
        tail: Some(tail), outro_bars: (0..6).map(|i| BarProfile {
            start_ms: 48_000 + i * 2_000, level_db: -4.0 * i as f32, pulse: 1.0, voice: 1.0,
            repeat4: Some(0.75), ..Default::default()
        }).collect(), ..Default::default()
    };
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 16_000, slows: None, loose: false, line: None, over: None };
    let mut m = super::super::blank(TransitionKind::MixRampFade, 44_000, 0, 14_000, String::new());
    m.in_delay_ms = 4_000;
    m.vocal_duck = Some(VocalDuck { until_ms: 4_000, release_ms: 1_000, db: -12.0, hz: 1_000.0 });
    m.out_tail = Some(crate::types::Tail { db: -12.0, end_ms: 14_000 });
    m.opening = Some(Opening::Lead { window: Window { start_ms: 4_000, end_ms: 5_800 }, from_db: 10.0, to_db: 7.0 });
    let next = after_refrain(&m, &a, room).unwrap();
    assert_eq!(next.out_start_ms + next.in_delay_ms, 52_000);
    assert!(next.out_fade_end_ms < next.in_delay_ms && next.vocal_duck.is_none() && next.out_tail.is_none());
    assert!(matches!(next.opening, Some(Opening::Lead { window: Window { start_ms: 8_000, end_ms: 9_800 }, .. })));
    a.outro_bars[2].repeat4 = None;
    assert!(after_refrain(&m, &a, room).is_none());
    a.outro_bars[2].repeat4 = Some(0.75);
    a.tail.as_mut().unwrap().parts.fill(32);
    assert!(after_refrain(&m, &a, room).is_none());
}

#[test]
fn a_bar_between_singers_moves_the_incoming_deck_as_a_whole() {
    let grid = |from: i64| (0..41).map(|i| crate::types::Beat { at_ms: from + i * 500, sure: true, downbeat: i % 4 == 0 }).collect();
    let a = TrackAnalysis { duration_ms: 60_000, bpm: 120.0, outro_beats: grid(40_000), ..Default::default() };
    let mut head = Edge { levels: vec![28; Edge::LEVELS], parts: vec![140; 4 * Edge::LEVELS], ..Edge::default() };
    head.parts[..Edge::LEVELS].fill(32);
    let mut b = TrackAnalysis {
        duration_ms: 60_000, bpm: 120.0, lufs: -14.0, vocal_start_ms: 14_000, vocal_end_ms: 55_000,
        intro_beats: grid(0), head: Some(head), ..Default::default()
    };
    let mut m = super::super::blank(TransitionKind::BeatMatched, 40_000, 0, 17_000, String::new());
    m.in_delay_ms = 2_000;
    (m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 4_000);
    m.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 1_000, cut_hz: 180.0 });
    (m.out_fade_start_ms, m.out_fade_end_ms) = (14_200, 15_700);
    m.out_tail = Some(crate::types::Tail { db: -7.0, end_ms: 16_000 });
    let mut next = m.clone();
    let room = Room::new(Some(&a), Some(&b), 0, 0, &AutoMixSettings { max_transition_s: 20.0, ..Default::default() });
    trade_last_line(&mut next, &a, &b, room, DJ_DRIFT_LIMIT);
    assert_eq!(next.out_heard_until_ms(), m.out_heard_until_ms());
    assert_eq!(next.wall_of_in_song(14_000.0) - next.out_heard_until_ms(), 2_000.0);
    assert_eq!(next.in_song_ms(next.duration_ms as f64), m.in_song_ms(m.duration_ms as f64));
    assert_eq!(next.bass_swap.unwrap().at_ms, 6_000);
    assert_eq!(next.echo.unwrap().delay_ms, 750);
    // The repeats are far enough under a full verse. A soft one needs them to step back as it starts.
    let measured = TrackAnalysis { lufs: -14.0, tail: Some(Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() }), ..a.clone() };
    let verse = |level: u8| {
        let (mut b, mut q) = (b.clone(), m.clone());
        b.vocal_start_ms = 13_500;
        b.head.as_mut().unwrap().levels[67..].fill(level);
        trade_last_line(&mut q, &measured, &b, room, DJ_DRIFT_LIMIT);
        (q.wall_of_in_song(13_500.0) as i64, q.echo.unwrap().duck)
    };
    assert_eq!(verse(28).1, None);
    let (word, duck) = verse(52);
    let duck = duck.unwrap();
    assert!(duck.at_ms + duck.len_ms == word && (-8.0..-4.0).contains(&duck.db), "{duck:?} for {word}");
    let mut capped = m.clone();
    trade_last_line(&mut capped, &a, &b, Room { max_len: 18_000, ..room }, DJ_DRIFT_LIMIT);
    assert!(capped.sounds_same(&m), "the extra bar would exceed the mix length");
    b.intro_beats.clear();
    let mut unmeasured = m.clone();
    trade_last_line(&mut unmeasured, &a, &b, room, DJ_DRIFT_LIMIT);
    assert!(unmeasured.sounds_same(&m));
    b.head.as_mut().unwrap().parts.fill(140);
    let mut bass = m.clone();
    trade_last_line(&mut bass, &a, &b, room, DJ_DRIFT_LIMIT);
    assert_eq!(bass.in_delay_ms, m.in_delay_ms);
    assert!(bass.out_fade_start_ms < m.out_fade_start_ms && bass.in_eq.is_none() && bass.echo.is_none());
    let tail = bass.out_tail.unwrap();
    assert!(tail.db + bass.out_eq.unwrap().mid.unwrap().db > -10.0);
    assert!((1..=500).contains(&(tail.end_ms - bass.out_fade_end_ms)));
}

#[test]
fn leave_a_sparse_verse_room_only_while_the_lift_has_headroom() {
    use crate::types::BandMove;
    let (mut m, mut a, mut b) = under(18, 62);
    (a.lufs, b.lufs, b.bpm) = (-10.0, -25.0, 120.0);
    (a.vocal_end_ms, b.vocal_start_ms, b.vocal_end_ms) = (51_000, 18_000, 52_000);
    b.head.as_mut().unwrap().parts = vec![120; 4 * Edge::LEVELS];
    m.bass_swap = Some(BassSwap { at_ms: 14_000, len_ms: 2_000, cut_hz: 180.0 });
    m.in_gain_db = 9.0;
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 16_000, end_ms: 40_000 }, db: 4.0 });
    let cut = Some(BandMove { window: Window { start_ms: 0, end_ms: 10_000 }, db: -3.0 });
    m.out_eq = Some(DeckEq { low: None, mid: cut, high: cut });
    let room = Room::new(Some(&a), Some(&b), 0, 0, &AutoMixSettings { max_transition_s: 20.0, ..Default::default() });
    let play = |m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis| {
        let mut q = m.clone();
        trade_last_line(&mut q, a, b, room, DJ_DRIFT_LIMIT);
        q
    };
    let q = play(&m, &a, &b);
    assert_eq!((q.bass_swap, q.duration_ms, q.in_start_ms), (m.bass_swap, m.duration_ms, m.in_start_ms));
    assert!(q.out_fade_start_ms < m.out_fade_start_ms && q.out_fade_end_ms <= b.vocal_start_ms);
    let lift = q.fader_ride.unwrap();
    assert!(lift.db > 4.0 && lift.db <= 8.0 && lift.window.start_ms == q.duration_ms);
    let leveled = TransitionPlan { in_gain_db: 0.0, ..m.clone() };
    assert_eq!(play(&leveled, &a, &b), leveled, "no second trim over ReplayGain");
    let late = TrackAnalysis { vocal_end_ms: 57_000, ..a.clone() };
    assert_eq!(play(&m, &late, &b), m, "the last line still needs the lead");
    b.head.as_mut().unwrap().levels[170] = 10;
    assert_eq!(play(&m, &a, &b), m, "the next loud entrance is inside the release");
    b.head.as_mut().unwrap().levels.truncate(160);
    assert_eq!(play(&m, &a, &b), m, "missing levels cannot vouch for the release");
}

#[test]
fn let_a_quiet_pickup_answer_a_fading_singer_but_keep_a_clear_last_word() {
    let grid = |from: i64| (0..=40).map(|i| crate::types::Beat { at_ms: from + i * 500, sure: true, downbeat: i % 4 == 0 }).collect();
    let (mut m, mut a, mut b) = under(28, 62);
    (a.bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (120.0, 120.0, 120.0, -12.0, -25.0);
    a.outro_beats = grid(40_000);
    (a.vocal_end_ms, a.silence_end_ms) = (56_000, 60_000);
    b.intro_beats = grid(0);
    (b.vocal_start_ms, b.vocal_end_ms) = (16_000, 52_000);
    b.head.as_mut().unwrap().parts = vec![140; 4 * Edge::LEVELS];
    (m.in_fade_end_ms, m.out_fade_start_ms) = (2_000, 12_000);
    m.bass_swap.as_mut().unwrap().at_ms = 3_000;
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 4_000, end_ms: 16_000 }, db: 4.0 });
    let room = Room::new(Some(&a), Some(&b), 0, 0, &AutoMixSettings { max_transition_s: 20.0, ..Default::default() });
    let play = |m: &TransitionPlan, b: &TrackAnalysis| {
        let mut q = m.clone();
        trade_last_line(&mut q, &a, b, room, DJ_DRIFT_LIMIT);
        q
    };
    let q = play(&m, &b);
    assert_eq!(q.in_delay_ms, 2_000);
    assert_eq!(q.wall_of_in_song(16_000.0), 18_000.0);
    assert_eq!(q.out_fade_end_ms, 16_000);
    assert!(q.bass_swap.unwrap().at_ms >= 12_000);
    assert_eq!(q.fader_ride.unwrap().db, 7.5);

    let mut clear = m.clone();
    clear.out_fade_start_ms = 16_500;
    assert_eq!(play(&clear, &b).in_delay_ms, 0);
    b.head.as_mut().unwrap().levels[130..140].fill(32);
    assert_eq!(play(&m, &b).in_delay_ms, 0, "the verse gets loud on its own");
}

#[test]
fn let_a_quiet_singer_enter_two_bars_before_the_last_drums_finish() {
    let grid = |from: i64| (0..=40).map(|i| crate::types::Beat { at_ms: from + 500 * i, sure: true, downbeat: i % 4 == 0 }).collect();
    let (mut m, mut a, mut b) = under(28, 62);
    (a.bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (120.0, 120.0, 120.0, -12.0, -25.0);
    a.outro_beats = grid(40_000);
    a.silence_end_ms = 60_000;
    b.intro_beats = grid(0);
    (b.vocal_start_ms, b.vocal_end_ms) = (10_000, 52_000);
    b.head.as_mut().unwrap().parts = vec![140; 4 * Edge::LEVELS];
    (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 2_000, 4_000);
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 12_500, end_ms: 30_000 }, db: 3.0 });
    let room = Room::new(Some(&a), Some(&b), 0, 0, &AutoMixSettings { max_transition_s: 20.0, ..Default::default() });
    let play = |b: &TrackAnalysis| {
        let mut q = m.clone();
        trade_last_line(&mut q, &a, b, room, DJ_DRIFT_LIMIT);
        q
    };
    let q = play(&b);
    assert_eq!(q.in_delay_ms, 6_000);
    assert_eq!(q.wall_of_in_song(10_000.0), 16_000.0);
    assert_eq!(q.bass_swap, m.bass_swap);
    assert_eq!(q.fader_ride.unwrap().db, 7.5);

    // A hit after the first sixteen seconds still falls under
    // the raised fader if the lift continues for another bar.
    b.head.as_mut().unwrap().levels[136..140].fill(22);
    assert!(play(&b).sounds_same(&m));
}

#[test]
fn only_a_quiet_first_verse_can_keep_the_lift_after_the_handoff() {
    let grid = |from: i64| (0..41).map(|i| crate::types::Beat { at_ms: from + i * 500, sure: true, downbeat: i % 4 == 0 }).collect();
    let a = TrackAnalysis {
        duration_ms: 60_000, silence_end_ms: 59_000, bpm: 120.0, outro_beats: grid(40_000), ..Default::default()
    };
    let mut b = TrackAnalysis {
        bpm: 120.0, lufs: -24.0, vocal_start_ms: 14_000, vocal_end_ms: 55_000,
        intro_beats: grid(0),
        head: Some(Edge { levels: vec![60; Edge::LEVELS], parts: vec![140; 4 * Edge::LEVELS], ..Edge::default() }), ..Default::default()
    };
    let mut m = super::super::blank(TransitionKind::BeatMatched, 40_000, 0, 16_000, String::new());
    m.in_delay_ms = 2_000;
    (m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 4_000);
    m.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 500, cut_hz: 180.0 });
    (m.out_fade_start_ms, m.out_fade_end_ms) = (14_500, 16_000);
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 4_500, end_ms: 16_000 }, db: 4.0 });
    let mut quiet = m.clone();
    let room = Room::new(Some(&a), None, 0, 60_000, &AutoMixSettings { max_transition_s: 20.0, ..Default::default() });
    trade_last_line(&mut quiet, &a, &b, Room { out_dur: 56_000, ..room }, DJ_DRIFT_LIMIT);
    assert!(quiet.bass_swap.unwrap().at_ms > m.bass_swap.unwrap().at_ms);
    assert_eq!(quiet.fader_ride.unwrap().window.start_ms, m.duration_ms);
    assert_eq!(quiet.out_heard_until_ms(), m.out_heard_until_ms());
    // A little more of the recorded ending lets the quiet figure
    // answer the release. Move the entire tempo curve with it.
    m.bend = Some(crate::types::Bend { start_ms: 2_000, end_ms: 14_000 });
    let mut reply = m.clone();
    trade_last_line(&mut reply, &a, &b, room, DJ_DRIFT_LIMIT);
    assert_eq!(reply.in_delay_ms, 4_000);
    assert_eq!(reply.bend.unwrap().start_ms, reply.in_delay_ms);
    assert_eq!(reply.out_heard_until_ms(), 17_000.0);
    assert_eq!(reply.wall_of_in_song(14_000.0), 18_000.0);
    assert_eq!(reply.fader_ride.unwrap().window.start_ms, 18_000);
    let mut chorus = a.clone();
    chorus.tail = Some(Edge { levels: vec![16; Edge::LEVELS], ..Edge::default() });
    let mut soft = m.clone();
    trade_last_line(&mut soft, &chorus, &b, room, DJ_DRIFT_LIMIT);
    assert_eq!(soft.bend, m.bend);
    assert_eq!(soft.in_delay_ms, m.in_delay_ms, "no extra bar at a much lower level");
    assert_eq!(soft.wall_of_in_song(14_000.0), soft.out_fade_end_ms as f64);
    assert!(soft.out_fade_start_ms <= 10_000 && soft.out_heard_until_ms() <= soft.duration_ms as f64);
    chorus.vocal_end_ms = 56_000;
    let mut sustained = m.clone();
    trade_last_line(&mut sustained, &chorus, &b, room, DJ_DRIFT_LIMIT);
    assert_eq!(sustained.in_delay_ms, reply.in_delay_ms, "keep the last word clear");
    b.head.as_mut().unwrap().levels[91] = 18;
    let mut loud = m.clone();
    trade_last_line(&mut loud, &a, &b, room, DJ_DRIFT_LIMIT);
    assert!(loud.sounds_same(&m));
}

#[test]
fn a_band_resolving_into_a_first_line_can_ring_out_on_its_own() {
    let mut tail = Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
    tail.levels[255..].fill(70);
    let a = TrackAnalysis { duration_ms: 60_000, bpm: 120.0, lufs: -12.0, exit_ms: 51_000, vocal_end_ms: 41_000, tail: Some(tail), ..TrackAnalysis::default() };
    let mut head = Edge { parts: vec![100; 4 * Edge::LEVELS], ..Edge::default() };
    head.parts[3 * Edge::LEVELS + 60..].fill(32);
    let mut b = TrackAnalysis { lufs: -12.0, vocal_start_ms: 12_000, vocal_end_ms: 45_000, head: Some(head), ..TrackAnalysis::default() };
    let mut m = super::super::blank(TransitionKind::BeatMatched, 40_000, 2_000, 18_000, String::new());
    (m.in_fade_end_ms, m.out_fade_start_ms) = (4_000, 11_000);
    m.bass_swap = Some(BassSwap { at_ms: 9_000, len_ms: 1_000, cut_hz: 180.0 });
    assert_eq!(leaves_playing(&m, &a, &b), Some(0.4), "the first line would cover the last chord");
    m.in_delay_ms = 1_000;
    assert_eq!(leaves_playing(&m, &a, &b), Some(1.0), "the first line lands on the release");
    m.out_fade_start_ms = 5_000;
    assert_eq!(leaves_playing(&m, &a, &b), Some(0.4), "the band is already fading away");
    m.out_fade_start_ms = 11_000;
    b.head.as_mut().unwrap().parts.fill(90);
    assert_eq!(leaves_playing(&m, &a, &b), Some(0.4), "a quiet spoken intro needs more room");
}

#[test]
fn two_open_faders_hand_over_with_the_bass() {
    let edge = Some(Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() });
    let song = TrackAnalysis { duration_ms: 60_000, head: edge.clone(), tail: edge, ..TrackAnalysis::default() };
    let mut m = super::super::blank(TransitionKind::BeatMatched, 50_000, 0, 10_000, String::new());
    (m.in_fade_end_ms, m.out_fade_start_ms) = (1000, 9000);
    m.bass_swap = Some(crate::types::BassSwap { at_ms: 6000, len_ms: 2000, cut_hz: 180.0 });
    assert!(takeover(&m, &song, &song).unwrap().abs_diff(7000) <= STEP as u64);

    let mut bass = song.clone();
    bass.head.as_mut().unwrap().bass_percent = vec![90; Edge::LEVELS];
    m.vocal_duck = Some(crate::types::VocalDuck { until_ms: 9500, release_ms: 500, db: -18.0, hz: 1000.0 });
    let transfer = takeover(&m, &song, &bass).unwrap();
    assert!((7000..8000).contains(&transfer), "bass takes over at {transfer}");
}

#[test]
fn a_single_hit_does_not_take_the_title_during_a_long_blend() {
    let edge = |level| Some(Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() });
    let a = TrackAnalysis { duration_ms: 60_000, lufs: -12.0, tail: edge(32), ..TrackAnalysis::default() };
    let mut b = TrackAnalysis { lufs: -18.0, head: edge(66), ..TrackAnalysis::default() };
    let levels = &mut b.head.as_mut().unwrap().levels;
    levels[7] = 4;
    levels[30..].fill(32);
    let mut m = super::super::blank(TransitionKind::BeatMatched, 50_000, 0, 10_000, String::new());
    (m.in_fade_end_ms, m.out_fade_start_ms) = (1000, 9000);
    for trim in [0.0, 6.0] {
        m.in_gain_db = trim;
        m.takeover_ms = takeover(&m, &a, &b);
        assert_eq!(crate::automix::mixer::crossover_ms(&m), 6000);
    }
    b.head.as_mut().unwrap().levels.clear();
    assert_eq!(takeover(&m, &a, &b), None);
    let mut other = m.clone();
    other.takeover_ms = None;
    assert!(m.sounds_same(&other));
    m.squeeze(8000);
    assert_eq!(m.takeover_ms, None);
}

#[test]
fn a_quiet_beat_is_still_an_echo_source_unless_the_music_has_faded() {
    let mut a = TrackAnalysis {
        duration_ms: 60_000, tail: Some(Edge { levels: vec![60; Edge::LEVELS], ..Edge::default() }),
        ..TrackAnalysis::default()
    };
    assert!(!faded_beat(&a, 40_000));
    a.tail.as_mut().unwrap().levels[193..198].fill(28);
    assert!(faded_beat(&a, 40_000));
    assert!(!faded_beat(&a, 0));
}

#[test]
fn a_short_lock_needs_a_beat_loud_enough_to_mix_over() {
    let mut tail = Edge { levels: vec![30; Edge::LEVELS], ..Edge::default() };
    tail.levels[245..250].fill(86);
    tail.levels[250..].fill(102);
    let a = TrackAnalysis { duration_ms: 60_000, tail: Some(tail), ..TrackAnalysis::default() };
    let mut b = TrackAnalysis { head: Some(Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() }), ..TrackAnalysis::default() };
    let mut m = super::super::blank(TransitionKind::BeatMatched, 50_000, 0, 3200, String::new());
    assert!(spent_lock(&m, &a, &b));
    m.duration_ms = 8000;
    assert!(!spent_lock(&m, &a, &b));
    m.duration_ms = 3200;
    b.head.as_mut().unwrap().levels.fill(68);
    assert!(!spent_lock(&m, &a, &b));
}

#[test]
fn start_on_the_note_before_a_return_unless_it_would_cover_a_word() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
    let mut levels = [40; Edge::LEVELS];
    levels[245..250].fill(84);
    let tail = Levels { start: 0, data: &levels };
    let mut a = TrackAnalysis { vocal_end_ms: 49_000, ..TrackAnalysis::default() };
    let mut m = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 6000, String::new());
    assert!(!catch_answer(&mut m, &tail, &a, -23.0, room));
    a.vocal_end_ms = 48_000;
    assert!(!catch_answer(&mut m, &tail, &a, -23.0, Room { max_len: 7000, ..room }));
    assert!(catch_answer(&mut m, &tail, &a, -23.0, room));
    assert_eq!(m.out_start_ms, 48_600);
    assert_eq!(m.out_start_ms + m.out_fade_end_ms, 56_000);
    assert_eq!(m.in_start_ms, 0);
}

#[test]
fn let_a_spoken_answer_finish_before_the_first_sung_line() {
    let mut levels = [80; Edge::LEVELS];
    levels[265..].fill(42);
    let tail = Levels { start: 0, data: &levels };
    let mut m = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 9000, String::new());
    m.in_fade_end_ms = 1400;
    m.bass_swap = Some(crate::types::BassSwap { at_ms: 0, len_ms: 1400, cut_hz: 180.0 });
    let mut b = TrackAnalysis { vocal_start_ms: 9000, vocal_end_ms: 45_000, ..TrackAnalysis::default() };
    leave_answer_clear(&mut m, &tail, &b, -30.0);
    assert_eq!(m.in_delay_ms, 0, "an instrumental opening can play underneath");
    b.vocal_start_ms = 100;
    leave_answer_clear(&mut m, &tail, &b, -30.0);
    assert!(m.in_delay_ms > 3000 && m.in_fade_end_ms <= m.duration_ms);
    assert_eq!(m.bass_swap.unwrap().at_ms, m.in_delay_ms);
    assert_eq!(m.in_fade_start_ms, m.out_fade_start_ms);
    assert_eq!((m.in_start_ms, m.out_fade_end_ms), (0, 9000));
}

#[test]
fn only_a_sustained_hole_needs_a_longer_return() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 10_000, slows: None, loose: false, line: None, over: None };
    let mut tail = Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() };
    tail.levels[260..].fill(72);
    let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(tail), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
    let plan = |seconds: usize| {
        let mut head = Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() };
        head.levels[10..10 + 5 * seconds].fill(64);
        let b = TrackAnalysis { duration_ms: room.in_dur, head: Some(head), intro_bars: vec![BarProfile::default()], lufs: -14.0, ..TrackAnalysis::default() };
        let mut m = super::super::blank(TransitionKind::BeatMatched, 50_000, 0, 10_000, String::new());
        support(&mut m, &a, &b, room);
        assert_eq!(m.duration_ms, 10_000);
        m.reverb.unwrap()
    };
    let (short, long) = (plan(1), plan(5));
    assert!(short.decay_s < long.decay_s && short.low_cut_hz > long.low_cut_hz);
    assert_eq!(short.send.end_ms, long.send.end_ms);
}

#[test]
fn a_spoken_pickup_can_answer_the_last_phrase_instead_of_singing_over_it() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
    let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge(48)), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
    let mut head = edge(24);
    head.levels[..10].fill(80);
    head.levels[3] = 100;
    let b = TrackAnalysis {
        duration_ms: room.in_dur, vocal_start_ms: 100, vocal_end_ms: 15000,
        intro_bars: vec![BarProfile::default()], head: Some(head), ..TrackAnalysis::default()
    };
    let mut m = super::super::blank(TransitionKind::ReverbWash, 50_000, 0, 4000, String::new());
    m.out_fade_end_ms = 1400;
    m.in_fade_end_ms = 300;
    let mut stop = m.clone();
    support(&mut m, &a, &b, room);
    assert_eq!(m.in_delay_ms, m.out_fade_end_ms);
    assert_eq!(m.in_start_ms, 0);
    assert!(matches!(m.opening, Some(Opening::Pickup { end_ms: 3400, .. })));
    assert!(m.duration_ms <= room.max_len);

    let mut stopped = a;
    stopped.tail.as_mut().unwrap().levels[250..].fill(104);
    support(&mut stop, &stopped, &b, room);
    assert_eq!(stop.out_start_ms + stop.in_delay_ms, 50_000);
    assert!(matches!(stop.opening, Some(Opening::Pickup { .. })));
}

#[test]
fn a_quiet_line_can_enter_under_a_recorded_fade_but_not_over_a_reply() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
    let mut tail = edge(24);
    tail.levels[Edge::LEVELS - 40..].fill(66);
    let mut a = TrackAnalysis {
        duration_ms: room.out_dur, vocal_end_ms: 54_800, tail: Some(tail),
        outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default()
    };
    let mut head = edge(20);
    head.levels[..20].fill(64);
    let b = TrackAnalysis {
        duration_ms: room.in_dur, vocal_end_ms: 50_000, head: Some(head),
        intro_bars: vec![BarProfile::default()], ..TrackAnalysis::default()
    };
    let mix = |a: &TrackAnalysis| {
        let mut m = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 6000, String::new());
        m.out_fade_start_ms = 4800;
        m.in_delay_ms = 4800;
        m.in_fade_start_ms = 4800;
        m.in_fade_end_ms = 5100;
        support(&mut m, a, &b, room);
        assert!(m.out_start_ms + m.out_fade_end_ms >= a.vocal_end_ms);
        m
    };
    let p = mix(&a);
    let enter = p.out_start_ms + p.in_delay_ms;
    assert!((52_000..=52_400).contains(&enter), "quiet line begins at {enter}");
    assert!(enter + 4000 > a.vocal_end_ms);
    assert!(matches!(p.opening, Some(Opening::Lead { window, .. }) if window.start_ms == p.in_delay_ms));
    a.vocals.push(crate::types::VocalSpan { start_ms: 53_000, end_ms: 54_800 });
    assert_eq!(mix(&a).in_delay_ms, 4800);
    a.vocals.clear();
    a.tail.as_mut().unwrap().levels[Edge::LEVELS - 28..].fill(24);
    assert_eq!(mix(&a).in_delay_ms, 4800);
}

#[test]
fn an_exposed_first_line_stays_together_after_the_last_word() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
    let a = TrackAnalysis {
        duration_ms: room.out_dur, vocal_end_ms: 52_000, tail: Some(edge(30)),
        outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default()
    };
    let mut head = edge(20);
    head.levels[..30].fill(68);
    head.levels[18..30].fill(54);
    let mut b = TrackAnalysis {
        duration_ms: room.in_dur, vocal_start_ms: 3600, vocal_end_ms: 50_000, head: Some(head),
        intro_bars: vec![BarProfile::default()], ..TrackAnalysis::default()
    };
    let mut timed = b.clone();
    timed.vocals.push(crate::types::VocalSpan { start_ms: 3600, end_ms: 5100 });
    protect_pickup(&mut timed);
    assert_eq!(timed.vocal_start_ms, 3600);
    protect_pickup(&mut b);
    assert_eq!(b.vocal_start_ms, 0);
    let mut m = super::super::blank(TransitionKind::ReverbWash, 50_000, 0, 4000, String::new());
    m.out_fade_end_ms = 3000;
    m.in_fade_end_ms = 500;
    for (next, limit) in [(&timed, room.max_len), (&b, 5500)] {
        let mut short = m.clone();
        support(&mut short, &a, next, Room { max_len: limit, ..room });
        assert!(!matches!(short.opening, Some(Opening::Lead { .. })));
        assert!(short.duration_ms <= limit);
    }
    support(&mut m, &a, &b, room);
    assert_eq!(m.in_start_ms, 0);
    assert_eq!(m.out_start_ms + m.in_delay_ms, a.vocal_end_ms);
    let Some(Opening::Lead { window, from_db, to_db }) = m.opening else { panic!("{m:?}") };
    assert_eq!((window.start_ms, window.end_ms), (m.in_delay_ms, m.in_delay_ms + 6000));
    assert!(from_db <= 20.0 && from_db > to_db && to_db > 0.0);
    assert!(window.end_ms <= m.duration_ms && m.duration_ms <= room.max_len);
    preroll(&mut m, 500);
    let Some(Opening::Lead { window: shifted, .. }) = m.opening else { panic!() };
    assert_eq!((shifted.start_ms, shifted.end_ms), (window.start_ms + 500, window.end_ms + 500));
}

#[test]
fn a_chord_under_a_voice_releases_before_the_next_hit() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let mut m = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 6800, String::new());
    m.in_fade_end_ms = 1000;
    let b = TrackAnalysis { vocal_start_ms: 2900, vocal_end_ms: 45_000, ..TrackAnalysis::default() };
    let mut data = vec![22; Edge::LEVELS];
    data[..30].fill(60);
    assert!(lead::accent(&m, &Levels { start: 0, data: &data }, &b, room).is_none());
    data[35..40].fill(48);
    let head = Levels { start: 0, data: &data };
    let ride = lead::accent(&m, &head, &b, room).unwrap();
    assert_eq!(ride.approach.unwrap().end_ms, 6000);
    assert!(!ride.outgoing && (-4.0..0.0).contains(&ride.db));
    assert!(ride.window.end_ms <= 7000 && ride.window.end_ms > m.duration_ms);
    m.in_fade_end_ms = 12_000;
    m.duration_ms = 12_000;
    m.fade_curve = FadeCurve::SineSquared;
    assert!(lead::accent(&m, &head, &b, room).is_none());
}

#[test]
fn a_soft_instrument_can_start_under_speech_without_lifting_it_over_the_last_word() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let a = TrackAnalysis {
        duration_ms: room.out_dur, silence_end_ms: 59_000, exit_ms: 40_000, vocal_end_ms: 54_800,
        lufs: -11.0, tail: Some(Edge { levels: vec![70; Edge::LEVELS], ..Edge::default() }),
        outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default()
    };
    let mut head = Edge { levels: vec![36; Edge::LEVELS], ..Edge::default() };
    head.levels[..31].fill(68);
    let mut b = TrackAnalysis {
        duration_ms: room.in_dur, lufs: -15.0, vocal_start_ms: 6100, vocal_end_ms: 55_000,
        head: Some(head), ..TrackAnalysis::default()
    };
    let settings = AutoMixSettings::default();
    let p = quiet_coda(&a, &b, room, &settings).unwrap();
    let last = a.vocal_end_ms - p.out_start_ms;
    assert!(last >= 1500 && p.out_fade_start_ms >= last);
    assert!(matches!(p.opening, Some(Opening::Lead { window, .. }) if window.start_ms >= last));
    assert!(p.out_start_ms + 6200 <= a.silence_end_ms);
    assert!(p.out_start_ms + 6200 > a.vocal_end_ms + 1000 && p.reverb.is_none());
    b.vocal_start_ms = 1200;
    let p = quiet_coda(&a, &b, room, &settings).unwrap();
    assert!(p.out_start_ms >= a.vocal_end_ms);
}

#[test]
fn a_spoken_coda_plays_dry_and_the_next_singer_comes_in_at_a_lower_level() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 6000, slows: None, loose: false, line: None, over: None };
    let edge = |level| Some(Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() });
    let mut a = TrackAnalysis {
        duration_ms: room.out_dur, silence_end_ms: 59_000, exit_ms: 52_000, vocal_end_ms: 50_000,
        lufs: -13.0, tail: edge(68), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default()
    };
    let b = TrackAnalysis {
        duration_ms: room.in_dur, lufs: -12.0, vocal_start_ms: 200, vocal_end_ms: 45_000,
        head: edge(20), ..TrackAnalysis::default()
    };
    let mut s = crate::types::AutoMixSettings::default();
    let m = quiet_coda(&a, &b, room, &s).unwrap();
    assert!(m.out_start_ms > a.vocal_end_ms && m.reverb.is_none());
    assert!(m.in_start_ms <= b.vocal_start_ms && m.in_fade_end_ms <= 500);
    assert!(m.fader_ride.is_some_and(|r| !r.outgoing && r.db < 0.0));
    assert!((2600..=room.max_len).contains(&m.duration_ms));
    s.filter_effects = false;
    assert!(quiet_coda(&a, &b, room, &s).is_none());
    s.filter_effects = true;
    a.gap_ms = 10_000;
    assert!(quiet_coda(&a, &b, room, &s).is_none());
    a.gap_ms = 0;
    a.tail = edge(36);
    assert!(quiet_coda(&a, &b, room, &s).is_none());
}

#[test]
fn moving_the_send_keeps_the_count_in_and_both_sides_of_the_ride_in_sync() {
    let mut m = super::super::blank(TransitionKind::FilterRide, 50_000, 0, 4000, String::new());
    m.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 3000, db: -24.0 });
    m.in_fade_end_ms = 300;
    m.opening = Some(Opening::Pickup { lift_db: 12.0, end_ms: 1500 });
    m.fader_ride = Some(FaderRide {
        approach: Some(Window { start_ms: 1200, end_ms: 1600 }), window: Window { start_ms: 2200, end_ms: 3700 },
        outgoing: false, db: -6.0,
    });
    let mut early = m.clone();
    preroll(&mut early, 1000);
    assert_eq!(early.out_start_ms + early.held_back.unwrap().at_ms, 53_000);
    for at in [0.0, 500.0, 1400.0, 1500.0, 1800.0, 2600.0, 3800.0] {
        assert_eq!(deck_gains(&m)(at), deck_gains(&early)(at + 1000.0));
    }
}

#[test]
fn wait_out_a_sustained_last_note_but_not_a_single_hit() {
    let mut edge = Edge { levels: vec![62; Edge::LEVELS], ..Edge::default() };
    edge.levels[199..206].fill(40);
    let mut a = TrackAnalysis { duration_ms: 60_000, silence_end_ms: 60_000, tail: Some(edge),
        vocal_end_ms: 40_000, ..TrackAnalysis::default() };
    assert_eq!(held_note(&a), Some(41_200));
    a.tail.as_mut().unwrap().levels[200..].fill(62);
    assert_eq!(held_note(&a), None);
}

#[test]
fn lift_only_the_count_in_and_finish_before_the_first_loud_block() {
    let mut blocks = [24; 24];
    blocks[..11].fill(80);
    blocks[3] = 100;
    let head = Levels { start: 0, data: &blocks };
    assert_eq!(count_in(&head, 300, -13.0, true), Some((20.0, 1900)));
    assert_eq!(count_in(&head, 300, -13.0, false), None);
    assert_eq!(count_in(&head, 300, -44.0, true), None);
    // Hiss before a song, or a single click, is not a count-in.
    blocks[3] = 80;
    assert_eq!(count_in(&Levels { start: 0, data: &blocks }, 300, -13.0, true), None);
    blocks[3] = 100;
    blocks[11..].fill(80);
    blocks[11] = 54;
    assert_eq!(count_in(&Levels { start: 0, data: &blocks }, 300, -13.0, true), None);
}

#[test]
fn keep_the_room_only_for_a_rest_with_an_answer() {
    let b = TrackAnalysis { duration_ms: 60_000, ..TrackAnalysis::default() };
    let mut m = super::super::blank(TransitionKind::MixRampFade, 54_000, 0, 6000, String::new());
    let mut blocks = [32; 60];
    blocks[30..].fill(62);
    ring_through_rest(&mut m, &b, &Levels { start: 0, data: &blocks });
    assert_eq!(m.room_tail_ms, 0);
    blocks[35..].fill(32);
    ring_through_rest(&mut m, &b, &Levels { start: 0, data: &blocks });
    assert!((1000..=1600).contains(&m.room_tail_ms));
    m.squeeze(4000);
    assert_eq!(m.room_tail_ms, 0);
}

#[test]
fn start_a_beatless_pickup_on_a_note_but_never_over_a_last_word() {
    let mut tail = Edge { levels: vec![80; Edge::LEVELS], ..Edge::default() };
    tail.levels[192..194].fill(32);
    let mut a = TrackAnalysis { duration_ms: 60_000, tail: Some(tail), ..TrackAnalysis::default() };
    let mut b = TrackAnalysis { head: Some(Edge { levels: vec![80; Edge::LEVELS], ..Edge::default() }), ..TrackAnalysis::default() };
    let start = last_note(&a, &b, 40_000, 0).unwrap();
    assert!((38_000..=38_400).contains(&start));
    a.vocal_end_ms = 39_000;
    assert_eq!(last_note(&a, &b, 40_000, 0), None);
    a.vocal_end_ms = 0;
    b.head.as_mut().unwrap().levels[..3].fill(32);
    assert_eq!(last_note(&a, &b, 40_000, 0), None);
}

#[test]
fn prime_the_room_before_a_fading_chord_but_stay_inside_the_recording() {
    let mut tail = Edge { levels: vec![72; Edge::LEVELS], ..Edge::default() };
    tail.levels[190..195].fill(32);
    let mut a = TrackAnalysis { duration_ms: 60_000, tail: Some(tail), ..TrackAnalysis::default() };
    let b = TrackAnalysis { head: Some(Edge { levels: vec![32; Edge::LEVELS], ..Edge::default() }), ..TrackAnalysis::default() };
    assert_eq!(stop_preroll(&a, &b, 40_000, 0), Some(2400));
    a.silence_start_ms = 38_000;
    assert_eq!(stop_preroll(&a, &b, 40_000, 0), None);
    a.silence_start_ms = 0;
    a.tail.as_mut().unwrap().levels.fill(32);
    assert_eq!(stop_preroll(&a, &b, 40_000, 0), None);
}

#[test]
fn ease_the_band_coming_in_but_leave_a_final_outgoing_accent_alone() {
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
    let mut a = TrackAnalysis { duration_ms: 60_000, tail: Some(edge(64)), ..TrackAnalysis::default() };
    let mut b = TrackAnalysis { head: Some(edge(24)), ..TrackAnalysis::default() };
    let mut m = super::super::blank(TransitionKind::FilterRide, 54_000, 0, 6000, String::new());
    m.in_fade_end_ms = 300;
    let ride = |a: &TrackAnalysis, b: &TrackAnalysis| {
        let head = Levels { start: 0, data: &b.head.as_ref().unwrap().levels };
        ease_rise(&m, &head, &Levels::outro(a).unwrap(), -32.0, b)
    };
    let g = ride(&a, &b).unwrap();
    assert!(!g.outgoing && g.db < -6.0 && g.window.end_ms <= m.duration_ms);
    b.vocal_start_ms = 200;
    b.vocal_end_ms = 5000;
    assert_eq!(ride(&a, &b).unwrap().db, -5.5);
    a.tail.as_mut().unwrap().levels[270..275].fill(28);
    assert_eq!(ride(&a, &b), None);
    a.tail.as_mut().unwrap().levels.fill(64);
    b.head.as_mut().unwrap().levels.fill(64);
    assert_eq!(ride(&a, &b), None);
}

#[test]
fn catch_the_note_before_a_filter_sweep_without_moving_the_music() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let mut levels = [40; Edge::LEVELS];
    levels[250..257].fill(72);
    let tail = Levels { start: 0, data: &levels };
    let a = TrackAnalysis::default();
    let mut m = super::super::blank(TransitionKind::FilterRide, 50_000, 0, 10_000, String::new());
    m.out_fade_start_ms = 3000;
    m.bass_swap = Some(crate::types::BassSwap { at_ms: 4000, len_ms: 1500, cut_hz: 180.0 });
    let initial = m.clone();
    assert!(!prime(&mut m, &tail, &a, Room { max_len: 10_800, ..room }));
    assert_eq!(m, initial);
    assert!(prime(&mut m, &tail, &a, room));
    assert!(m.out_start_ms < 50_000 && m.duration_ms <= room.max_len);
    assert_eq!(m.out_start_ms + m.in_heard_ms(), 50_000);
    assert_eq!(m.out_start_ms + m.out_fade_start_ms, 53_000);
    assert_eq!(m.out_start_ms + m.bass_swap.unwrap().at_ms, 54_000);
    assert_eq!(m.out_start_ms + m.duration_ms, 60_000);
    assert_eq!(m.in_song_ms(m.duration_ms as f64), 10_000.0);
}

#[test]
fn leave_a_quiet_pickup_alone_when_the_previous_chord_stops() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let tail = Levels { start: 0, data: &[24; Edge::LEVELS] };
    let mut levels = [32; Edge::LEVELS];
    levels[..6].fill(96);
    let head = Levels { start: 0, data: &levels };
    let mut m = super::super::blank(TransitionKind::ReverbWash, 59_000, 0, 3000, String::new());
    m.out_fade_end_ms = 300;
    m.in_fade_end_ms = 300;
    let original = m.clone();
    settle(&mut m, &head, &tail, -12.0, &TrackAnalysis::default(), room, false);
    assert_eq!(m, original);
}

#[test]
fn a_wash_can_catch_the_chord_before_a_stop_without_delaying_the_next_song() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let mut levels = [40; Edge::LEVELS];
    let a = TrackAnalysis::default();
    let mut m = super::super::blank(TransitionKind::ReverbWash, 50_000, 0, 6000, String::new());
    m.in_delay_ms = 700;
    m.in_fade_start_ms = 700;
    assert!(!prime(&mut m, &Levels { start: 0, data: &levels }, &a, room));
    levels[252..].fill(76);
    assert!(prime(&mut m, &Levels { start: 0, data: &levels }, &a, room));
    assert_eq!(m.out_start_ms + m.in_heard_ms(), 50_700);
    assert_eq!(m.out_start_ms + m.duration_ms, 56_000);
    assert_eq!(m.out_start_ms, 49_000);
}

#[test]
fn avoid_stacking_a_returning_chord_on_the_opening_fader() {
    let mut m = super::super::blank(TransitionKind::FilterRide, 50_000, 0, 10_000, String::new());
    m.in_fade_end_ms = 2000;
    m.out_fade_start_ms = 3000;
    let mut levels = [48; Edge::LEVELS];
    levels[254..260].fill(72);
    assert!(returning_chord(&m, &Levels { start: 0, data: &levels }, -24.0).is_none());
    levels[260..265].fill(26);
    let ride = returning_chord(&m, &Levels { start: 0, data: &levels }, -24.0).unwrap();
    assert!(ride.outgoing && ride.window.end_ms < m.out_fade_start_ms);
    assert_eq!(ride.db, -4.0);
}

#[test]
fn read_bass_at_the_handoff_on_the_incoming_clock() {
    let mut m = super::super::blank(TransitionKind::BeatMatched, 48_000, 3200, 12_000, String::new());
    m.in_delay_ms = 2000;
    m.bass_swap = Some(crate::types::BassSwap { at_ms: 4200, len_ms: 1200, cut_hz: 180.0 });
    let mut b = TrackAnalysis::default();
    assert_eq!(bass_share(&m, &b), 0.75);
    let mut bass_percent = vec![0; Edge::LEVELS];
    bass_percent[30] = 90;
    bass_percent[31] = u8::MAX;
    b.head = Some(Edge { bass_percent, ..Edge::default() });
    assert_eq!(bass_share(&m, &b), 0.90);
    m.in_start_ms += 200;
    assert_eq!(bass_share(&m, &b), 0.75);
}

#[test]
fn do_not_release_over_the_second_hit_of_a_broken_entrance() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let tail = Levels { start: 0, data: &[80; Edge::LEVELS] };
    let mut levels = [80; Edge::LEVELS];
    levels[42..47].fill(32);
    levels[52..].fill(36);
    let head = Levels { start: 0, data: &levels };
    let mut m = super::super::blank(TransitionKind::MixRampFade, 48_000, 0, 12_000, String::new());
    m.in_fade_end_ms = 8400;
    settle(&mut m, &head, &tail, -40.0, &TrackAnalysis::default(), room, false);
    let ride = m.fader_ride.unwrap();
    assert_eq!(ride.approach.unwrap().end_ms, 8400);
    assert!(ride.window.start_ms > 10_400);
    assert!(ride.window.end_ms > m.duration_ms);
}

#[test]
fn ease_a_boost_after_a_fade_without_burying_a_timed_first_word() {
    let tail = Levels { start: 0, data: &[80; Edge::LEVELS] };
    let head = Levels { start: 0, data: &[44; Edge::LEVELS] };
    let a = TrackAnalysis::default();
    let mut original = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 10_000, String::new());
    original.in_fade_end_ms = 300;
    original.in_gain_db = 8.0;
    let mut fade = original.clone();
    ease_entry(&mut fade, &tail, &head, &a, &TrackAnalysis::default());
    assert_eq!(fade.in_gain_db, 0.0);
    assert!(fade.in_fade_end_ms > 2000);
    let b = TrackAnalysis { vocals: vec![crate::types::VocalSpan { start_ms: 0, end_ms: 1000 }], vocal_end_ms: 1000, ..TrackAnalysis::default() };
    let mut sung = original.clone();
    ease_entry(&mut sung, &tail, &head, &a, &b);
    assert_eq!(sung, original);

    let mut cut = original;
    cut.in_gain_db = -9.0;
    ease_entry(&mut cut, &tail, &head, &a, &TrackAnalysis::default());
    assert_eq!(cut.in_fade_end_ms, 300);
}

#[test]
fn catch_a_fading_last_note_without_moving_a_short_vocal_handoff() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
    let mut tail = Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() };
    tail.levels[250..].fill(64);
    let a = TrackAnalysis { duration_ms: room.out_dur, vocal_end_ms: 50_000, tail: Some(tail), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
    let head = Edge { levels: vec![30; Edge::LEVELS], ..Edge::default() };
    let b = TrackAnalysis { duration_ms: room.in_dur, lufs: -15.0, intro_bars: vec![BarProfile::default()], head: Some(head), ..TrackAnalysis::default() };
    let mut m = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 750, String::new());
    support(&mut m, &a, &b, room);
    assert!(m.out_start_ms < a.vocal_end_ms && m.reverb.is_some_and(|r| r.fill_break));
    assert_eq!(m.out_start_ms + m.in_heard_ms(), a.vocal_end_ms);
    assert_eq!(m.out_start_ms + m.out_fade_end_ms, 50_750);
}

#[test]
fn catch_the_note_before_two_coincident_rests_without_moving_the_pickup() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
    let mut tail = Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
    tail.levels[250..260].fill(72);
    let mut head = Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
    head.levels[..10].fill(80);
    let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(tail), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
    let b = TrackAnalysis { duration_ms: room.in_dur, head: Some(head), intro_bars: vec![BarProfile::default()], lufs: -12.0, ..TrackAnalysis::default() };
    let mut m = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 6000, String::new());
    m.in_fade_end_ms = 300;
    support(&mut m, &a, &b, room);
    assert!(m.out_start_ms < 50_000 && m.reverb.is_some_and(|r| r.fill_break && r.send.start_ms == 0));
    assert_eq!(m.out_start_ms + m.in_heard_ms(), 50_000);
    assert_eq!(m.out_start_ms + m.out_fade_end_ms, 56_000);
    assert!(m.duration_ms <= room.max_len);
}

#[test]
fn keep_the_last_chord_under_a_delayed_pickup_until_the_band_arrives() {
    use crate::types::{BassSwap, MidDip, Tail};
    let mut m = super::super::blank(TransitionKind::MixRampFade, 40_000, 0, 10_000, String::new());
    m.in_delay_ms = 4000;
    m.out_fade_start_ms = 4000;
    m.out_fade_end_ms = 5600;
    m.out_tail = Some(Tail { db: -12.0, end_ms: 8000 });
    m.bass_swap = Some(BassSwap { at_ms: 3200, len_ms: 2000, cut_hz: 180.0 });
    m.mid_dip = Some(MidDip { window: Window { start_ms: 4000, end_ms: 5600 }, db: -6.0, hz: 1000.0, outgoing: true, incoming: true });
    let mut levels = [24; Edge::LEVELS];
    levels[..11].fill(80);
    let head = Levels { start: 0, data: &levels };
    hold_through_pickup(&mut m, &TrackAnalysis::default(), &TrackAnalysis::default(), &head, -13.0);
    assert!(m.out_fade_start_ms > 4000 && (6200..8000).contains(&m.out_fade_end_ms));
    assert_eq!(m.in_delay_ms, 4000);
    assert!(m.bass_swap.unwrap().at_ms > 4000);
    assert!(m.mid_dip.is_none());
}

#[test]
fn let_a_last_beat_entrance_recover_without_extending_the_overlap() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let tail = Levels { start: 0, data: &[60; Edge::LEVELS] };
    let mut levels = [72; Edge::LEVELS];
    levels[58..].fill(24);
    let head = Levels { start: 0, data: &levels };
    let mut m = super::super::blank(TransitionKind::BeatlessBlend, 48_000, 0, 12_000, String::new());
    m.in_fade_end_ms = 8200;
    let mut short = m.clone();
    let b = TrackAnalysis::default();
    settle(&mut m, &head, &tail, -30.0, &b, room, false);
    let ride = m.fader_ride.unwrap();
    assert_eq!(ride.approach.unwrap().end_ms, 11_600);
    assert!(ride.window.start_ms <= 12_000 && (12_550..=14_800).contains(&ride.window.end_ms));
    assert_eq!((m.duration_ms, m.out_start_ms, m.in_start_ms), (12_000, 48_000, 0));
    settle(&mut short, &head, &tail, -30.0, &b, Room { in_dur: 12_000, ..room }, false);
    assert!(short.fader_ride.is_none());
}

#[test]
fn a_long_pickup_can_use_room_after_the_reverb_has_decayed() {
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let a = TrackAnalysis { duration_ms: 60_000, tail: Some(edge(24)), ..TrackAnalysis::default() };
    let mut b = TrackAnalysis { head: Some(edge(24)), lufs: -12.0, ..TrackAnalysis::default() };
    b.head.as_mut().unwrap().levels[..41].fill(72);
    let mut m = super::super::blank(TransitionKind::ReverbWash, 53_000, 0, 7000, String::new());
    m.out_fade_start_ms = 1000;
    m.out_fade_end_ms = 1900;
    m.reverb = Some(Reverb {
        send: Window { start_ms: 0, end_ms: 1800 }, decay_s: 4.5, wet_db: -8.0,
        low_cut_hz: 250.0, freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
    });
    lead_pickup(&mut m, &a, &b, room);
    assert_eq!(m.out_start_ms + m.in_delay_ms + 8200, 54_600);
    let send = m.reverb.unwrap().send;
    assert_eq!((m.out_start_ms + send.start_ms, m.out_start_ms + send.end_ms), (53_000, 54_800));
    assert!(send.end_ms + 2250 <= m.duration_ms && m.duration_ms <= room.max_len);
}

#[test]
fn a_quiet_pickup_can_return_to_the_last_phrases_level() {
    let mut m = super::super::blank(TransitionKind::MixRampFade, 49_000, 0, 11_000, String::new());
    m.out_fade_start_ms = 6000;
    m.in_fade_end_ms = 6000;
    let mut end = [32; Edge::LEVELS];
    end[275..].fill(80);
    let tail = Levels { start: 0, data: &end };
    let hit = |db| {
        let mut start = [80; Edge::LEVELS];
        start[35..].fill(db);
        let head = Levels { start: 0, data: &start };
        late_rise(&m, &head, &tail, -16.0, 0.0)
    };
    assert!(hit(34).is_none());
    assert!(hit(12).is_some());
}

#[test]
fn catch_a_late_band_entrance_and_respect_the_time_left_to_recover() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 9000, slows: None, loose: false, line: None, over: None };
    let tail = Levels { start: 0, data: &[60; Edge::LEVELS] };
    let mut levels = [64; Edge::LEVELS];
    levels[25..].fill(24);
    let head = Levels { start: 0, data: &levels };
    let b = TrackAnalysis::default();
    let mut m = super::super::blank(TransitionKind::BeatlessBlend, 54_000, 0, 6000, String::new());
    m.in_fade_end_ms = 2200;
    let mut fixed = m.clone();
    settle(&mut m, &head, &tail, -30.0, &b, room, false);
    let ride = m.fader_ride.unwrap();
    assert_eq!(ride.approach.unwrap().end_ms, 5000);
    assert!(ride.db < -5.5 && ride.window.start_ms > 5000);
    assert!(ride.window.end_ms <= m.duration_ms && m.duration_ms <= room.max_len);
    assert_eq!(m.out_held_ms(), 6000.0);
    settle(&mut fixed, &head, &tail, -30.0, &b, room, true);
    assert_eq!(fixed.duration_ms, 6000);
    let cut = fixed.fader_ride.unwrap();
    assert!(cut.db > ride.db && cut.window.end_ms <= 6000);
}

#[test]
fn a_long_beat_matched_build_should_not_stack_two_rises() {
    let tail = Levels { start: 0, data: &[64; Edge::LEVELS] };
    let head = Levels { start: 0, data: &[24; Edge::LEVELS] };
    let mut m = super::super::blank(TransitionKind::BeatMatched, 54_000, 0, 6000, String::new());
    m.in_fade_end_ms = 3000;
    assert_eq!(ease_rise(&m, &head, &tail, -32.0, &TrackAnalysis::default()), None);
    m.in_fade_end_ms = 300;
    assert!(ease_rise(&m, &head, &tail, -32.0, &TrackAnalysis::default()).is_some());
}

#[test]
fn a_quiet_pickup_before_the_first_word_needs_more_decay_than_a_loud_one() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
    let edge = Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
    let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge.clone()), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
    let mut b = TrackAnalysis {
        duration_ms: room.in_dur, lufs: -12.0, intro_bars: vec![BarProfile::default()], head: Some(edge),
        vocal_start_ms: 1500, vocal_end_ms: 5000, ..TrackAnalysis::default()
    };
    let mut wash = super::super::blank(TransitionKind::ReverbWash, 57_000, 0, 3000, String::new());
    wash.in_delay_ms = 500;
    wash.in_fade_start_ms = 500;
    wash.in_fade_end_ms = 800;
    wash.out_fade_start_ms = 500;
    wash.out_fade_end_ms = 1000;
    wash.reverb = Some(Reverb {
        send: Window { start_ms: 0, end_ms: 1000 }, decay_s: 1.8, wet_db: -10.0, low_cut_hz: 250.0,
        freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
    });
    let mut busy = wash.clone();
    support(&mut busy, &a, &b, room);
    assert_eq!(busy.reverb.unwrap().decay_s, 1.8);
    b.head.as_mut().unwrap().levels[..9].fill(80);
    support(&mut wash, &a, &b, room);
    assert!(wash.reverb.unwrap().decay_s >= 4.0);
    assert_eq!((wash.in_delay_ms, wash.in_fade_end_ms, wash.duration_ms), (500, 800, 3000));
}

#[test]
fn ease_a_loud_entry_after_a_solo_but_keep_the_first_word() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
    let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge(80)), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
    let mut b = TrackAnalysis { duration_ms: room.in_dur, lufs: -12.0, intro_bars: vec![BarProfile::default()], head: Some(edge(24)), ..TrackAnalysis::default() };
    let mut original = super::super::blank(TransitionKind::ReverbWash, 56_000, 0, 4000, String::new());
    original.in_fade_end_ms = 300;
    let mut m = original.clone();
    support(&mut m, &a, &b, room);
    assert!(m.in_fade_end_ms >= 1800);
    assert_eq!(m.fade_curve, FadeCurve::SineSquared);
    assert_eq!((m.out_start_ms, m.in_start_ms), (56_000, 0));

    b.vocal_start_ms = 400;
    b.vocal_end_ms = 5000;
    let mut voice = original.clone();
    support(&mut voice, &a, &b, room);
    assert_eq!(voice.in_fade_end_ms, original.in_fade_end_ms);
    assert_eq!(voice.fade_curve, original.fade_curve);
}

#[test]
fn give_a_held_last_note_time_to_fall_into_a_quiet_intro() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
    let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge(20)), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
    let b = TrackAnalysis { duration_ms: room.in_dur, lufs: -32.0, intro_bars: vec![BarProfile::default()], head: Some(edge(64)), ..TrackAnalysis::default() };
    let mut m = super::super::blank(TransitionKind::MixRampFade, 56_000, 0, 4000, String::new());
    m.out_fade_start_ms = 3700;
    m.reverb = Some(Reverb {
        send: Window { start_ms: 0, end_ms: 4000 }, decay_s: 6.0, wet_db: 0.0, freeze_ms: 0, fill_break: true,
        low_cut_hz: 250.0, phrase_db: None, landing_db: None,
    });
    let mut locked = TransitionPlan { kind: TransitionKind::BeatMatched, ..m.clone() };
    support(&mut m, &a, &b, room);
    assert!(m.duration_ms >= 6000 && m.duration_ms <= room.max_len);
    assert_eq!(m.out_held_ms(), 4000.0);
    assert_eq!((m.out_fade_start_ms, m.out_fade_end_ms), (3700, 4000));
    assert_eq!(m.reverb.unwrap().landing_db, Some(-32.0));
    let mut sung = locked.clone();
    support(&mut locked, &a, &b, room);
    assert_eq!(locked.duration_ms, 4000);
    assert!(locked.fader_ride.unwrap().outgoing);

    let line = crate::types::VocalSpan { start_ms: 57_000, end_ms: 59_700 };
    let singer = TrackAnalysis { vocal_start_ms: line.start_ms, vocal_end_ms: line.end_ms, vocals: vec![line], ..a };
    support(&mut sung, &singer, &b, room);
    assert_eq!(sung.fader_ride, None, "preserve the timed last line");
    assert_eq!(sung.out_fade_start_ms, 3700);
    assert!(sung.reverb.unwrap().fill_break);
}

#[test]
fn let_a_pickup_ring_through_a_second_rest_before_releasing_the_return() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 9000, slows: None, loose: false, line: None, over: None };
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
    let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge(32)), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
    let mut b = TrackAnalysis { duration_ms: room.in_dur, lufs: -20.0, intro_bars: vec![BarProfile::default()], head: Some(edge(40)), ..TrackAnalysis::default() };
    b.head.as_mut().unwrap().levels[32..38].fill(120);
    let mut m = super::super::blank(TransitionKind::ReverbWash, 54_000, 0, 6000, String::new());
    m.reverb = Some(Reverb {
        send: Window { start_ms: 0, end_ms: 5000 }, decay_s: 6.0, wet_db: 0.0, freeze_ms: 0, fill_break: true,
        low_cut_hz: 250.0, phrase_db: None, landing_db: None,
    });
    m.out_fade_end_ms = 4800;
    m.in_fade_end_ms = 1000;
    support(&mut m, &a, &b, room);
    assert!(m.duration_ms >= 8000 && m.duration_ms <= room.max_len, "{}", m.duration_ms);
    assert_eq!(m.out_held_ms(), 4800.0);
    assert_eq!(m.reverb.unwrap().send.end_ms, 5000);
}

#[test]
fn wait_for_the_band_after_a_pickup_without_moving_either_cue() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
    let edge = Edge { levels: vec![30; Edge::LEVELS], ..Edge::default() };
    let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge.clone()), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
    let mut b = TrackAnalysis { duration_ms: room.in_dur, lufs: -15.0, intro_bars: vec![BarProfile::default()], head: Some(edge), ..TrackAnalysis::default() };
    let original = super::super::blank(TransitionKind::MixRampFade, 54_000, 0, 6000, String::new());
    let mut m = original.clone();
    support(&mut m, &a, &b, room);
    assert_eq!(m, original, "two steady decks need no fill");

    let levels = &mut b.head.as_mut().unwrap().levels;
    levels[25..35].fill(120);
    levels[30] = 30; // One hit at 6 s, then another rest until 7 s.
    support(&mut m, &a, &b, room);
    // The first window containing the downbeat starts at 6.8 s.
    assert!((7500..=7800).contains(&m.duration_ms));
    assert_eq!(m.out_held_ms(), original.out_held_ms());
    assert_eq!((m.out_start_ms, m.in_start_ms), (54_000, 0));
    assert_eq!((m.out_fade_end_ms, m.in_fade_end_ms), (6000, 6000));
    assert!(m.reverb.unwrap().fill_break);

    let mut limited = original.clone();
    support(&mut limited, &a, &b, Room { max_len: 6500, ..room });
    assert!(limited.duration_ms <= 6500);
    let mut locked = TransitionPlan { kind: TransitionKind::BeatMatched, ..original };
    support(&mut locked, &a, &b, room);
    assert_eq!(locked.duration_ms, 6000);
}

/// A mix of 20 s on one beat, the bass changing hands at 12 s, of an old song whose middle and highs are at `old` (half
/// dB under full scale) with a next one at `new`.
fn under(old: u8, new: u8) -> (TransitionPlan, TrackAnalysis, TrackAnalysis) {
    let edge = |l: u8| Some(Edge { levels: vec![l; Edge::LEVELS], mids: vec![l; Edge::LEVELS], highs: vec![l; Edge::LEVELS], ..Edge::default() });
    let song = |l| TrackAnalysis { duration_ms: 60_000, head: edge(l), tail: edge(l), ..TrackAnalysis::default() };
    let mut m = super::super::blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
    (m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (500, 14_000, 20_000);
    m.bass_swap = Some(crate::types::BassSwap { at_ms: 12_000, len_ms: 500, cut_hz: 180.0 });
    (m, song(old), song(new))
}

#[test]
fn let_a_shout_ring_before_the_first_exposed_word() {
    use crate::types::{Beat, Sweep, VocalSpan};
    let (mut m, mut a, mut b) = under(28, 36);
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 20_000, slows: None, loose: false, line: None, over: None };
    (a.bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (120.0, 120.0, 120.0, -14.0, -14.0);
    (a.vocal_end_ms, a.silence_end_ms, a.stop_ms) = (55_900, 58_000, 56_200);
    (b.vocal_start_ms, b.vocal_end_ms) = (2_200, 46_000);
    let beats = |at: i64| (0..35).map(|i| Beat { at_ms: at + 500 * i, sure: true, downbeat: i % 4 == 0 }).collect();
    a.outro_beats = beats(40_000);
    b.intro_beats = beats(0);
    a.tail.as_mut().unwrap().parts = sung_parts(228..281);
    let head = b.head.as_mut().unwrap();
    head.parts = sung_parts(11..120);
    head.parts[..2 * Edge::LEVELS].fill(140);
    head.levels[..11].fill(84);
    m.duration_ms = 16_000;
    m.out_fade_start_ms = 15_700;
    m.out_fade_end_ms = 16_000;
    m.bass_swap = Some(BassSwap { at_ms: 14_000, len_ms: 2_000, cut_hz: 180.0 });
    m.low_pass = Some(Sweep { start_ms: 15_000, end_ms: 16_000, from_hz: 18_000.0, to_hz: 6_000.0 });
    m.vocal_duck = Some(VocalDuck { until_ms: 16_000, release_ms: 1_200, db: -7.0, hz: 1_000.0 });
    let play = |m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis| {
        let mut q = m.clone();
        finish_response(&mut q, a, b, room);
        q
    };
    // The first line is already gone by the time the fader opens.
    (m.in_fade_start_ms, m.in_fade_end_ms) = (12_000, 14_000);
    let q = play(&m, &a, &b);
    assert!(q.wall_of_in_song(2_200.0) >= 16_200.0);
    assert!(q.out_fade_end_ms >= 16_200 && q.reverb.is_some() && q.vocal_duck.is_none());
    assert_eq!(q.in_start_ms, m.in_start_ms);
    assert_eq!(q.bass_swap, m.bass_swap);

    // A timed line can end before the recorded vowel. A single
    // extra bar would still put the new voice under the old one.
    a.stop_ms = 0;
    a.vocals.push(VocalSpan { start_ms: 48_000, end_ms: 55_900 });
    a.tail.as_mut().unwrap().parts = sung_parts(228..284);
    b.vocal_start_ms = 10_000;
    b.head.as_mut().unwrap().parts = sung_parts(50..120);
    b.head.as_mut().unwrap().parts[..2 * Edge::LEVELS].fill(140);
    (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (4_000, 4_000, 9_000);
    let q = play(&m, &a, &b);
    assert_eq!(q.in_delay_ms, 8_000);
    assert!(q.out_fade_end_ms >= 16_800 && q.reverb.is_some());
    b.head.as_mut().unwrap().parts[..55].fill(20);
    assert_eq!(play(&m, &a, &b), m, "leave a locked drum beat alone");
}

#[test]
fn trade_drums_at_the_band_entrance_before_the_refrain_fades() {
    use crate::types::{Sweep, Tail};
    let (mut m, mut a, mut b) = under(28, 54);
    (a.bpm, b.bpm, b.lufs) = (120.0, 120.0, -14.0);
    (a.exit_ms, a.vocal_end_ms, a.silence_end_ms) = (55_000, 56_000, 60_000);
    a.tail.as_mut().unwrap().levels[285..].fill(64);
    b.intro_end_ms = 12_500;
    let window = Window { start_ms: 10_000, end_ms: 12_500 };
    m.fader_ride = Some(FaderRide { window, db: 4.0, outgoing: false, approach: None });
    m.low_pass = Some(Sweep { start_ms: 12_000, end_ms: 18_000, from_hz: 18_000.0, to_hz: 800.0 });
    m.out_tail = Some(Tail { db: -9.0, end_ms: 20_000 });
    m.out_eq = Some(DeckEq::default());
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 20_000, slows: None, loose: false, line: None, over: None };
    let mut late = m.clone();
    late.out_start_ms += 4_000;
    b.head.as_mut().unwrap().levels[63..68].fill(28);
    assert_eq!(late_band(&late, &a, &b), 0.0, "one crash is not a section change");
    b.head.as_mut().unwrap().levels[68..].fill(28);
    assert!(late_band(&late, &a, &b) > 0.5);
    assert_eq!(late_band(&m, &a, &b), 0.0);
    let before = m.clone();
    b.vocal_start_ms = 12_800;
    b.vocal_end_ms = 50_000;
    finish_response(&mut m, &a, &b, room);
    assert_eq!(m.low_pass, before.low_pass, "leave a sung opening alone");
    b.vocal_start_ms = 24_000;
    finish_response(&mut m, &a, &b, room);
    assert_eq!((m.out_fade_start_ms, m.out_fade_end_ms), (14_000, 16_500));
    assert!(m.out_tail.is_none() && m.low_pass.is_none());
    assert_eq!(m.bass_swap, before.bass_swap);
    assert_eq!(m.in_song_ms(12_500.0), before.in_song_ms(12_500.0));
}

#[test]
fn a_loud_next_song_comes_in_from_under_a_quiet_one() {
    let (mut m, a, b) = under(48, 28);
    let loud = rises_db(&m, &a, &b);
    assert!(loud > 5.0 && !RunUp::of(&m, &a, &b, false).unwrap().hear(&m).under, "{loud}");
    come_under(&mut m, &a, &b);
    assert!(m.in_fade_end_ms >= 6_000 && m.fader_ride.is_some_and(|r| r.db < 0.0 && !r.outgoing), "{:?}", m.fader_ride);
    assert!(m.fader_ride.unwrap().db >= UNDER_MOST_DB - 1.0, "never gone");
    assert!(m.highs_in.is_some_and(|h| h.db < 0.0 && h.at_ms + h.len_ms == 12_000), "its highs are back as it takes over");
    let left = rises_db(&m, &a, &b);
    assert!(left < loud - 3.0, "{left} dB of {loud}");
}

#[test]
fn a_verse_can_rise_after_the_last_word_during_the_run_up() {
    let (mut m, mut a, mut b) = under(28, 24);
    (a.bpm, b.bpm, a.lufs, b.lufs) = (120.0, 120.0, -14.0, -12.0);
    a.vocal_end_ms = 41_300;
    a.outro_bars = (0..6).map(|i| BarProfile {
        start_ms: 40_000 + i * 2_000, voice: if i == 0 || i == 5 { 0.7 } else { 0.0 }, ..BarProfile::default()
    }).collect();
    (b.vocal_start_ms, b.vocal_end_ms) = (1_500, 48_000);
    let mut parts = vec![180; 4 * Edge::LEVELS];
    parts[3 * Edge::LEVELS + 7..].fill(28);
    b.head.as_mut().unwrap().parts = parts;
    m.fade_curve = FadeCurve::SineSquared;
    m.in_fade_end_ms = 6_000;
    m.vocal_duck = Some(VocalDuck { until_ms: 12_500, release_ms: 1_000, db: -7.0, hz: 1000.0 });
    assert!(under_fader(&m, &b, false) > 9.0, "the mid cut keeps the singer down past the fade");
    let mut clear = m.clone();
    verse_over_beat(&mut clear, &a, &b);
    assert_eq!(clear.in_fade_end_ms, b.vocal_start_ms);
    assert!(clear.vocal_duck.is_none() && clear.out_eq.is_some());
    assert_eq!(under_fader(&clear, &b, false), 0.0);
    m.vocal_duck = None;
    assert!((1.6..2.0).contains(&under_fader(&m, &b, false)), "the fader alone still costs words");
    assert!(!room_for_verse(&m, &a, &b, 1_000.0, 10_500.0), "the previous singer is still there");
    a.outro_bars[2].voice = 0.5;
    assert!(!room_for_verse(&m, &a, &b, 1_500.0, 10_500.0), "another line in the middle");
    a.outro_bars.clear();
    assert!(!room_for_verse(&m, &a, &b, 1_500.0, 10_500.0), "missing bars give no evidence of a rest");
}

#[test]
fn move_the_pickup_by_whole_bars_when_the_riser_would_bury_the_line_after_the_drop() {
    use super::super::warp;
    use crate::types::{Beat, NoiseSweep, Sweep};

    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, b.bpm, a.lufs, b.lufs) = (120.0, 120.0, -14.0, -14.0);
    let beats = |at: i64| (0i64..=40).map(|i| Beat { at_ms: at + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
    a.outro_beats = beats(40_000);
    b.intro_beats = beats(0);
    a.tail.as_mut().unwrap().parts = sung_parts(200..210);
    b.head.as_mut().unwrap().parts = sung_parts(38..120);
    (b.vocal_start_ms, b.vocal_end_ms, b.drop_ms) = (7_800, 40_000, 8_000);
    m.in_fade_end_ms = 4_000;
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    m.fader_ride = Some(FaderRide {
        window: Window { start_ms: 8_500, end_ms: 11_500 }, db: -9.0, outgoing: false, approach: None,
    });
    let window = Window { start_ms: 4_000, end_ms: 8_000 };
    m.high_pass = Some(Sweep { start_ms: 4_000, end_ms: 8_000, from_hz: 40.0, to_hz: 300.0 });
    m.low_pass = Some(Sweep { start_ms: 8_000, end_ms: 20_000, from_hz: 18_000.0, to_hz: 800.0 });
    m.noise = Some(NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| {
        let mut q = m.clone();
        clear_riser(&mut q, a, b, a.duration_ms, DJ_DRIFT_LIMIT);
        q
    };
    let q = play(&a, &b);
    assert_eq!(q.in_delay_ms, 4_000);
    assert_eq!(q.in_delay_ms + b.drop_ms, 12_000);
    assert_eq!(q.bass_swap, m.bass_swap);
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
    assert!(q.fader_ride.is_none() && q.noise.is_none());
    a.vocal_end_ms = 52_500;
    assert_eq!(play(&a, &b), m, "the old singer has another line");
    a.vocal_end_ms = 0;
    for x in &mut b.intro_beats { x.at_ms += 140; }
    assert_eq!(play(&a, &b), m, "the new pickup falls off the old beat");
}

#[test]
fn replay_the_riff_when_a_tempo_change_would_hide_the_first_line() {
    use super::super::{ear, warp};
    use crate::types::{Beat, Glide};

    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, b.bpm, a.lufs, b.lufs) = (125.0, 120.0, -14.0, -14.0);
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
    (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 2_000, 2_000, 8_000);
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    let window = Window { start_ms: 8_500, end_ms: 11_500 };
    m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
    a.outro_beats = (4..=40).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: true }).collect();
    b.intro_beats = (0..=40).map(|i| Beat { at_ms: 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
    a.tail.as_mut().unwrap().parts = sung_parts(195..226);
    b.head.as_mut().unwrap().parts = sung_parts(10..110);
    (b.vocal_start_ms, b.vocal_end_ms) = (2_000, 30_000);
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| opening_line(&m, a, b, &ear::Ear::of(a, b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&a, &b).unwrap();
    assert_eq!((q.in_start_ms, q.in_delay_ms), (0, 6_000));
    assert_eq!(q.wall_of_in_song(b.vocal_start_ms as f64), 8_000.0);
    assert!(q.in_fade_end_ms <= 8_000 && q.out_eq.is_some());
    assert_eq!((q.out_glide, q.bass_swap), (m.out_glide, m.bass_swap));
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
    b.head.as_mut().unwrap().parts = sung_parts(10..13);
    assert!(play(&a, &b).is_none(), "a short tag");
    b.head.as_mut().unwrap().parts = sung_parts(10..110);
    a.tail.as_mut().unwrap().parts = sung_parts(200..298);
    assert!(play(&a, &b).is_none(), "another singer still leads");
    a.tail.as_mut().unwrap().parts = sung_parts(195..226);
    b.intro_beats.clear();
    assert!(play(&a, &b).is_none(), "no measured beat to follow");
}

#[test]
fn answer_the_last_two_hits_without_losing_the_first_word_to_a_hold() {
    use super::super::ear;
    use crate::types::Beat;
    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (120.0, 120.0, 120.0, -14.0, -14.0);
    (m.in_start_ms, m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (1_200, 2_000, 4_000, 8_000);
    m.bass_swap = Some(BassSwap { at_ms: 2_000, len_ms: 2_000, cut_hz: 180.0 });
    m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 6_500, db: -60.0 });
    a.outro_beats = (-2..=7).map(|i| Beat { at_ms: 40_000 + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
    b.intro_beats = (0..=40).map(|i| Beat { at_ms: 200 + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
    a.tail.as_mut().unwrap().parts = sung_parts(165..205);
    b.head.as_mut().unwrap().parts = sung_parts(8..100);
    (b.silence_start_ms, b.vocal_start_ms, b.vocal_end_ms) = (100, 1_580, 58_000);
    let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&a).unwrap();
    assert_eq!((q.in_start_ms, q.in_delay_ms, q.held_back), (100, 2_900, None));
    assert!(q.in_fade_end_ms as f64 <= q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64));
    assert!(q.bass_swap.unwrap().at_ms >= q.in_delay_ms);
    a.outro_beats.last_mut().unwrap().at_ms += 150;
    assert!(play(&a).is_none(), "a slowing drummer would flam against the new pickup");
}

#[test]
fn let_a_drumless_line_clear_the_returning_kit() {
    let (mut m, mut a, mut b) = under(28, 34);
    (a.bpm, b.bpm, b.intro_bpm) = (120.0, 120.0, 120.0);
    (a.lufs, b.lufs) = (-14.0, -14.0);
    a.tail.as_mut().unwrap().parts = sung_parts(200..220);
    a.tail.as_mut().unwrap().parts[235..260].fill(26);
    a.tail.as_mut().unwrap().parts[Edge::LEVELS + 235..Edge::LEVELS + 260].fill(28);
    (b.vocal_start_ms, b.vocal_end_ms) = (5_000, 30_000);
    b.head.as_mut().unwrap().parts = sung_parts(25..120);
    b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(120);
    m.in_fade_end_ms = 6_000;
    m.out_unsung_from_ms = Some(44_000);
    let play = |m: &TransitionPlan, b: &TrackAnalysis| {
        opening_line(m, &a, b, &super::super::ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT)
    };
    let q = play(&m, &b).unwrap();
    assert!(q.in_fade_end_ms < b.vocal_start_ms);
    assert!(q.fader_ride.unwrap().db > 0.0 && q.out_eq.unwrap().mid.unwrap().db < 0.0);
    assert_eq!((q.in_start_ms, q.in_delay_ms, q.bass_swap), (m.in_start_ms, m.in_delay_ms, m.bass_swap));
    assert!(q.out_eq.unwrap().low.is_none());
    let mut long = m.clone();
    long.bass_swap.as_mut().unwrap().at_ms = 22_000;
    (long.out_fade_start_ms, long.out_fade_end_ms, long.duration_ms) = (22_500, 25_000, 25_000);
    let q = play(&long, &b).unwrap();
    assert!(q.out_eq.unwrap().low.unwrap().db < 0.0);
    assert_eq!(q.fader_ride.unwrap().window.end_ms, q.bass_swap.unwrap().at_ms);
    m.out_unsung_from_ms = Some(46_000);
    assert!(play(&m, &b).is_none(), "the previous singer still needs the space");
    m.out_unsung_from_ms = Some(44_000);
    b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(25);
    assert!(play(&m, &b).is_none(), "the new band is already loud");
}

#[test]
fn play_the_first_line_at_full_level_when_only_the_backing_is_left() {
    use super::super::{ear, warp};
    use crate::types::Beat;
    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, b.bpm, a.lufs, b.lufs) = (120.0, 120.0, -14.0, -14.0);
    (m.in_start_ms, m.in_fade_end_ms) = (1_500, 6_000);
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    let window = Window { start_ms: 8_500, end_ms: 11_500 };
    m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
    a.outro_beats = (0..=40).map(|i| Beat { at_ms: 40_000 + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
    b.intro_beats = (0..=40).map(|i| Beat { at_ms: 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
    a.tail.as_mut().unwrap().parts = sung_parts(200..300);
    a.vocal_end_ms = 60_000;
    b.head.as_mut().unwrap().parts = sung_parts(10..120);
    (b.vocal_start_ms, b.vocal_end_ms) = (2_000, 30_000);
    let play = |m: &TransitionPlan| opening_line(m, &a, &b, &ear::Ear::of(&a, &b).unwrap(), DJ_DRIFT_LIMIT);
    assert!(play(&m).is_none());
    m.out_unsung_from_ms = Some(42_000);
    let q = play(&m).unwrap();
    let line = q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64);
    assert!(line >= q.in_fade_end_ms as f64 && !q.out_sung(line));
    assert!(q.fader_ride.is_none_or(|r| r.db >= -3.0));
    assert_eq!((q.bass_swap, q.out_unsung_from_ms), (m.bass_swap, m.out_unsung_from_ms));
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));

    // When the band plays on alone, a riser can make room for a
    // full entrance on the original clock. A tail can prevent that.
    use crate::types::{NoiseSweep, Sweep, Tail};
    a.vocal_end_ms = 38_000;
    a.silence_end_ms = 60_000;
    a.tail.as_mut().unwrap().parts = sung_parts(0..0);
    m.out_unsung_from_ms = None;
    m.noise = Some(NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
    m.low_pass = Some(Sweep { start_ms: 10_000, end_ms: 16_000, from_hz: 18_000.0, to_hz: 900.0 });
    m.high_pass = Some(Sweep { start_ms: 8_000, end_ms: 12_000, from_hz: 40.0, to_hz: 300.0 });
    let play = |m: &TransitionPlan| opening_line(m, &a, &b, &ear::Ear::of(&a, &b).unwrap(), DJ_DRIFT_LIMIT);
    assert!(play(&m).is_none());
    m.out_tail = Some(Tail { db: -9.0, end_ms: 20_000 });
    let q = play(&m).unwrap();
    assert!(q.in_delay_ms > 0 && q.noise.is_none());
    assert!(q.fader_ride.is_none_or(|r| r.db >= -3.0));
}

fn steady_pair() -> (TransitionPlan, TrackAnalysis, TrackAnalysis) {
    use crate::types::Beat;
    let (m, mut a, mut b) = under(28, 28);
    let grid = |from: i64| (0..=40).map(|i| Beat { at_ms: from + 500 * i, sure: true, downbeat: i % 4 == 0 }).collect();
    (a.bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (120.0, 120.0, 120.0, -14.0, -14.0);
    a.outro_beats = grid(40_000);
    b.intro_beats = grid(0);
    (m, a, b)
}

#[test]
fn let_the_guitar_intro_open_the_fader_before_the_first_word() {
    use super::super::{ear, warp};
    use crate::types::{Glide, VocalSpan};
    let (mut m, mut a, mut b) = steady_pair();
    a.tail.as_mut().unwrap().parts = sung_parts(0..120);
    a.vocal_end_ms = 24_000;
    b.head.as_mut().unwrap().parts = sung_parts(31..120);
    (b.vocal_start_ms, b.vocal_end_ms, b.drop_ms) = (6_200, 30_000, 18_000);
    b.vocals.push(VocalSpan { start_ms: 6_200, end_ms: 24_000 });
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 4_000 }, to: 1.0 });
    (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (6_000, 4_000, 4_000, 10_000);
    m.vocal_duck = Some(VocalDuck { until_ms: 12_500, release_ms: 1_200, db: -7.0, hz: 1_000.0 });
    let play = |m: &TransitionPlan, b: &TrackAnalysis| opening_line(m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&m, &b).expect("a verse was buried under an instrumental ending");
    assert!(q.in_start_ms < m.in_start_ms && q.vocal_duck.is_none());
    assert_eq!(q.bass_swap, m.bass_swap);
    let line = q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64).round() as i64;
    assert!(q.in_fade_end_ms <= line);
    assert_eq!(q.out_eq.unwrap().mid.unwrap().window.end_ms, line);
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_500.0));
    // A shorter handoff can already release the old band on the
    // bass change. Keep that opening instead of extending the solo.
    let mut shorter = m.clone();
    let window = Window { start_ms: 9_000, end_ms: 12_000 };
    shorter.noise = Some(crate::types::NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
    shorter.fader_ride = Some(crate::types::FaderRide { window, db: -9.0, outgoing: false, approach: None });
    shorter.high_pass = Some(crate::types::Sweep { start_ms: 9_000, end_ms: 12_000, from_hz: 40.0, to_hz: 300.0 });
    shorter.low_pass = Some(super::super::low_pass(12_500, 20_000, 800.0));
    assert!(play(&shorter, &b).is_none());
    open_verse(&mut shorter, &a, &b, a.duration_ms);
    assert!(shorter.in_fade_end_ms <= 4_200 && shorter.out_fade_end_ms == 12_500);
    m.in_fade_end_ms = 4_100;
    assert!(play(&m, &b).is_none(), "the fader is already up");
    m.in_fade_end_ms = 10_000;
    b.head.as_mut().unwrap().parts = sung_parts(1..120);
    assert!(play(&m, &b).is_none(), "no instrumental lead-in");
}

#[test]
fn leave_a_live_ending_before_the_drums_pull_away() {
    use super::super::{ear, warp};
    use crate::types::{Glide, Tail, VocalSpan};
    let (mut m, mut a, mut b) = steady_pair();
    a.tail.as_mut().unwrap().parts = sung_parts(0..120);
    (a.vocal_end_ms, a.exit_ms, a.silence_end_ms) = (24_000, 56_000, 60_000);
    for beat in &mut a.outro_beats {
        if beat.at_ms > a.exit_ms { beat.at_ms += (beat.at_ms - a.exit_ms) / 6; }
    }
    b.head.as_mut().unwrap().parts = sung_parts(31..120);
    (b.vocal_start_ms, b.vocal_end_ms, b.drop_ms) = (6_200, 30_000, 18_000);
    b.vocals.push(VocalSpan { start_ms: 6_200, end_ms: 24_000 });
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 4_000 }, to: 1.0 });
    m.out_tail = Some(Tail { db: -12.0, end_ms: 20_000 });
    m.out_fade_end_ms = 19_000;
    m.low_pass = Some(super::super::low_pass(14_000, 19_000, 800.0));
    (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (6_000, 4_000, 4_000, 10_000);
    let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&a).expect("a full verse over the beats that still line up");
    assert_eq!(q.out_start_ms + q.out_fade_end_ms, a.exit_ms);
    assert!(q.out_tail.is_none() && q.low_pass.unwrap().end_ms == q.duration_ms);
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_500.0));
    a.exit_ms = 0;
    assert!(play(&a).is_none(), "no measured exit before the slowdown");
}

#[test]
fn place_an_immediate_chorus_on_the_downbeat_after_the_last_line() {
    use super::super::{ear, warp};
    use crate::types::VocalSpan;
    let (mut m, mut a, mut b) = steady_pair();
    a.tail.as_mut().unwrap().parts = sung_parts(240..258);
    a.vocal_end_ms = 51_600;
    a.vocals.push(VocalSpan { start_ms: 48_000, end_ms: 51_600 });
    b.intro_beats.remove(0); // Three pickup beats before the first downbeat.
    b.head.as_mut().unwrap().parts = sung_parts(12..120);
    (b.vocal_start_ms, b.vocal_end_ms) = (2_400, 30_000);
    b.vocals.push(VocalSpan { start_ms: 2_400, end_ms: 21_000 });
    (m.in_start_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 4_000, 6_000);
    m.bass_swap = Some(BassSwap { at_ms: 6_000, len_ms: 2_000, cut_hz: 180.0 });
    // The original curve steered around hits in another part of the recording.
    m.in_rates = [(0.0, 1.0), (9_000.0, 1.0), (13_000.0, 1.03), (16_000.0, 1.04), (20_000.0, 1.0)]
        .map(|(at_ms, speed)| crate::types::Rate { at_ms, speed }).to_vec();
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| opening_line(&m, a, b, &ear::Ear::of(a, b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&a, &b).expect("keep the first bar of the chorus");
    let enters = q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64);
    assert!((11_600.0..13_000.0).contains(&enters));
    assert!(q.in_fade_end_ms as f64 <= enters && q.out_fade_end_ms >= 11_600);
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
    a.outro_beats.retain(|beat| beat.at_ms < a.vocal_end_ms);
    assert!(play(&a, &b).is_none(), "no recorded downbeat to land on");
}

#[test]
fn let_a_drumless_verse_in_before_the_kick_without_moving_the_drop() {
    use super::super::ear;
    use crate::types::{Glide, Tail};
    let (mut m, mut a, mut b) = steady_pair();
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
    m.out_unsung_from_ms = Some(44_200);
    m.out_tail = Some(Tail { db: -12.0, end_ms: 20_000 });
    m.out_fade_end_ms = 16_000;
    (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 2_000, 8_000);
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    let window = Window { start_ms: 8_500, end_ms: 11_500 };
    m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
    a.vocal_end_ms = 55_000;
    a.tail.as_mut().unwrap().parts = sung_parts(200..213);
    a.tail.as_mut().unwrap().parts[255..Edge::LEVELS].fill(160);
    b.head.as_mut().unwrap().parts = sung_parts(10..120);
    b.head.as_mut().unwrap().parts[..50].fill(160);
    (b.vocal_start_ms, b.vocal_end_ms, b.drop_ms) = (2_000, 30_000, 10_000);
    let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&a).unwrap();
    assert_eq!((q.in_start_ms, q.in_delay_ms, q.out_glide, q.bass_swap), (m.in_start_ms, m.in_delay_ms, m.out_glide, m.bass_swap));
    assert!(q.in_fade_end_ms < q.wall_of_in_song(b.vocal_start_ms as f64) as i64);
    assert!(q.fader_ride.is_none() && q.out_eq.unwrap().mid.unwrap().db < 0.0);
    a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + 216..].fill(22);
    assert!(play(&a).is_none(), "the old singer is still audible");
}

#[test]
fn let_the_riff_lead_into_a_sung_drop_after_the_last_drum() {
    use super::super::{ear, warp};
    use crate::types::{Glide, Sweep};
    let (mut m, mut a, mut b) = steady_pair();
    a.exit_ms = 52_000;
    a.vocal_end_ms = a.exit_ms;
    a.outro_beats.truncate(25);
    let mut tail = sung_parts(195..260);
    tail[260..Edge::LEVELS].fill(160);
    a.tail.as_mut().unwrap().parts = tail;
    (b.intro_end_ms, b.vocal_start_ms, b.drop_ms, b.vocal_end_ms) = (2_000, 10_000, 10_000, 38_000);
    b.head.as_mut().unwrap().parts = sung_parts(50..120);
    (m.in_start_ms, m.in_delay_ms) = (6_000, 8_000);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (10_000, 11_800);
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 8_000 }, to: 1.0 });
    m.low_pass = Some(Sweep { start_ms: 12_000, end_ms: 20_000, from_hz: 18_000.0, to_hz: 800.0 });
    m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 11_500, at_ms: 12_900, db: -60.0 });
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| opening_line(&m, a, b, &ear::Ear::of(a, b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&a, &b).unwrap();
    assert_eq!((q.in_start_ms, q.in_delay_ms), (2_000, 8_000));
    assert!(q.held_back.is_none() && q.out_fade_end_ms == 16_000);
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
    b.intro_end_ms += 300;
    assert!(play(&a, &b).is_none(), "the pickup is off the shared beat");
    b.intro_end_ms -= 300;
    a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(24);
    assert!(play(&a, &b).is_none(), "the old kit keeps playing");
}

#[test]
fn ease_the_band_off_a_stop_under_the_first_line_but_keep_the_last_word() {
    let mut a = TrackAnalysis {
        duration_ms: 60_000, bpm: 120.0, stop_ms: 56_200, mixramp_end_ms: 59_000,
        vocal_end_ms: 54_100, ..Default::default()
    };
    let mut b = TrackAnalysis { vocal_start_ms: 3_100, vocal_end_ms: 45_000, ..Default::default() };
    let mut m = super::super::blank(TransitionKind::BeatMatched, 52_000, 0, 8_000, String::new());
    m.in_delay_ms = 2_000;
    (m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 4_000);
    (m.out_fade_start_ms, m.out_fade_end_ms) = (4_050, 4_200);
    m.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 200, cut_hz: 180.0 });
    let mut next = m.clone();
    open_verse(&mut next, &a, &b, a.duration_ms);
    assert_eq!(next.out_fade_start_ms, 3_450);
    assert_eq!(next.reverb.unwrap().send, Window { start_ms: 2_200, end_ms: 4_200 });
    assert_eq!(next.out_held_ms(), m.out_held_ms());
    assert_eq!(next.in_song_ms(8_000.0), m.in_song_ms(8_000.0));
    assert_eq!(next.bass_swap, m.bass_swap);

    // A later first line leaves the stop in the clear.
    b.vocal_start_ms = 5_000;
    let mut dry = m.clone();
    open_verse(&mut dry, &a, &b, a.duration_ms);
    assert_eq!(dry, m);
    b.vocal_start_ms = 3_100;
    a.vocal_end_ms = 56_100;
    open_verse(&mut dry, &a, &b, a.duration_ms);
    assert_eq!(dry, m);
}

#[test]
fn let_the_first_line_through_at_a_bass_change_after_the_old_singer_stops() {
    use super::super::ear;
    let (mut m, mut a, mut b) = steady_pair();
    a.tail.as_mut().unwrap().parts = sung_parts(195..220);
    a.vocal_end_ms = 44_000;
    b.head.as_mut().unwrap().parts = sung_parts(60..118);
    (b.vocal_start_ms, b.vocal_end_ms) = (12_000, 32_000);
    m.in_fade_end_ms = 8_000;
    m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 11_200, at_ms: 12_800, db: -60.0 });
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&a).unwrap();
    assert_eq!((q.in_start_ms, q.in_delay_ms, q.bass_swap), (m.in_start_ms, m.in_delay_ms, m.bass_swap));
    assert!(q.held_back.is_none() && q.out_eq.is_some());
    a.vocal_end_ms = 52_500;
    a.tail.as_mut().unwrap().parts = sung_parts(200..263);
    assert!(play(&a).is_none(), "keep the second singer back during a held note");
}

#[test]
fn put_a_muted_opening_on_the_last_free_bar_when_it_can_carry_the_bass() {
    use super::super::{ear, warp};
    let (mut m, mut a, mut b) = steady_pair();
    a.tail.as_mut().unwrap().parts = sung_parts(196..252);
    a.vocal_end_ms = 50_500;
    b.head.as_mut().unwrap().parts = sung_parts(30..120);
    (b.vocal_start_ms, b.vocal_end_ms) = (6_000, 32_000);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (8_500, 11_500);
    m.vocal_duck = Some(VocalDuck { until_ms: 12_500, release_ms: 1_000, db: -12.0, hz: 1_000.0 });
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| opening_line(&m, a, b, &ear::Ear::of(a, b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&a, &b).unwrap();
    assert_eq!((q.in_start_ms, q.in_delay_ms, q.bass_swap), (0, 6_000, m.bass_swap));
    assert!(q.vocal_duck.is_none() && q.in_fade_end_ms < 12_000);
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
    let n = Edge::LEVELS;
    b.head.as_mut().unwrap().parts[n..2 * n].fill(160);
    assert!(play(&a, &b).is_none(), "no pulse under the exposed vocal");
    b.head.as_mut().unwrap().parts[n..2 * n].fill(44);
    a.vocal_end_ms = 56_000;
    assert!(play(&a, &b).is_none(), "the old singer is still leading");

    // With the old voice gone and a riser, the fader alone can
    // open in time. Keep that earlier entry over the closing drums.
    use crate::types::{NoiseSweep, Sweep};
    a.vocal_end_ms = 39_000;
    a.silence_end_ms = 60_000;
    a.tail.as_mut().unwrap().parts = sung_parts(0..0);
    let window = Window { start_ms: 10_500, end_ms: 13_500 };
    m.in_fade_end_ms = 13_000;
    m.bass_swap.as_mut().unwrap().at_ms = 13_500;
    m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
    m.noise = Some(NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
    m.low_pass = Some(Sweep { start_ms: 14_000, end_ms: 18_000, from_hz: 18_000.0, to_hz: 900.0 });
    m.high_pass = Some(Sweep { start_ms: 10_000, end_ms: 14_000, from_hz: 40.0, to_hz: 300.0 });
    assert!(opening_line(&m, &a, &b, &ear::Ear::of(&a, &b).unwrap(), DJ_DRIFT_LIMIT).is_none());
    open_verse(&mut m, &a, &b, a.duration_ms);
    assert_eq!((m.in_delay_ms, m.in_fade_end_ms), (0, 6_000));
}

#[test]
fn let_the_opening_line_answer_the_last_singer_over_the_prepared_band() {
    use super::super::{ear, warp};
    let (mut m, mut a, mut b) = steady_pair();
    a.tail.as_mut().unwrap().parts = sung_parts(200..298);
    a.vocal_end_ms = 59_600;
    b.head.as_mut().unwrap().parts = sung_parts(20..120);
    (b.vocal_start_ms, b.vocal_end_ms) = (4_000, 32_000);
    m.in_fade_end_ms = 3_000;
    m.out_unsung_from_ms = Some(51_000);
    m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 3_800, at_ms: 12_000, db: -60.0 });
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    let play = |m: &TransitionPlan| opening_line(m, &a, &b, &ear::Ear::of(&a, &b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&m).unwrap();
    assert_eq!((q.in_start_ms, q.in_delay_ms, q.held_back), (0, 8_000, None));
    assert_eq!(q.out_unsung_from_ms, m.out_unsung_from_ms);
    let line = q.wall_of_in_song(b.vocal_start_ms as f64);
    assert!(line >= q.in_fade_end_ms as f64 && !q.out_sung(line));
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), line));
    m.out_unsung_from_ms = Some(59_000);
    assert!(play(&m).is_none(), "the old singer is still leading");
}

#[test]
fn let_a_drumless_riff_introduce_the_verse_over_the_old_beat() {
    use super::super::{ear, warp};
    use crate::types::Beat;
    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, b.bpm, a.lufs, b.lufs) = (100.0, 200.0, -14.0, -14.0);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (6_000, 8_000);
    m.fader_ride = Some(FaderRide {
        window: Window { start_ms: 8_000, end_ms: 12_000 }, db: -9.0, outgoing: false, approach: None,
    });
    a.outro_beats = (0..=32).map(|i| Beat { at_ms: 40_000 + 600 * i, downbeat: i % 4 == 0, sure: true }).collect();
    b.intro_beats = (0..=64).map(|i| Beat { at_ms: 300 * i, downbeat: i % 4 == 0, sure: true }).collect();
    a.tail.as_mut().unwrap().parts = sung_parts(190..220);
    b.head.as_mut().unwrap().parts = sung_parts(12..110);
    b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(180);
    (b.vocal_start_ms, b.vocal_end_ms, b.drop_ms) = (2_400, 40_000, 21_600);
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| opening_line(&m, a, b, &ear::Ear::of(a, b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&a, &b).unwrap();
    assert_eq!(q.in_delay_ms % 2_400, 0);
    assert!(q.in_delay_ms > 0 && q.in_fade_end_ms <= q.in_delay_ms + b.vocal_start_ms);
    assert!(q.fader_ride.is_none() && q.vocal_duck.is_none() && q.out_eq.is_some());
    assert_eq!(q.bass_swap, m.bass_swap);
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
    let mut singing = a.clone();
    singing.tail.as_mut().unwrap().parts = sung_parts(230..298);
    assert!(play(&singing, &b).is_none(), "two singers competing");
    for x in &mut b.intro_beats { x.at_ms += 110; }
    assert!(play(&a, &b).is_none(), "the strings drift off the old drums");
    a.outro_beats.truncate(6);
    assert!(play(&a, &b).is_none(), "old drums still audible beyond their grid");
    a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(180);
    assert!(play(&a, &b).is_some(), "a drumless tail under a drumless pickup");
}

#[test]
fn let_the_first_word_replace_a_riser_over_a_drumless_intro() {
    use crate::types::{NoiseSweep, Sweep};
    let (mut m, mut a, mut b) = steady_pair();
    a.vocal_end_ms = 40_000;
    a.tail.as_mut().unwrap().parts = sung_parts(170..200);
    b.head.as_mut().unwrap().parts = sung_parts(30..90);
    b.head.as_mut().unwrap().parts[..30].fill(180);
    (b.vocal_start_ms, b.vocal_end_ms) = (6_000, 30_000);
    (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 10_000, 11_500);
    let window = Window { start_ms: 5_000, end_ms: 9_000 };
    m.high_pass = Some(Sweep { start_ms: 5_000, end_ms: 9_000, from_hz: 40.0, to_hz: 300.0 });
    m.low_pass = Some(Sweep { start_ms: 11_000, end_ms: 20_000, from_hz: 18_000.0, to_hz: 800.0 });
    m.noise = Some(NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
    let play = |b: &TrackAnalysis| {
        let mut q = m.clone();
        open_verse(&mut q, &a, b, a.duration_ms);
        q
    };
    let q = play(&b);
    assert!(q.in_fade_end_ms < 8_000 && q.noise.is_none());
    assert_eq!(q.in_delay_ms, m.in_delay_ms);
    assert_eq!(q.in_start_ms, m.in_start_ms);
    b.head.as_mut().unwrap().parts[..30].fill(20);
    assert!(play(&b).sounds_same(&m), "the intro has a groove of its own");
}

#[test]
fn a_tempo_change_must_not_run_a_verse_behind_the_closed_fader() {
    use super::super::{ear, warp};
    use crate::types::{Beat, Glide};

    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, b.bpm, a.lufs, b.lufs) = (125.0, 120.0, -14.0, -14.0);
    (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 10_000, 11_500);
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    a.outro_beats = (4..=40).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: true }).collect();
    b.intro_beats = (0..=40).map(|i| Beat { at_ms: 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
    a.tail.as_mut().unwrap().parts = sung_parts(220..252);
    b.head.as_mut().unwrap().parts = sung_parts(10..100);
    (b.vocal_start_ms, b.vocal_end_ms) = (2_000, 30_000);
    let play = |b: &TrackAnalysis| opening_line(&m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
    assert_eq!(m.in_song_ms(m.in_heard_ms() as f64), 8_000.0);
    let q = play(&b).unwrap();
    let first = q.wall_of_in_song(b.vocal_start_ms as f64);
    assert!(first >= q.in_fade_end_ms as f64 && first <= 12_000.0);
    assert_eq!(q.in_start_ms, 0);
    assert_eq!(q.bass_swap, m.bass_swap);
    assert_eq!(q.out_glide, m.out_glide);
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));

    b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 20..][..6].fill(180);
    assert!(play(&b).is_none(), "a pause separates two phrases");
    // The words and the drums confirm a breath inside one verse.
    b.vocals.push(crate::types::VocalSpan { start_ms: 2_000, end_ms: 14_000 });
    let verse = play(&b).unwrap();
    assert!(verse.wall_of_in_song(2_000.0) >= verse.in_fade_end_ms as f64);
    assert!(warp::entrance_holds(&verse, &warp::Kept::of(&a, &b), 12_000.0));
    b.head.as_mut().unwrap().parts[10..20].fill(180);
    assert!(play(&b).is_none(), "the pickup has no drums");
    b.head.as_mut().unwrap().parts[10..20].fill(44);
    b.vocals[0].end_ms = 3_800;
    assert!(play(&b).is_none(), "the timed line stops before the gap");
    b.vocals.clear();
    b.head.as_mut().unwrap().parts = sung_parts(10..100);
    b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(180);
    assert!(play(&b).is_none(), "the exposed voice has no beat");
    b.head.as_mut().unwrap().parts = sung_parts(10..100);
    for x in &mut b.intro_beats { x.at_ms += 140; }
    assert!(play(&b).is_none(), "the new entrance drifts off the beat");
}

#[test]
fn use_the_shared_clock_for_a_sparse_intro_even_if_the_bass_filter_ends_between_beats() {
    use super::super::ear;
    use crate::types::{Beat, Rate};

    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, b.bpm, a.lufs, b.lufs) = (120.0, 120.0, -14.0, -14.0);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (10_000, 11_500);
    m.bass_swap.as_mut().unwrap().at_ms = 11_700;
    let clock = vec![Rate { at_ms: 0.0, speed: 1.0 }, Rate { at_ms: 20_000.0, speed: 1.0 }];
    m.in_rates = clock.clone();
    m.out_rates = clock;
    let beats = |at| (0..=40_i64).map(|i| Beat { at_ms: at + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
    a.outro_beats = beats(40_000);
    b.intro_beats = beats(0);
    a.tail.as_mut().unwrap().parts = sung_parts(220..249);
    b.head.as_mut().unwrap().parts = sung_parts(40..75);
    b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(180);
    (b.vocal_start_ms, b.vocal_end_ms) = (8_000, 30_000);
    let play = |b: &TrackAnalysis| opening_line(&m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&b).unwrap();
    assert_eq!(q.in_rates, m.in_rates);
    assert_eq!(q.out_rates, m.out_rates);
    assert_eq!(q.bass_swap, m.bass_swap);
    assert!(q.in_delay_ms >= 2_000);
    let song = &mut b.head.as_mut().unwrap().parts[3 * Edge::LEVELS..];
    song[2..40].fill(36);
    b.vocal_start_ms = 400;
    assert!(play(&b).is_none(), "don't move a short opening chant past the bass change");
}

#[test]
fn a_deep_cut_can_hide_the_first_line_after_an_instrumental_cue() {
    use super::super::ear;
    use crate::types::{Beat, Glide};

    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, b.bpm, a.lufs, b.lufs) = (125.0, 120.0, -14.0, -14.0);
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
    (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 2_000, 6_000, 10_000);
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 11_000, end_ms: 12_500 }, db: -9.0 });
    m.vocal_duck = Some(VocalDuck { until_ms: 12_500, release_ms: 1_200, db: -7.0, hz: 1_000.0 });
    a.outro_beats = (4..=40).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: true }).collect();
    b.intro_beats = (0..=40).map(|i| Beat { at_ms: 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
    a.tail.as_mut().unwrap().parts = sung_parts(220..246);
    b.head.as_mut().unwrap().parts = sung_parts(35..95);
    b.head.as_mut().unwrap().parts[3 * Edge::LEVELS..][..3].fill(28);
    (b.vocal_start_ms, b.vocal_end_ms) = (7_000, 30_000);
    let play = |m: &TransitionPlan| opening_line(m, &a, &b, &ear::Ear::of(&a, &b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&m).unwrap();
    assert_eq!(q.in_start_ms, m.in_start_ms);
    assert!(q.vocal_duck.is_none() && q.in_delay_ms > m.in_delay_ms);
    assert!(q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64) >= q.in_fade_end_ms as f64);
    m.fader_ride = None;
    assert!(play(&m).is_none(), "the fader had already opened");
}

#[test]
fn restore_a_missing_bar_when_the_verse_can_land_on_the_bass_swap() {
    use super::super::{ear, warp};
    use crate::types::NoiseSweep;
    let (mut m, mut a, mut b) = steady_pair();
    a.tail.as_mut().unwrap().parts = sung_parts(200..255);
    a.vocal_end_ms = 51_000;
    b.head.as_mut().unwrap().parts = sung_parts(30..120);
    (b.vocal_start_ms, b.vocal_end_ms, b.drop_ms) = (6_000, 32_000, 14_000);
    (m.in_start_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 4_000, 10_000);
    (m.out_fade_start_ms, m.out_fade_end_ms) = (12_000, 16_000);
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    let window = Window { start_ms: 8_500, end_ms: 11_500 };
    m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
    m.noise = Some(NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
    let play = |b: &TrackAnalysis| opening_line(&m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&b).unwrap();
    assert_eq!(q.in_start_ms, 0);
    assert_eq!(q.wall_of_in_song(6_000.), 12_000.);
    assert!(q.noise.is_none() && q.in_fade_end_ms <= 12_000);
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
    b.drop_ms = 0;
    assert!(play(&b).is_none(), "keep the riser if there is no later drop");
}

#[test]
fn a_sung_pickup_can_ride_the_last_bar_without_waiting_inside_a_deep_fade() {
    use super::super::{ear, warp};
    use crate::types::{Beat, Glide};

    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, b.bpm, a.lufs, b.lufs) = (125.0, 240.0, -14.0, -14.0);
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
    (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (250, 2_000, 2_000, 8_000);
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    let window = Window { start_ms: 8_500, end_ms: 11_500 };
    m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
    a.outro_beats = (4..=40).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: true }).collect();
    b.intro_beats = (0..80).map(|i| Beat { at_ms: 250 * (i + 1), downbeat: i % 4 == 0, sure: true }).collect();
    a.tail.as_mut().unwrap().parts = sung_parts(220..238);
    b.head.as_mut().unwrap().parts = sung_parts(2..100);
    (b.silence_start_ms, b.vocal_start_ms, b.vocal_end_ms) = (250, 10, 30_000);
    let play = |m: &TransitionPlan, b: &TrackAnalysis| opening_line(m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&m, &b).unwrap();
    assert_eq!(q.wall_of_in_song((250 - q.in_start_ms) as f64), 10_000.0);
    assert!(q.in_fade_end_ms <= 10_000 && q.out_eq.is_some());
    assert_eq!(q.bass_swap, m.bass_swap);
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
    b.head.as_mut().unwrap().parts = sung_parts(2..4);
    assert!(play(&m, &b).is_none(), "a single exclamation");
    b.head.as_mut().unwrap().parts = sung_parts(2..100);
    m.fader_ride = None;
    assert!(play(&m, &b).is_none(), "keep the open fader");
}

#[test]
fn the_backing_after_a_tempo_change_can_carry_a_full_spoken_pickup() {
    use super::super::{ear, warp};
    use crate::types::{Beat, Glide};

    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (125.0, 90.0, 120.0, -14.0, -14.0);
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
    m.out_unsung_from_ms = Some(47_000);
    (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 2_000, 8_000);
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    let window = Window { start_ms: 8_500, end_ms: 11_500 };
    m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
    a.outro_beats = (4..=40).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: true }).collect();
    b.intro_beats = (0..40).map(|i| Beat { at_ms: 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
    a.tail.as_mut().unwrap().parts = sung_parts(210..260);
    b.head.as_mut().unwrap().parts = sung_parts(5..100);
    (b.vocal_start_ms, b.vocal_end_ms) = (1_000, 30_000);
    let play = |b: &TrackAnalysis| opening_line(&m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&b).unwrap();
    assert_eq!(q.out_glide, m.out_glide);
    assert_eq!(q.out_unsung_from_ms, m.out_unsung_from_ms);
    assert_eq!(q.bass_swap, m.bass_swap);
    assert_eq!((q.in_delay_ms - m.in_delay_ms) % 2_000, 0);
    assert!(q.in_fade_end_ms < q.wall_of_in_song(1_000.0) as i64);
    assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));

    b.head.as_mut().unwrap().parts = sung_parts(5..7);
    assert!(play(&b).is_none(), "a pair of isolated hits");
}

#[test]
fn the_last_pair_can_relax_without_moving_the_earlier_clock() {
    use super::super::ear;
    use crate::types::{Beat, Glide};
    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, b.bpm, a.lufs, b.lufs) = (125.0, 240.0, -14.0, -14.0);
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
    (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (250, 2_000, 3_000, 6_000);
    m.bass_swap.as_mut().unwrap().at_ms = 5_500;
    a.outro_beats = (4..=13).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: i != 12 }).collect();
    a.outro_beats[8].at_ms += 45;
    a.outro_beats[9].at_ms += 110;
    b.intro_beats = (0..80).map(|i| Beat { at_ms: 250 * (i + 1), downbeat: i % 4 == 0, sure: true }).collect();
    a.tail.as_mut().unwrap().parts = sung_parts(0..0);
    b.head.as_mut().unwrap().parts = sung_parts(2..100);
    (b.silence_start_ms, b.vocal_start_ms, b.vocal_end_ms) = (250, 10, 30_000);
    let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&a).unwrap();
    assert_eq!(q.out_glide, m.out_glide);
    let apart = |i: usize, j: usize| (q.wall_of_in_song((b.intro_beats[j].at_ms - q.in_start_ms) as f64)
        - q.wall_of_out_song((a.outro_beats[i].at_ms - q.out_start_ms) as f64)).abs();
    assert!(apart(8, 0) <= 60.0 && apart(9, 2) <= 20.0);
    a.outro_beats[9].at_ms += 100;
    assert!(play(&a).is_none(), "don't force a double hit");
}

#[test]
fn the_last_downbeat_can_count_in_a_double_time_pickup() {
    use super::super::ear;
    use crate::types::{Beat, Glide};

    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, b.bpm, a.lufs, b.lufs) = (125.0, 240.0, -14.0, -14.0);
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
    (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (250, 2_000, 10_000, 11_500);
    (m.out_fade_start_ms, m.out_fade_end_ms) = (12_350, 12_650);
    m.bass_swap.as_mut().unwrap().at_ms = 11_500;
    m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 9_750, at_ms: 12_500, db: -60.0 });
    a.outro_beats = (4..=25).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: i < 24 }).collect();
    b.intro_beats = (0..40).map(|i| Beat { at_ms: 250 * (i + 1), downbeat: i % 4 == 0, sure: true }).collect();
    a.tail.as_mut().unwrap().parts = sung_parts(220..259);
    b.head.as_mut().unwrap().parts = sung_parts(0..100);
    (b.silence_start_ms, b.vocal_start_ms, b.vocal_end_ms) = (250, 0, 30_000);
    let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&a).unwrap();
    assert_eq!((q.in_start_ms, q.in_delay_ms), (0, 12_000));
    assert!(q.held_back.is_none());
    let swap = q.bass_swap.unwrap();
    assert_eq!(swap.at_ms + swap.len_ms, 12_250);
    assert_eq!(q.wall_of_in_song(250.0), 12_250.0);
    a.outro_beats[19].sure = false;
    assert!(play(&a).is_none(), "no closing attack to count from");
}

#[test]
fn let_a_repeated_line_fade_after_the_last_measured_kick() {
    use super::super::ear;
    use crate::types::{BarProfile, Beat, Tail};

    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, a.outro_bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (120., 120., 120., 120., -14., -14.);
    (a.exit_ms, a.vocal_end_ms, a.silence_end_ms) = (44_000, 44_000, 60_000);
    (b.vocal_start_ms, b.vocal_end_ms) = (1_500, 35_000);
    let hit = |t| Beat { at_ms: t, downbeat: t % 2_000 == 0, sure: true };
    a.outro_beats = (0..=8).map(|i| hit(40_000 + 500 * i)).collect();
    b.intro_beats = (0..40).map(|i| hit(500 * i)).collect();
    a.outro_bars = (0..8).map(|i| BarProfile {
        start_ms: 44_000 + i * 2_000, level_db: -3.0 * i as f32, pulse: 0.9, voice: 0.8, repeat4: Some(0.75), ..BarProfile::default()
    }).collect();
    let tail = a.tail.as_mut().unwrap();
    tail.parts = sung_parts(200..222);
    tail.parts[222..Edge::LEVELS].fill(180);
    b.head.as_mut().unwrap().parts = sung_parts(7..120);
    (m.in_start_ms, m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (1_000, 2_000, 4_500, 8_000);
    m.out_tail = Some(Tail { db: -12., end_ms: 13_000 });
    m.bass_swap = Some(BassSwap { at_ms: 2_000, len_ms: 2_000, cut_hz: 180. });
    m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 6_400, db: -60. });
    let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&a).expect("the last kick anchors a two-bar count");
    assert_eq!(q.in_start_ms, 0);
    assert!(q.in_delay_ms.abs_diff(7_000) <= 20);
    assert_eq!(q.wall_of_in_song(1_500.), q.in_delay_ms as f64 + 1_500.);
    assert!(q.reverb.unwrap().send.end_ms < q.out_fade_end_ms);
    assert!(q.out_fade_end_ms <= m.out_tail.unwrap().end_ms);
    assert!(q.in_eq.is_some() && q.fader_ride.unwrap().db < 0.0);
    let mut soft = b.clone();
    soft.head.as_mut().unwrap().levels[..7].fill(64);
    let soft = opening_line(&m, &a, &soft, &ear::Ear::of(&a, &soft).unwrap(), DJ_DRIFT_LIMIT).unwrap();
    assert!(soft.in_eq.is_none() && soft.fader_ride.is_none());

    let mut once = a.clone();
    once.outro_bars[1].repeat4 = None;
    assert!(play(&once).unwrap().reverb.is_none(), "the closing line is not a repeat");
    a.outro_beats.push(hit(48_000));
    assert!(play(&a).is_none_or(|p| p.reverb.is_none()), "a real drum attack still follows");
}

#[test]
fn let_a_loud_riff_ring_under_the_pickup_instead_of_covering_the_singer() {
    use super::super::ear;
    let (mut m, mut a, mut b) = steady_pair();
    (b.vocal_start_ms, b.vocal_end_ms) = (4_000, 30_000);
    a.silence_end_ms = 60_000;
    a.tail.as_mut().unwrap().parts = sung_parts(200..231);
    b.head.as_mut().unwrap().parts = sung_parts(20..120);
    (m.in_fade_end_ms, m.out_fade_start_ms) = (5_000, 12_000);
    m.bass_swap.as_mut().unwrap().at_ms = 7_500;
    m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 3_800, at_ms: 12_000, db: -60.0 });
    let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT).unwrap();
    let band = 2 * Edge::LEVELS..3 * Edge::LEVELS;
    a.tail.as_mut().unwrap().parts[band.clone()].fill(24);
    let q = play(&a);
    assert_eq!(q.wall_of_in_song(4_000.), 12_000.);
    assert_eq!(q.reverb.unwrap().send.end_ms, 11_500);
    assert_eq!(q.bass_swap.unwrap().at_ms, 11_500);
    assert_eq!(q.out_fade_end_ms, 13_000);
    assert!(q.in_fade_end_ms <= 11_000 && q.held_back.is_none());

    a.tail.as_mut().unwrap().parts[band].fill(110);
    assert!(play(&a).reverb.is_none(), "a clear pickup needs no effect");
}

#[test]
fn let_the_old_singer_finish_instead_of_muting_the_opening_line() {
    use super::super::ear;
    let (mut m, mut a, mut b) = steady_pair();
    (b.vocal_start_ms, b.vocal_end_ms) = (4_000, 30_000);
    a.vocal_end_ms = 52_000;
    a.tail.as_mut().unwrap().parts = sung_parts(200..260);
    b.head.as_mut().unwrap().parts = sung_parts(20..120);
    (m.in_fade_end_ms, m.out_fade_start_ms) = (5_000, 12_000);
    m.bass_swap.as_mut().unwrap().at_ms = 7_500;
    m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 3_800, at_ms: 12_000, db: -60.0 });
    let play = |m: &TransitionPlan, b: &TrackAnalysis| opening_line(m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
    let q = play(&m, &b).unwrap();
    assert_eq!(q.in_start_ms, m.in_start_ms);
    assert_eq!(q.in_delay_ms, 8_000);
    assert!(q.in_fade_end_ms < 12_000 && q.bass_swap.unwrap().at_ms >= q.in_delay_ms);
    assert_eq!(q.wall_of_in_song(4_000.0), 12_000.0);
    assert!(q.held_back.is_none());
    assert_eq!(q.wall_of_in_song(4_000.0), q.wall_of_out_song((a.vocal_end_ms - q.out_start_ms) as f64));

    let mut long = a.clone();
    long.tail.as_mut().unwrap().parts = sung_parts(200..267);
    let ear = ear::Ear::of(&long, &b).unwrap();
    let reply = opening_line(&m, &long, &b, &ear, DJ_DRIFT_LIMIT).unwrap();
    assert_eq!(reply.in_delay_ms, 10_000, "one more bar for the held note");
    assert_eq!(ear.hear(&reply).voices_s, 0.0);

    let mut drop = m.clone();
    let mut intro = b.clone();
    intro.vocal_start_ms = 16_000;
    intro.drop_ms = 16_000;
    intro.head.as_mut().unwrap().parts = sung_parts(80..150);
    drop.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 18_000, db: -60.0 });
    drop.bass_swap.as_mut().unwrap().at_ms = 15_500;
    assert!(play(&drop, &intro).is_none(), "keep the instrumental run-up into the drop");

    let mut later = m.clone();
    later.held_back.as_mut().unwrap().from_ms = 8_000;
    assert!(play(&later, &b).is_none(), "the opening was already playing");
    b.intro_beats.clear();
    assert!(play(&m, &b).is_none(), "no measured clock for a later entrance");
}

#[test]
fn let_a_long_intro_play_later_instead_of_muting_the_start_of_a_verse() {
    use super::super::{ear, warp};
    use crate::types::{Beat, Bend};

    let (mut m, mut a, mut b) = under(28, 28);
    (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 2_000, 6_000);
    (m.out_fade_start_ms, m.out_fade_end_ms) = (18_000, 20_000);
    m.bass_swap.as_mut().unwrap().at_ms = 8_000;
    let beats = |at: i64| (0..=40_i64).map(|i| Beat { at_ms: at + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
    a.outro_beats = beats(40_000);
    b.intro_beats = beats(0);
    (a.bpm, b.bpm, a.lufs, b.lufs) = (120.0, 120.0, -14.0, -14.0);
    a.tail.as_mut().unwrap().parts = sung_parts(260..294);
    b.head.as_mut().unwrap().parts = sung_parts(70..150);
    a.vocal_end_ms = 58_800;
    (b.vocal_start_ms, b.vocal_end_ms) = (14_000, 30_000);
    let grid = warp::Kept::of(&a, &b);
    let ear = ear::Ear::of(&a, &b).unwrap();
    assert!(ear.hear(&m).voices_s > 1.0);
    m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 15_500, at_ms: 19_000, db: -60.0 });
    let mixed = after_fade(&m, &a, &b, &grid).unwrap();
    assert_eq!(mixed.in_delay_ms, 6_000);
    assert!(mixed.held_back.is_none());
    assert_eq!(mixed.bass_swap, m.bass_swap);
    assert_eq!(mixed.wall_of_in_song(14_000.0), 20_000.0);
    assert_eq!(ear.hear(&mixed).voices_s, 0.0);
    assert!(mixed.in_fade_start_ms >= mixed.in_delay_ms && mixed.in_fade_end_ms <= mixed.bass_swap.unwrap().at_ms);

    m.out_start_ms -= 2_000;
    assert!(after_fade(&m, &a, &b, &grid).is_none(), "would cut the old line");
    m.out_start_ms += 2_000;
    m.bend = Some(Bend { start_ms: 4_000, end_ms: 20_000 });
    assert!(after_fade(&m, &a, &b, &grid).is_none(), "late for the bend");
    m.bend = None;
    b.drop_ms = 15_000;
    assert!(after_fade(&m, &a, &b, &grid).is_none());
    b.drop_ms = 0;
    b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 30..][..3].fill(32);
    assert!(after_fade(&m, &a, &b, &grid).is_none(), "an earlier recorded pickup");
    b.head.as_mut().unwrap().parts = sung_parts(70..150);
    let few = warp::Kept { out: grid.out, inc: grid.inc[..3].to_vec(), moves: Default::default() };
    assert!(after_fade(&m, &a, &b, &few).is_none(), "only two beats after the cue");
    for beat in &mut b.intro_beats { beat.at_ms += 180; }
    assert!(after_fade(&m, &a, &b, &warp::Kept::of(&a, &b)).is_none(), "the two grids disagree");
}

fn sung_parts(sung: std::ops::Range<usize>) -> Vec<u8> {
    let mut parts = vec![44; 4 * Edge::LEVELS];
    let voice = &mut parts[3 * Edge::LEVELS..];
    voice.fill(160);
    voice[sung].fill(40);
    parts
}

#[test]
fn a_quiet_instrumental_rises_under_the_last_shout() {
    use crate::types::{Beat, Tail};
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 20_000, slows: None, loose: false, line: None, over: None };
    let (mut m, mut a, mut b) = under(28, 68);
    a.lufs = -14.0;
    a.vocal_end_ms = 56_000;
    a.tail.as_mut().unwrap().parts = sung_parts(238..280);
    b.lufs = -14.0;
    b.intro_bpm = 120.0;
    b.intro_beats_per_bar = 4;
    b.intro_bars = (0..5).map(|i| BarProfile { start_ms: 2_000 * i, level_db: -18.0, ..Default::default() }).collect();
    b.intro_beats = (0..40).map(|i| Beat { at_ms: 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
    let head = b.head.as_mut().unwrap();
    head.levels[80..].fill(40);
    head.parts = vec![160; 4 * Edge::LEVELS];
    (m.out_fade_start_ms, m.out_fade_end_ms) = (7_700, 8_000);
    m.out_tail = Some(Tail { db: -12.0, end_ms: 16_000 });
    m.bass_swap.as_mut().unwrap().at_ms = 8_000;
    m.fader_ride = Some(FaderRide { window: Window { start_ms: 8_500, end_ms: 22_000 }, db: 4.0, outgoing: false, approach: None });
    let play = |b: &TrackAnalysis| over_quiet_intro(&m, &a, b, room);
    let q = play(&b).unwrap();
    assert_eq!((q.in_start_ms, q.out_tail, q.out_fade_end_ms), (8_000, None, 16_000));
    assert!(q.out_fade_start_ms >= 8_000 && q.out_fade_end_ms <= q.duration_ms);
    assert_eq!(q.bass_swap, m.bass_swap);
    b.vocal_start_ms = 18_000;
    b.vocal_end_ms = 46_000;
    assert!(play(&b).is_none());
    b.vocal_end_ms = 0;
    b.intro_beats.iter_mut().for_each(|beat| beat.at_ms += 150);
    assert!(play(&b).is_none());
}

#[test]
fn a_fading_line_can_finish_under_the_quiet_pickup() {
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 14_000, slows: None, loose: false, line: None, over: None };
    let mut tail = Edge { levels: vec![24; Edge::LEVELS], parts: sung_parts(0..Edge::LEVELS), ..Edge::default() };
    for (i, level) in tail.levels[Edge::LEVELS - 80..].iter_mut().enumerate() {
        *level += i as u8;
    }
    let a = TrackAnalysis {
        duration_ms: room.out_dur, silence_end_ms: room.out_dur, vocal_end_ms: 58_000, tail: Some(tail),
        lufs: -12.0, outro_beats_per_bar: 4, ..TrackAnalysis::default()
    };
    let mut b = TrackAnalysis {
        duration_ms: room.in_dur, lufs: -12.0, intro_beats_per_bar: 4,
        head: Some(Edge { levels: vec![58; Edge::LEVELS], parts: vec![140; 4 * Edge::LEVELS], ..Edge::default() }), ..TrackAnalysis::default()
    };
    let mut m = super::super::blank(TransitionKind::FilterRide, 42_000, 0, 4_000, String::new());
    m.out_fade_start_ms = 3_000;
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 4_000, end_ms: 14_000 }, db: 4.0 });
    let release = |b: &TrackAnalysis, room| recorded_release(&m, &a, b, room);
    assert!(release(&b, room).is_some_and(|end| (11_000..=13_000).contains(&end)));
    assert_eq!(release(&b, Room { max_len: 9_000, ..room }), Some(9_000));
    b.intro_beats_per_bar = 3;
    assert_eq!(release(&b, room), None);
    b.intro_beats_per_bar = 4;
    b.vocal_start_ms = 7_000;
    b.vocal_end_ms = 50_000;
    assert_eq!(release(&b, room), None);
}

#[test]
fn an_early_exit_checks_the_untrimmed_line_across_the_actual_fade() {
    use crate::types::VocalSpan;
    let (mut m, mut a, b) = under(28, 28);
    (a.bpm, a.lufs, a.silence_end_ms) = (120.0, -14.0, 60_000);
    (m.out_start_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (30_000, 12_000, 15_000);
    a.tail.as_mut().unwrap().parts = sung_parts(200..250);
    assert!(cuts_refrain(&m, &a, &b));
    a.vocals = vec![VocalSpan { start_ms: 41_000, end_ms: 44_800 }, VocalSpan { start_ms: 46_000, end_ms: 52_000 }];
    assert!(!cuts_refrain(&m, &a, &b), "a gap in the timed words");
    a.vocals[0].end_ms = 45_300;
    assert!(cuts_refrain(&m, &a, &b));
    a.tail.as_mut().unwrap().parts = sung_parts(200..214);
    assert!(!cuts_refrain(&m, &a, &b), "a measured rest even inside a long span");
    a.tail.as_mut().unwrap().parts = sung_parts(200..250);
    a.silence_end_ms = 46_000;
    assert!(!cuts_refrain(&m, &a, &b), "the song ends here anyway");
}

#[test]
fn a_long_stretch_of_bare_backing_must_earn_the_early_exit() {
    let (mut m, mut a, mut b) = under(28, 28);
    (a.bpm, a.lufs, a.silence_end_ms, a.vocal_end_ms) = (120.0, -14.0, 60_000, 59_000);
    a.tail.as_mut().unwrap().parts = sung_parts(150..290);
    (m.out_start_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (30_000, 12_000, 18_000);
    m.out_unsung_from_ms = Some(38_000);
    assert!(cuts_refrain(&m, &a, &b), "the kit plays for two bars with the singer removed");
    m.bass_swap.as_mut().unwrap().at_ms = 8_000;
    assert!(!cuts_refrain(&m, &a, &b), "the beat hands over to an instrumental");
    (b.vocal_start_ms, b.vocal_end_ms) = (9_000, 40_000);
    assert!(cuts_refrain(&m, &a, &b), "the erased chorus would sit under the new voice");
    m.out_unsung_from_ms = Some(45_000);
    assert!(!cuts_refrain(&m, &a, &b), "a short vocal trade");
    m.out_unsung_from_ms = Some(42_000);
    m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 9_000, at_ms: 14_500, db: -60.0 });
    assert!(cuts_refrain(&m, &a, &b), "both singers would be muted after the bass changes hands");
}

#[test]
fn release_the_first_word_when_the_old_singer_has_already_left() {
    let (mut m, _, mut b) = under(28, 28);
    m.in_start_ms = 1_000;
    m.in_delay_ms = 2_000;
    (m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 6_000);
    m.tempo_ratio = 1.1;
    b.vocal_start_ms = 12_000;
    b.vocal_end_ms = 52_000;
    let hold = HeldBack { part: Part::Voice, from_ms: 9_000, at_ms: 15_000, db: -60.0 };
    m.held_back = Some(hold);
    m.out_unsung_from_ms = Some(51_900);
    answer_rest(&mut m, &b);
    assert_eq!(m.held_back, Some(hold), "still fading the old singer");
    m.out_unsung_from_ms = Some(51_000);
    b.drop_ms = 14_000;
    answer_rest(&mut m, &b);
    assert_eq!(m.held_back, Some(hold), "keep a tag held until the drop");
    b.drop_ms = 10_000;
    answer_rest(&mut m, &b);
    assert_eq!(m.held_back, Some(HeldBack { at_ms: 12_000, ..hold }));
}

#[test]
fn holding_both_singers_can_erase_a_verse() {
    let (mut p, _, mut b) = under(28, 28);
    (b.bpm, b.beats_per_bar, b.lufs, b.vocal_end_ms) = (120.0, 4, -14.0, 51_000);
    let voice = |b: &mut TrackAnalysis, count| b.head.as_mut().unwrap().parts = sung_parts(0..count);
    voice(&mut b, 40);
    p.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 8_000, db: -60.0 });
    assert!(!loses_both_leads(&p, &b));
    p.out_unsung_from_ms = Some(42_000);
    assert!(loses_both_leads(&p, &b));
    b.drop_ms = 8_000;
    assert!(!loses_both_leads(&p, &b), "a tag held until the drop");
    b.drop_ms = 0;
    p.held_back.as_mut().unwrap().at_ms = 3_900;
    assert!(!loses_both_leads(&p, &b), "less than two bars");
    p.held_back.as_mut().unwrap().at_ms = 16_000;
    voice(&mut b, 24);
    assert!(!loses_both_leads(&p, &b), "mostly instrumental");
}

#[test]
fn a_sung_pickup_can_wait_for_the_last_line_without_losing_its_first_word() {
    use super::super::{ear, polish, warp, Known};
    use crate::types::{MixStyle, VocalSpan};

    let (mut m, mut a, mut b) = under(28, 36);
    m.fade_curve = FadeCurve::SineSquared;
    (m.in_start_ms, m.in_delay_ms, m.tempo_ratio) = (400, 2_000, 1.08);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 4_000);
    (a.bpm, b.bpm) = (120.0, 120.0 / m.tempo_ratio);
    (a.lufs, b.lufs) = (-14.0, -18.0);
    a.tail.as_mut().unwrap().parts = sung_parts(195..235);
    b.head.as_mut().unwrap().parts = sung_parts(13..80);
    b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(160);
    a.vocal_end_ms = 47_000;
    a.vocals.push(VocalSpan { start_ms: 39_000, end_ms: 47_000 });
    (b.vocal_start_ms, b.vocal_end_ms) = (2_560, 16_000);
    b.vocals.push(VocalSpan { start_ms: 2_560, end_ms: 16_000 });
    let beats = warp::Kept::of(&a, &b);
    let ear = ear::Ear::of(&a, &b).unwrap();
    let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 20_000, slows: None, loose: false, line: None, over: None };
    let s = AutoMixSettings { style: MixStyle::Dj, ..AutoMixSettings::default() };
    assert!(ear.hear(&m).voices_s > 1.0);
    assert!(answer(&m, &a, &b, &beats).is_some());
    m.bend = Some(crate::types::Bend { start_ms: 2_000, end_ms: 20_000 });
    assert!(answer(&m, &a, &b, &beats).is_none());
    m.bend = None;
    let mut mixed = m.clone();
    polish(&mut mixed, &a, &b, room, &s, Some(Known { beats: &beats, ear: Some(&ear) }));
    let first = mixed.wall_of_in_song((b.vocal_start_ms - mixed.in_start_ms) as f64);
    assert!(mixed.held_back.is_none() && deck_gains(&mixed)(first).1 > 0.6, "{mixed:?}");
    assert!((first - mixed.bass_swap.unwrap().at_ms as f64).abs() <= 1.0, "{mixed:?}");
    assert_eq!(ear.hear(&mixed).voices_s, 0.0);

    // A drop, even a single bar of drums, or an intentional cue past the singer stays where it was.
    b.drop_ms = 12_000;
    assert!(answer(&m, &a, &b, &beats).is_none());
    b.drop_ms = 0;
    b.head.as_mut().unwrap().parts[80..90].fill(36);
    assert!(answer(&m, &a, &b, &beats).is_none());
    b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(160);
    m.in_start_ms = 6_000;
    assert!(answer(&m, &a, &b, &beats).is_none());
    m.in_start_ms = 400;
    b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 14..].fill(160);
    assert!(answer(&m, &a, &b, &beats).is_none(), "one isolated syllable");
}

#[test]
fn a_next_song_well_under_the_old_one_keeps_its_level() {
    let (mut m, a, b) = under(28, 44);
    come_under(&mut m, &a, &b);
    assert!(m.fader_ride.is_none() && m.highs_in.is_none());
    assert_eq!(rises_db(&m, &a, &b), 0.0);
    // Songs nobody measured in bands are left alone.
    let (mut m, a, mut b) = under(48, 28);
    b.head.as_mut().unwrap().mids.clear();
    come_under(&mut m, &a, &b);
    assert!(m.fader_ride.is_none() && m.highs_in.is_none());
}

#[test]
fn a_rise_the_old_song_makes_by_itself_is_not_the_next_ones_and_nothing_measured_says_nothing() {
    let (m, mut a, b) = under(48, 70);
    let tail = a.tail.as_mut().unwrap();
    for l in [&mut tail.mids, &mut tail.highs] { l[202..].fill(40); }
    assert_eq!(rises_db(&m, &a, &b), 0.0);
    // The next song comes in before the old one's last minute.
    a.duration_ms = 120_000;
    assert!(RunUp::of(&m, &a, &b, false).is_none());
    assert_eq!(rises_db(&m, &a, &b), 0.0);
}

#[test]
fn the_next_singer_is_held_from_just_before_the_first_word_to_the_bar_after_the_old_ones_last() {
    let (mut m, mut a, mut b) = under(28, 28);
    let bars = |from: i64, sung: std::ops::Range<i64>| (0..30).map(|i| from + 2000 * i).map(|start_ms| BarProfile { start_ms, voice: if sung.contains(&start_ms) { 1.0 } else { 0.0 }, pulse: 1.0, ..BarProfile::default() }).collect::<Vec<_>>();
    (a.outro_bars, a.vocal_end_ms) = (bars(0, 0..50_000), 50_000);
    (b.intro_bars, b.vocal_start_ms, b.vocal_end_ms) = (bars(0, 6_000..60_000), 6_000, 60_000);
    for x in [&mut a, &mut b] { (x.bpm, x.beats_per_bar) = (120.0, 4); }
    let unheard = hold_singer(&mut m, &a, &b, None);
    let h = m.held_back.expect("both sing for four seconds");
    assert_eq!(h.part, Part::Voice);
    assert!((5_000..=6_000).contains(&h.from_ms), "what plays until then has no voice in it: {h:?}");
    assert!((10_000..=12_000).contains(&h.at_ms), "{h:?}");
    assert!((3.5..=6.5).contains(&unheard), "{unheard}");
    // They hear a word in a bar that is mostly rest: from before it, too.
    let mut p = under(28, 28).0;
    let sung = |from: usize| Some(Edge { parts: (0..4).flat_map(|k| (0..Edge::LEVELS).map(move |i| if k == 3 && i >= from { 28 } else { 200 })).collect(), ..Edge::default() });
    let (mut a, mut b) = (a, b);
    (a.tail, a.lufs, b.head, b.lufs) = (sung(0), -14.0, sung(25), -14.0);
    let mut parted = p.clone();
    parted.out_unsung_from_ms = Some(48_000);
    keep_voices_apart(&mut parted, &a, &b);
    assert_eq!(parted.vocal_duck.unwrap().until_ms, 8_000, "the middle comes back as the old singer goes");
    let residual = Some((7_600, 10_400));
    assert_eq!(hold_singer(&mut parted, &a, &b, residual), 0.0);
    assert!(parted.held_back.is_none(), "a trace of the old singer can't take the new one out too");
    assert!(hold_singer(&mut p, &a, &b, None) > 3.0);
    assert!((4_000..=4_700).contains(&p.held_back.unwrap().from_ms), "{:?}", p.held_back);
    // Nobody to wait for.
    let (mut m, a, _) = under(28, 28);
    assert_eq!(hold_singer(&mut m, &a, &b, None), 0.0);
    assert!(m.held_back.is_none());
}

#[test]
fn a_pickup_after_the_clash_returns_before_the_next_bar() {
    let (mut m, a, mut b) = under(28, 28);
    (b.bpm, b.beats_per_bar, b.lufs) = (120.0, 4, -14.0);
    b.intro_bars = vec![BarProfile { start_ms: 12_000, ..BarProfile::default() }];
    b.head.as_mut().unwrap().parts = vec![28; 4 * Edge::LEVELS];
    let clash = Some((7_600, 10_400));
    let mut continuous = m.clone();
    let long = hold_singer(&mut continuous, &a, &b, clash);
    assert_eq!(continuous.held_back.unwrap().at_ms, 12_000, "no rest to release into");

    // The next syllable is a pickup at 11.4 s, well before the downbeat.
    let voice = &mut b.head.as_mut().unwrap().parts[3 * Edge::LEVELS..];
    voice[53..57].fill(180);
    let missed = hold_singer(&mut m, &a, &b, clash);
    let h = m.held_back.unwrap();
    assert!((10_800..=11_200).contains(&h.at_ms), "{h:?}");
    assert!(missed < long - 0.4, "the pickup is heard");
}

#[test]
fn leaving_the_singer_out_for_bars_is_heard_even_after_the_bass_changes() {
    let (mut m, a, mut b) = under(28, 28);
    m.out_unsung_from_ms = Some(52_000);
    b.vocal_start_ms = 12_000;
    let answered = separation_cost(&m, &a, &b);
    b.vocal_start_ms = 18_000;
    let waiting = separation_cost(&m, &a, &b);
    assert!(waiting > answered);
    m.out_fade_end_ms = 12_000;
    let gone = separation_cost(&m, &a, &b);
    assert!(gone < answered);
    b.vocal_start_ms = 12_000;
    assert_eq!(separation_cost(&m, &a, &b), gone, "no cost for waiting past the old fade");
    m.out_unsung_from_ms = None;
    assert_eq!(separation_cost(&m, &a, &b), 0.0);
}

#[test]
fn a_long_tail_does_not_force_the_next_singer_to_wait() {
    let (mut m, a, b) = under(28, 28);
    m.out_unsung_from_ms = Some(50_000);
    let solo = separation_cost(&m, &a, &b);
    m.out_fade_end_ms = 18_000;
    assert_eq!(separation_cost(&m, &a, &b), solo, "already four bars under the new song");
    m.held_back = Some(crate::types::HeldBack { part: Part::Voice, from_ms: 0, at_ms: 3_000, db: -60.0 });
    let both = separation_cost(&m, &a, &b);
    m.out_unsung_from_ms = None;
    let wait = separation_cost(&m, &a, &b);
    assert!(wait > 0.0 && both > solo + wait);
    m.held_back.as_mut().unwrap().at_ms = 6_000;
    assert!(separation_cost(&m, &a, &b) > wait);
}

#[test]
fn keep_the_refrain_over_a_drum_and_horn_intro() {
    let (mut m, mut a, mut b) = under(28, 28);
    m.in_fade_end_ms = 8_000;
    (a.bpm, b.bpm, a.lufs, b.lufs) = (120.0, 120.0, -14.0, -14.0);
    let n = Edge::LEVELS;
    let old = &mut a.tail.as_mut().unwrap().parts;
    *old = vec![28; 4 * n];
    old[3 * n + 220..3 * n + 230].fill(200);
    (b.vocal_start_ms, b.vocal_end_ms) = (23_000, 55_000);
    let head = &mut b.head.as_mut().unwrap().parts;
    *head = vec![28; 4 * n];
    head[3 * n..3 * n + 115].fill(72);
    a.vocal_end_ms = a.duration_ms;
    assert!(!part_singers(&mut m, &a, &b, 7_000), "a faint trace in the voice part is not a singer");

    let mut tag = a.clone();
    tag.tail.as_mut().unwrap().parts[3 * n + 238..].fill(200);
    tag.vocal_end_ms = 47_600;
    assert!(part_singers(&mut m.clone(), &tag, &b, 7_000), "a short tag can give way to the riff");
    // A word before the timed lyrics can arrive during either fade.
    for first in [35, 80] {
        let mut pickup = b.clone();
        pickup.head.as_mut().unwrap().parts[3 * n + first..3 * n + first + 6].fill(28);
        assert!(part_singers(&mut m.clone(), &a, &pickup, 7_000), "keep the lead at block {first}");
    }
    a.vocal_end_ms = m.out_start_ms + 15_000;
    b.head.as_mut().unwrap().parts[3 * n + 80..3 * n + 86].fill(28);
    assert!(!part_singers(&mut m, &a, &b, 7_000), "the opening follows the last word");
}

/// The old song plays on without its singer from the first rest around the change on, if they would sing again.
#[test]
fn the_singers_change_places_in_a_rest() {
    let (m, mut a, b) = under(28, 28);
    let swap = m.bass_swap.expect("the bass changes hands").at_ms;
    a.lufs = -14.0;
    let first = a.duration_ms - Edge::LEVELS as i64 * Edge::LEVEL_MS;
    let step = |wall: i64| ((m.out_start_ms as f64 + m.out_heard_ms(wall as f64)) as i64 - first) / Edge::LEVEL_MS;
    let at = |rest: std::ops::Range<i64>, level: u8, together: i64| {
        let (mut m, mut a) = (m.clone(), a.clone());
        a.tail = Some(Edge { parts: (0..4 * Edge::LEVELS).map(|i| if rest.contains(&(i as i64 - 3 * Edge::LEVELS as i64)) { level } else { 28 }).collect(), ..Edge::default() });
        part_singers(&mut m, &a, &b, together).then(|| m.out_unsung_from_ms.expect("where from"))
    };
    let parted = |rest, level| at(rest, level, swap);
    let rest = step(swap)..step(swap) + 10;
    let from = parted(rest.clone(), 200).expect("they rest for two seconds");
    let begins = first + rest.start * Edge::LEVEL_MS;
    assert!((begins..=begins + 3 * Edge::LEVEL_MS).contains(&from), "{from} in a rest from {begins}");
    assert_eq!(parted(rest.start..rest.start + 1, 200), None, "a breath");
    assert_eq!(parted(rest.clone(), 56), None, "as good as sung through");
    assert_eq!(parted(rest.start..Edge::LEVELS as i64, 200), None, "nothing more is sung");
    assert_eq!(parted(rest.start - 40..rest.start - 20, 200), None, "long before the change");
    let early = step(4_000)..step(6_000);
    let from = at(early.clone(), 200, 7_000).expect("the next verse begins well before the bass changes");
    assert!((45_400..46_000).contains(&from), "the last pause before the verse, got {from}");
    assert_eq!(at(early, 200, 11_000), None, "keep singing if the new voice waits for the bass");
    let mut fade = m.clone();
    fade.bass_swap = None;
    assert!(!part_singers(&mut fade, &a, &b, swap), "not matched on the beat");
}
