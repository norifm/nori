#[test]
fn texture_challenger_keeps_the_pickup_and_opening_words() {
    let mut p = blank(TransitionKind::BeatMatched, 60_000, 5_000, 16_000, String::new());
    p.in_delay_ms = 1_000;
    p.in_fade_start_ms = 3_000;
    assert!(!before_first_line(&p, 2_000));
    assert!(!before_first_line(&p, 10_000));
    assert!(before_first_line(&p, 11_000));
    p.tempo_ratio = 1.1;
    assert!(!before_first_line(&p, 11_000));
}

use super::*;
use crate::automix::structure::camelot;
use crate::types::{BarProfile, Edge, MixStyle};

/// A 4-minute track, 4/4, grid from 120 ms, an 8-bar intro, a 16-bar outro and silence at both ends.
fn track(bpm: f64) -> TrackAnalysis {
    let beat = 60_000.0 / bpm;
    TrackAnalysis {
        song_id: "t".into(),
        analysis_version: 1,
        duration_ms: 240_000,
        bpm,
        bpm_confidence: 0.9,
        beat_offset_ms: 120.0,
        stability: 0.9,
        downbeat_phase: 0,
        downbeat_confidence: 0.8,
        beats_per_bar: 4,
        lufs: -9.0,
        key: camelot(0, false),
        key_confidence: 0.8,
        silence_start_ms: 100,
        silence_end_ms: 238_500,
        mixramp_start_ms: 400,
        mixramp_end_ms: 236_000,
        intro_end_ms: (120.0 + 32.0 * beat) as i64,
        outro_start_ms: (120.0 + beat * 4.0 * (((238_500.0 - 120.0) / (4.0 * beat)).floor() - 16.0)) as i64,
        outro_centroid: 1200.0,
        intro_centroid: 1200.0,
        overview: Vec::new(),
        analysed_ms: 0,
        outro_bpm: bpm,
        outro_bpm_confidence: 0.9,
        outro_beat_offset_ms: 120.0,
        outro_stability: 0.9,
        outro_downbeat_phase: 0,
        intro_bpm: bpm,
        intro_bpm_confidence: 0.9,
        intro_beat_offset_ms: 120.0,
        intro_stability: 0.9,
        intro_downbeat_phase: 0,
        drop_ms: 0,
        drop_runup_tonal_db: 0.0,
        exit_ms: 0,
        gap_ms: 0,
        gap_end_ms: 0,
        stop_ms: 0,
        intro_beats_per_bar: 0,
        outro_beats_per_bar: 0,
        intro_grid_source: 0,
        outro_grid_source: 0,
        last_drop_ms: 0,
        vocal_start_ms: 0,
        vocal_end_ms: 0,
        vocals: Vec::new(),
        steady_intro_ms: 0,
        intro_grid_from_ms: 0,
        intro_grid_to_ms: 0,
        outro_grid_from_ms: 0,
        outro_grid_to_ms: 0,
        intro_bars: Vec::new(),
        outro_bars: Vec::new(),
        intro_beats: Vec::new(),
        outro_beats: Vec::new(),
        head: None,
        tail: None,
    }
}

/// At most `MAX_SKIP_MS` of either song's music goes unplayed (of the outgoing one, `DOUBLE_DROP_MAX_SKIP_MS`
/// for a double drop).
/// How far the outgoing song plays at its own level or fading, before an ending played out under the next one.
fn locked_to(p: &TransitionPlan) -> f64 {
    p.out_start_ms as f64 + p.out_song_ms(if p.out_tail.is_some() { p.out_fade_end_ms } else { p.duration_ms } as f64)
}

#[test]
fn a_short_blend_can_still_cover_a_whole_line() {
    let cost = |blend_s, drive, pressure| masking_cost(1.0, ear::Heard { blend_s, drive, ..Default::default() }, pressure);
    assert!(cost(4.0, 0.2, 1.0) > cost(4.0, 0.9, 1.0));
    assert_eq!(cost(4.0, 1.0, 1.0), 0.0);
    assert_eq!(cost(8.0, 1.0, 1.0), 0.4);
    assert_eq!(cost(8.0, 0.2, 0.0), 0.0);
}

#[test]
fn shuffle_checks_each_forced_match_once() {
    let (a, s) = (track(108.0), dj());
    let natural = AutoMixSettings { max_tempo_change_pct: 0.0, ..s.clone() };
    for b in [track(90.0), track(120.0)] {
        let room = Room::new(Some(&a), Some(&b), 240_000, 240_000, &s);
        let mut alternatives = Alternatives::new(&a, &b, room, Search::Shuffle);
        let (m, _) = arrange(Some(&a), Some(&b), room.out_dur, room.in_dur, &s);
        // Judge this two-deck bend as the fallback match. Even a
        // rejected natural handoff must count against this song only.
        let checked = audition::density::compare(&m, &mut alternatives, &s, true);
        assert!(alternatives.try_mix(&natural).is_none());
        let mut playback = Alternatives::new(&a, &b, room, Search::Playback);
        let expected = audition::density::compare(&m, &mut playback, &s, true);
        assert_eq!(checked.map(|p| p.0), expected.map(|p| p.0));
        assert!(playback.try_mix(&natural).is_some());
    }
}

/// A shuffled queue chooses among a DJ's mixes by what listeners say of such mixes, and among smooth ones by score.
#[test]
fn a_dj_likes_a_mix_at_one_tempo_better_than_a_bent_one() {
    let of = |out: f64, inc: f64, s: &AutoMixSettings| worth(&track(out), &track(inc), 240_000, 240_000, s);
    let (even, down, up) = (of(124.0, 124.0, &dj()).unwrap(), of(124.0, 112.0, &dj()).unwrap(), of(112.0, 124.0, &dj()).unwrap());
    assert!(even > down + 0.2 && even > up + 0.2, "{even} {down} {up}");
    assert!((0.0..=3.0).contains(&even), "about a rating: {even}");
    assert!(of(124.0, 124.0, &AutoMixSettings::default()) > Some(3.0) && of(124.0, 102.0, &AutoMixSettings::default()).is_none());
}

/// How many times a plan's outgoing loop slice is heard up to its bass swap (a beat-matched mix's swap without
/// one), counting the one under way.
fn plays_to_swap(p: &TransitionPlan) -> f64 {
    let l = p.out_loop.expect(&p.reason);
    let swap = p.bass_swap.map_or(swap_at(p) as f64, |s| s.at_ms as f64);
    (p.out_song_ms(swap) - l.at_ms as f64) / l.ms as f64
}

fn check_skip(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, out_dur: i64) {
    let bass = p.kind == TransitionKind::FilterRide && (bridge::bass_cue(b, p.duration_ms) == Some(p.in_start_ms)
        || p.takeover_ms.is_some_and(|at| (1..=1250).contains(&(p.duration_ms - at)) && bridge::bass_cue(b, at) == Some(p.in_start_ms)));
    assert!(p.in_start_ms - b.silence_start_ms <= MAX_SKIP_MS || cues_past(b, p.in_start_ms as f64) || bass, "{p:?}");
    let heard_end = p.out_start_ms as f64 + p.out_held_ms();
    let cap = if p.reason.contains("double drop") { DOUBLE_DROP_MAX_SKIP_MS } else { MAX_SKIP_MS };
    assert!(Ending::of(a, out_dur).skipped(heard_end) <= cap as f64, "{p:?}");
    assert!(p.out_start_ms >= 0 && p.duration_ms >= 0 && heard_end <= out_dur as f64 + 1.0, "{p:?}");
}

fn dj() -> AutoMixSettings {
    let style = MixStyle::Dj;
    AutoMixSettings { max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), style, ..Default::default() }
}

#[test]
fn carry_the_last_song_over_an_opening_heard_only_in_the_sub_bass() {
    let mut a = track(120.0);
    a.stop_ms = 237_000;
    a.mixramp_end_ms = a.stop_ms;
    a.vocal_end_ms = 235_500;
    a.tail = Some(Edge { parts: vec![160; 4 * Edge::LEVELS], ..Edge::default() });
    let last = (a.stop_ms - (a.duration_ms - 60_000)) / Edge::LEVEL_MS;
    a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS..][last as usize - 10..last as usize].fill(32);
    let mut b = track(94.0);
    b.vocal_start_ms = 87_000;
    b.vocal_end_ms = 224_000;
    b.head = Some(Edge {
        levels: vec![20; Edge::LEVELS],
        bass_percent: vec![98; Edge::LEVELS],
        mids: vec![62; Edge::LEVELS],
        highs: vec![90; Edge::LEVELS],
        parts: vec![160; 4 * Edge::LEVELS],
        ..Edge::default()
    });
    let play = |b: &TrackAnalysis, s: &AutoMixSettings| plan(Some(&a), Some(b), a.duration_ms, b.duration_ms, s);
    let p = play(&b, &dj());
    assert_eq!(p.kind, TransitionKind::FilterRide);
    assert_eq!(p.in_start_ms + p.duration_ms, b.vocal_start_ms);
    assert_eq!(p.duration_ms, 40_000);
    assert_eq!(p.out_start_ms + p.out_fade_end_ms, a.stop_ms);
    assert_eq!(p.duration_ms - p.out_fade_end_ms, 1000);
    assert!(p.out_start_ms + p.out_fade_start_ms >= a.stop_ms - 500, "the voice continues to the stop");
    assert!(p.out_fade_end_ms - p.out_fade_start_ms >= MIN_FADE_MS);
    assert_eq!(p.takeover_ms, Some(p.out_fade_end_ms));
    let swap = p.bass_swap.unwrap();
    assert!(swap.at_ms + swap.len_ms <= p.out_fade_end_ms && swap.at_ms > p.in_fade_end_ms);
    assert_eq!(p.tempo_ratio, 1.0);
    check_skip(&p, &a, &b, a.duration_ms);
    // The last timed syllable can end a fraction of a beat before
    // the singer actually lets go.
    let mut timed = a.clone();
    timed.vocal_end_ms = timed.stop_ms - 450;
    timed.vocals.push(crate::types::VocalSpan { start_ms: timed.stop_ms - 2_000, end_ms: timed.vocal_end_ms });
    let p = plan(Some(&timed), Some(&b), timed.duration_ms, b.duration_ms, &dj());
    assert_eq!(p.out_start_ms + p.out_fade_end_ms, timed.stop_ms);
    assert!(p.out_fade_end_ms - p.out_fade_start_ms <= 500);
    for s in [
        AutoMixSettings { style: MixStyle::ShortBlend, ..dj() },
        AutoMixSettings { filter_effects: false, ..dj() },
        AutoMixSettings { bass_swap: false, ..dj() },
        AutoMixSettings { max_transition_s: 20.0, ..dj() },
        AutoMixSettings { previous: Some(TransitionKind::FilterRide), ..dj() },
        AutoMixSettings { gapless: true, ..dj() },
    ] {
        assert!(play(&b, &s).in_start_ms <= b.silence_start_ms + MAX_SKIP_MS);
    }
    let ordinary = |b: &TrackAnalysis| assert!(play(b, &dj()).in_start_ms <= b.silence_start_ms + MAX_SKIP_MS);
    for change in [
        |h: &mut Edge| h.highs[73] = 36,
        |h: &mut Edge| h.mids[45] = 25,
        |h: &mut Edge| h.bass_percent[50] = 75,
        |h: &mut Edge| h.bass_percent[70] = u8::MAX,
        |h: &mut Edge| h.parts[3 * Edge::LEVELS + 60..][..3].fill(32),
        |h: &mut Edge| h.mids.clear(),
        |h: &mut Edge| h.levels.fill(160),
    ] {
        let mut other = b.clone();
        change(other.head.as_mut().unwrap());
        ordinary(&other);
    }
    ordinary(&TrackAnalysis { duration_ms: 168_000, ..b.clone() });
    ordinary(&TrackAnalysis { vocal_start_ms: 100_001, ..b.clone() });
    ordinary(&TrackAnalysis { silence_end_ms: 86_000, ..b.clone() });
    ordinary(&TrackAnalysis { vocal_start_ms: 0, vocal_end_ms: 0, ..b.clone() });
    ordinary(&TrackAnalysis { drop_ms: 26_000, ..b });
}

/// No mix on the beat to be had: what a DJ makes of two songs then.
fn dj_unmatched() -> AutoMixSettings {
    AutoMixSettings { beat_match: false, ..dj() }
}

/// Held to a tighter tempo, so that two far ones are not brought together ([`crosses_tempos`]).
fn dj_apart() -> AutoMixSettings {
    AutoMixSettings { max_tempo_change_pct: 9.99, ..dj() }
}

const FOUR_MINUTES: Room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 40_000, slows: None, loose: true, line: None, over: None };

/// One move on its own, whichever would win: two songs of four minutes that share no beat.
fn unmatched<'a>(a: &'a TrackAnalysis, b: &'a TrackAnalysis, s: &'a AutoMixSettings) -> Pair<'a> {
    Pair { a, b: Some(b), room: FOUR_MINUTES, s, why_not: "" }
}

/// Where `t` of the next song is heard in the old one, ms.
fn hits_at(p: &TransitionPlan, t: i64) -> i64 {
    p.out_start_ms + p.in_delay_ms + t - p.in_start_ms
}

fn switched(a: &TrackAnalysis, b: &TrackAnalysis) -> TransitionPlan {
    clean_switch(&unmatched(a, b, &dj()), ear::Ear::of(a, b).as_ref(), |_| true).expect("a loud song can be switched to").plan
}

/// The incoming song's `t` reaches the outgoing song's bass swap, and that is on an outgoing downbeat.
fn lands_on_swap(p: &TransitionPlan, a: &TrackAnalysis, t: i64) {
    let swap = swap_at(p) as f64;
    let heard = p.in_start_ms as f64 + p.in_song_ms(swap);
    assert!((heard - t as f64).abs() < 15.0, "{t} of the incoming song is at the swap {swap}, not {heard}: {}", p.reason);
    assert!(on_downbeat(a, p.out_start_ms as f64 + p.out_song_ms(swap)), "{}", p.reason);
}

fn swaps_on_both_downbeats(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let bass = p.bass_swap.expect("a beat-matched bass swap");
    let at = (bass.at_ms + bass.len_ms) as f64;
    let outgoing = p.out_start_ms as f64 + p.out_song_ms(at);
    let incoming = p.in_start_ms as f64 + p.in_song_ms(at);
    assert!(on_downbeat(a, outgoing), "outgoing swap at {outgoing} ms, {}", p.reason);
    assert!(on_downbeat(b, incoming), "incoming swap at {incoming} ms, {}", p.reason);
}

/// The old song goes on without its singer only where that is asked for, at hand and better, and the plan without it is
/// the one made as if there were no such thing.
#[test]
fn a_plan_with_the_old_singer_gone_comes_beside_the_one_without() {
    use crate::transitions::{plans, plans_telling, Parting};
    let sung = |rest: std::ops::Range<usize>| {
        let parts = (0..4 * Edge::LEVELS).map(|i| if i >= 3 * Edge::LEVELS && rest.contains(&(i - 3 * Edge::LEVELS)) { 200 } else { 30 }).collect();
        Some(Edge { levels: vec![22; Edge::LEVELS], parts, ..Edge::default() })
    };
    let b = TrackAnalysis { head: sung(0..0), ..track(128.0) };
    let made = |a: &TrackAnalysis, s: &AutoMixSettings, parting| {
        // Told of, the plans are the same, and the offers are those of the first one.
        let mut told = Offers::default();
        let both = plans_telling(Some(a), Some(&b), 240_000, 240_000, s, parting, Some(&mut told));
        let chosen: Vec<_> = told.list.iter().filter(|o| o.chosen).map(|o| (o.kind, o.out_start_ms, o.in_start_ms, o.duration_ms)).collect();
        assert_eq!(chosen, [(both.0.kind, both.0.out_start_ms, both.0.in_start_ms, both.0.duration_ms)]);
        assert_eq!(both, plans(Some(a), Some(&b), 240_000, 240_000, s, parting));
        both
    };
    let (a, parted) = (60..280).step_by(10).find_map(|rest| {
        let a = TrackAnalysis { tail: sung(rest..rest + 10), ..track(128.0) };
        made(&a, &dj(), Parting::Open).1.map(|p| (a, *p))
    }).expect("a rest where the singers change places");
    let from = parted.out_unsung_from_ms.unwrap();
    assert!(from >= parted.out_start_ms && (from as f64) < parted.out_start_ms as f64 + parted.out_held_ms(), "{parted:?}");
    let today = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert_eq!(today.out_unsung_from_ms, None);
    assert!(!today.reason.contains("voices kept apart") && !parted.reason.contains("voices kept apart"));
    assert_eq!(made(&a, &dj(), Parting::Open).0, today);
    assert_eq!(made(&a, &dj(), Parting::Ready), (parted.clone(), None));
    // The queue prices the mix it can play before the player has promised the ending.
    let s = dj();
    let fallback = planned(Some(&a), Some(&b), 240_000, 240_000, &s, Search::Playback, None);
    let trial = assess(&a, &b, 240_000, 240_000, &s);
    assert_eq!(trial.playback.unwrap().kind, today.kind);
    assert_eq!(trial.musical_fit, fallback.grade(&a, &b, &s));
    assert_eq!(made(&a, &s, Parting::Refused), (today, None));
    for s in [dj_unmatched(), AutoMixSettings { filter_effects: false, ..dj() }, AutoMixSettings::default()] {
        let (p, other) = made(&a, &s, Parting::Ready);
        assert!(p.out_unsung_from_ms.is_none() && other.is_none(), "{}", p.reason);
    }
}

#[test]
fn dj_mixes_run_longer_and_loop_a_short_intro() {
    let beat = 60_000.0 / 128.0;
    // The drop eight bars in, the opening drums only.
    let b = TrackAnalysis { drop_ms: (120.0 + 32.0 * beat) as i64, drop_runup_tonal_db: -6.0, ..profiled(track(128.0), band) };
    let a = track(128.0);
    let smooth = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 12.0, ..Default::default() });
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!(p.duration_ms > smooth.duration_ms + 4 * 4 * beat as i64, "DJ {} against the short blend {}", p.reason, smooth.reason);
    let l = p.in_loop.expect(&p.reason);
    assert!(l.repeats >= 1 && (l.ms as f64 / (4.0 * beat)).round() as i64 % 4 == 0, "{l:?}: {}", p.reason);
    assert_eq!(p.in_start_ms, 120, "the loop is the opening from its first downbeat");
    lands_on_swap(&p, &a, b.drop_ms);
    check_skip(&p, &a, &b, 240_000);
    // A sung opening is not looped.
    let sung = TrackAnalysis { vocal_start_ms: 120, vocal_end_ms: 200_000, ..b.clone() };
    let p = plan(Some(&a), Some(&sung), 240_000, 240_000, &dj());
    assert_eq!(p.in_loop, None, "{}", p.reason);
    // The short blend never loops it.
    assert_eq!(smooth.in_loop, None, "{}", smooth.reason);
    // An opening that builds after a bar would drop back each time round: not looped.
    let building = TrackAnalysis { steady_intro_ms: (120.0 + 4.0 * beat) as i64, ..b.clone() };
    let p = plan(Some(&a), Some(&building), 240_000, 240_000, &dj());
    assert_eq!(p.in_loop, None, "{}", p.reason);
    // Nor one whose bars do not quite come round, the seam heard each time, or with a voice in them (a shout, a
    // backing "ooh"); bars that do still loop.
    let repeating = |r: f32, voice: f32| profiled(b.clone(), move |i| BarProfile { repeat1: Some(r), repeat4: Some(r), repeat8: Some(r), voice, ..band(i) });
    let p = plan(Some(&a), Some(&repeating(0.95, 0.0)), 240_000, 240_000, &dj());
    assert!(p.in_loop.is_some(), "{}", p.reason);
    for b in [repeating(0.77, 0.0), repeating(0.95, 0.15)] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(p.in_loop, None, "{}", p.reason);
    }
}

fn word_after_loop(after: i64) -> (TrackAnalysis, TransitionPlan) {
    let drop = 120 + 15_000;
    let intro_beats = (0..96).map(|i| crate::types::Beat {
        at_ms: 120 + (i as f64 * 60_000.0 / 128.0).round() as i64, downbeat: i % 4 == 0, sure: true,
    }).collect();
    let b = TrackAnalysis {
        drop_ms: drop, drop_runup_tonal_db: -6.0, intro_beats,
        vocal_start_ms: drop + after, vocal_end_ms: 200_000, ..profiled(track(128.0), band)
    };
    let p = plan(Some(&track(128.0)), Some(&b), 240_000, 240_000, &dj());
    (b, p)
}

#[test]
fn a_looped_opening_ends_before_the_first_word() {
    let (_, clear) = word_after_loop(30);
    assert_eq!(clear.in_loop, Some(InLoop { ms: 15_000, repeats: 1 }), "{}", clear.reason);
    for after in [0, 29] {
        let (b, p) = word_after_loop(after);
        assert_eq!(p.in_loop, Some(InLoop { ms: 7_500, repeats: 2 }), "{after}: {}", p.reason);
        let word = (b.vocal_start_ms - p.in_start_ms) as f64;
        assert!((p.wall_of_in_song(word) - (30_000 + after) as f64).abs() < 1.0, "{after}: {}", p.reason);
        assert_eq!(p.in_sample_ms(15_000.0), 0.0);
        assert_eq!(p.out_start_ms, clear.out_start_ms);
        assert_eq!(p.duration_ms, clear.duration_ms);
        assert_eq!(p.bass_swap, clear.bass_swap);
    }
}

#[test]
fn an_opening_loop_cannot_rely_on_voice_removal_arriving_in_time() {
    use crate::types::{HeldBack, Part};
    let (mut b, clear) = word_after_loop(30);
    b.vocal_start_ms -= 125;
    b.vocal_end_ms = b.vocal_start_ms + 200;
    let adjusted = |mut p: TransitionPlan, b: &TrackAnalysis| {
        loop_before_voice(&mut p, b);
        p
    };
    for db in [-60.0, -12.0] {
        let held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 20_000, db });
        let p = TransitionPlan { held_back, ..clear.clone() };
        let q = adjusted(p.clone(), &b);
        assert_eq!(q.in_loop, Some(InLoop { ms: 7_500, repeats: 2 }));
        assert_eq!(TransitionPlan { in_loop: p.in_loop, reason: p.reason.clone(), ..q }, p);
    }
    let long = TransitionPlan { in_loop: Some(InLoop { ms: 15_000, repeats: 2 }), ..clear.clone() };
    assert_eq!(adjusted(long.clone(), &b), long, "four repeats would exceed the limit");
    let joined = TransitionPlan { in_loop: None, ..clear.clone() };
    assert_eq!(adjusted(joined.clone(), &b), joined);
    for other in [
        TrackAnalysis { vocal_start_ms: 0, vocal_end_ms: 0, ..b.clone() },
        TrackAnalysis { vocal_start_ms: 7_600, ..b.clone() },
        TrackAnalysis { intro_beats: vec![], ..b.clone() },
        TrackAnalysis { intro_bars: vec![], ..b.clone() },
        profiled(b.clone(), |i| BarProfile { repeat1: Some(0.5), repeat4: Some(0.5), ..band(i) }),
    ] {
        assert_eq!(adjusted(clear.clone(), &other), clear);
    }
    b.intro_beats[17].at_ms += 80;
    assert_eq!(adjusted(clear.clone(), &b), clear);
}

#[test]
fn only_a_verified_instrumental_bar_can_cover_a_repeated_pickup() {
    use crate::types::{HeldBack, Part, VocalSpan};
    let (mut b, mut p) = word_after_loop(30);
    p.in_delay_ms = 250;
    p.duration_ms = 31_000;
    b.intro_bars[3].voice = 0.04;
    p.in_loop = Some(InLoop { ms: 7_500, repeats: 3 });
    b.vocal_start_ms = p.in_start_ms + 7_405;
    for repeats in [2, 3] {
        p.in_loop.as_mut().unwrap().repeats = repeats;
        for db in [None, Some(-60.0), Some(-12.0)] {
            p.held_back = db.map(|db| HeldBack { part: Part::Voice, from_ms: 0, at_ms: 20_000, db });
            let mut q = p.clone();
            loop_before_voice(&mut q, &b);
            assert_eq!(q.pickup_bar_ms(), Some(1_875));
            assert!(!q.sounds_same(&p));
            for pass in 0..=repeats {
                let t = (250 + pass * 7_500 + 7_405) as f64;
                assert_eq!(q.in_clock_ms(t), p.in_clock_ms(t));
                assert_eq!(q.in_sample_ms(t), if pass == repeats { 7_405.0 } else { 5_530.0 });
            }
            assert_eq!(TransitionPlan { loop_pickup: None, reason: p.reason.clone(), ..q.clone() }, p);
            q.squeeze(8_000);
            assert_eq!((q.in_loop, q.loop_pickup), (None, None));
        }
    }
    let unchanged = |mut q: TransitionPlan, b: &TrackAnalysis| {
        let before = q.clone();
        loop_before_voice(&mut q, b);
        assert_eq!(q, before);
    };
    unchanged(TransitionPlan { in_loop: None, ..p.clone() }, &b);
    unchanged(TransitionPlan { in_loop: Some(InLoop { ms: 7_500, repeats: 4 }), ..p.clone() }, &b);
    for at in [0, 7_200, 7_530] {
        unchanged(p.clone(), &TrackAnalysis { vocal_start_ms: p.in_start_ms + at, ..b.clone() });
    }
    unchanged(p.clone(), &TrackAnalysis { vocals: vec![VocalSpan { start_ms: 5_740, end_ms: 5_800 }], ..b.clone() });
    for spoil in [
        (|b: &mut TrackAnalysis| b.intro_beats[15].at_ms += 25) as fn(&mut TrackAnalysis),
        |b| b.intro_beats[16].sure = false,
        |b| b.intro_beats.truncate(16),
        |b| b.intro_bars.truncate(3),
        |b| b.intro_bars[2].repeat1 = None,
        |b| b.intro_bars[2].voice = 0.1,
        |b| b.intro_bars[3].low_db = -6.0,
        |b| b.intro_bars[3].chord = 7,
        |b| b.intro_bars[3].voice = 0.0,
        |b| b.intro_bars[2].pulse = 0.6,
        |b| b.intro_bars[2].repeat1 = Some(f32::NAN),
        |b| b.intro_beats_per_bar = 3,
        |b| b.duration_ms = 7_500,
    ] {
        let mut other = b.clone();
        spoil(&mut other);
        unchanged(p.clone(), &other);
    }
}

/// Into a drop, DJ thins the outgoing song out with a rising high-pass over the two bars before the swap;
/// The short blend leaves it whole.
#[test]
fn dj_builds_a_riser_into_the_drop() {
    let bar = 4.0 * 60_000.0 / 128.0;
    let b = TrackAnalysis { drop_ms: (120.0 + 16.0 * bar) as i64, ..track(128.0) };
    let a = track(128.0);
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    let swap = swap_at(&p);
    let h = p.high_pass.expect(&p.reason);
    assert_eq!((h.end_ms, h.from_hz), (swap, RISER_FROM_HZ), "{}", p.reason);
    assert!((150.0..=RISER_TO_HZ).contains(&h.to_hz), "its bass out, its body left: {h:?}");
    let riser = (p.out_song_ms(swap as f64) - p.out_song_ms(h.start_ms as f64)) / bar;
    assert!((riser - RISER_BARS as f64).abs() < 0.01, "{riser} bars of riser: {}", p.reason);
    let noise = p.noise.expect(&p.reason).window;
    assert_eq!((noise.start_ms, noise.end_ms), (h.start_ms, swap), "noise rises with it");
    lands_on_swap(&p, &a, b.drop_ms);
    let smooth = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!((smooth.high_pass, smooth.noise), (None, None), "{}", smooth.reason);
    let off = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { filter_effects: false, ..dj() });
    assert_eq!((off.high_pass, off.noise), (None, None), "filters off: {}", off.reason);
}

/// A tracker that slips half a beat for a stretch, or a band that plays on at another tempo, breaks an end in two:
/// the mix takes the stretch it wants, not the longest.
#[test]
fn a_mix_takes_the_steady_stretch_it_needs() {
    let beat = 500.0;
    let a = TrackAnalysis { outro_beats: beats_at(180_120.0, 240_000.0, |_| 0.0), ..track(120.0) };
    // The opening it would come in on is steady for 24 bars, then the count slips and runs on for longer.
    let at = |k: usize| 120.0 + beat * (k as f64 + if k >= 96 { 0.5 } else { 0.0 });
    let beats: Vec<crate::types::Beat> = (0..240).map(|k| crate::types::Beat { at_ms: at(k).round() as i64, downbeat: k % 4 == 0, sure: true }).collect();
    let b = TrackAnalysis { intro_beats: beats, intro_grid_from_ms: at(96) as i64, intro_grid_to_ms: at(239) as i64, intro_beat_offset_ms: at(96), ..track(120.0) };
    let found = other_grids(&at_start(&b).0, false, false);
    assert_eq!(found.len(), 1, "the one before the slip");
    assert!(grid_ok(&found[0]) && found[0].intro_grid_to_ms <= at(95) as i64 + 1 && found[0].intro_beats.len() == 96, "{:?}", found[0].intro_beats.len());
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched(), "{}", p.reason);
    assert!(p.in_start_ms < 10_000, "comes in on its opening: {} {}", p.in_start_ms, p.reason);
    // One grid all through leaves nothing else to try.
    assert!(other_grids(&at_start(&track(120.0)).0, false, false).is_empty());
}

#[test]
fn prefer_a_clean_phrase_over_a_slightly_louder_entrance() {
    let clean = |cost| rank_handoff(1.4, 1.0, 1.0, cost);
    let loud = |cost| rank_handoff(1.4, -4.0, 2.5, cost);
    assert!(loud(None) > clean(None));
    assert!(clean(Some(5.0)) > loud(Some(18.0)));
    assert!(loud(Some(80.0)) >= loud(None) - 0.25);
    assert!(clean(Some(0.0)) <= clean(None) + 0.25);
}

#[test]
fn a_singer_can_anticipate_the_first_hit_by_less_than_a_bar() {
    let n = Edge::LEVELS;
    let mut b = TrackAnalysis {
        vocal_start_ms: 8_640, vocal_end_ms: 90_000,
        head: Some(Edge { parts: vec![160; 4 * n], ..Edge::default() }), ..track(86.0)
    };
    let vocal = 3 * n;
    b.head.as_mut().unwrap().parts[vocal + 43..vocal + 51].fill(32);
    assert!(moves::enters_mid_line(&b, 9_300.0));
    assert!(!moves::enters_mid_line(&b, 8_700.0), "the attack belongs on the hit");
    b.head.as_mut().unwrap().parts[vocal + 43..vocal + 46].fill(160);
    assert!(!moves::enters_mid_line(&b, 9_300.0), "the voice starts on the hit");
}

#[test]
fn a_drop_over_two_already_locked_grooves_needs_no_roll() {
    let mut a = profiled(track(120.0), band);
    let mut b = a.clone();
    a.outro_beats = beats_at(180_120.0, 240_000.0, |_| 0.0);
    b.intro_beats = beats_at(120.0, 60_000.0, |_| 0.0);
    let mut p = blank(TransitionKind::BeatMatched, 220_120, 120, 20_000, String::new());
    p.in_fade_end_ms = 2_000;
    p.out_fade_start_ms = 12_000;
    let original = p.clone();
    assert!(!moves::roll(&mut p, &a, &b, 500.0, false));
    assert_eq!(p, original, "keep the original handoff and fade");
    // The BPM tags agree in both cases. Here the new song actually
    // stops for a bar, so the old kick can supply the missing build.
    b.intro_beats.retain(|beat| !(10_120..12_120).contains(&beat.at_ms));
    assert!(moves::roll(&mut p, &a, &b, 500.0, false));
}

#[test]
fn a_half_time_count_can_share_the_beat_but_an_offbeat_cannot() {
    let mut a = profiled(track(120.0), band);
    let mut b = a.clone();
    a.outro_beats = beats_at(180_120.0, 240_000.0, |_| 0.0);
    b.intro_bpm = 60.0;
    b.intro_beats = beats_at(120.0, 60_000.0, |_| 0.0);
    b.intro_beats.retain(|beat| beat.at_ms % 1_000 == 120);
    let p = blank(TransitionKind::BeatMatched, 220_120, 120, 20_000, String::new());
    assert!(moves::shared_groove(&p, &a, &b, 12_000.0, 500.0));
    for beat in &mut b.intro_beats { beat.at_ms += 250; }
    assert!(!moves::shared_groove(&p, &a, &b, 12_000.0, 500.0));
}

#[test]
fn a_roll_needs_time_to_hear_both_grooves_before_the_drop() {
    let mut a = profiled(track(120.0), band);
    a.outro_beats = beats_at(180_120.0, 240_000.0, |_| 0.0);
    let b = track(120.0);
    // Ten bars on the clock, but only two before the bass changes.
    // The first bar fades in and a roll would replace the entire second.
    let mut p = blank(TransitionKind::BeatMatched, 220_120, 0, 20_000, String::new());
    p.in_fade_end_ms = 2_000;
    p.out_fade_start_ms = 4_000;
    assert!(!moves::roll(&mut p, &a, &b, 500.0, false));
    assert_eq!(p.out_fade_end_ms, 20_000);
    assert!(p.roll.is_none());

    let clash = TrackAnalysis { key: camelot(6, false), ..b.clone() };
    assert!(moves::roll(&mut p.clone(), &a, &clash, 500.0, false));

    // The same pickup with an extra bar establishes the new song first.
    p.out_fade_start_ms = 6_000;
    assert!(moves::roll(&mut p, &a, &b, 500.0, false));
    assert!(!p.roll.unwrap().incoming);
}

#[test]
fn the_roll_ends_on_the_drop_and_leaves_the_singer_alone() {
    let beat = 60_000.0 / 128.0;
    let b = TrackAnalysis { drop_ms: (120.0 + 64.0 * beat) as i64, ..track(128.0) };
    let mut a = profiled(track(128.0), band);
    let build = |a: &TrackAnalysis, s: &AutoMixSettings| plan(Some(a), Some(&b), 240_000, 240_000, s);
    assert!(build(&a, &dj()).roll.is_none(), "no beat heard to roll");
    a.outro_beats = (381..=510).map(|k| crate::types::Beat {
        at_ms: (120.0 + k as f64 * beat).round() as i64, downbeat: k % 4 == 0, sure: true,
    }).collect();
    // Two bars, from the attack of a beat, silent just before the drop, over a filter closing in.
    let p = build(&a, &dj());
    let roll = p.roll.expect(&p.reason);
    let from = p.out_start_ms as f64 + p.out_heard_ms(roll.start_ms as f64) + 6.0;
    assert!(a.outro_beats.iter().any(|x| (x.at_ms as f64 - from).abs() <= 1.0), "{from}: {p:?}");
    assert_eq!(roll.end_ms, swap_at(&p));
    assert!(((roll.end_ms - roll.start_ms) as f64 - 8.0 * beat).abs() <= 8.0 && (roll.beat_ms - beat).abs() < 0.1, "{roll:?}");
    assert!(p.out_fade_end_ms - p.out_fade_start_ms <= 30 && p.out_tail.is_none() && p.echo.is_none(), "gone with the drop: {p:?}");
    assert!(p.high_pass.is_some_and(|h| h.start_ms < roll.end_ms && h.end_ms == roll.end_ms));
    // One bar straight after another mix like it.
    let next = build(&a, &after(TransitionKind::BeatMatched)).roll.unwrap();
    assert!(((next.end_ms - next.start_ms) as f64 - 4.0 * beat).abs() <= 8.0, "{next:?}");
    // Not a word of it.
    a.vocal_end_ms = p.out_start_ms + p.out_heard_ms((roll.end_ms - 100) as f64) as i64;
    a.vocal_start_ms = a.vocal_end_ms - 30_000;
    assert!(build(&a, &dj()).roll.is_none());
    assert!(build(&a, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() }).roll.is_none(), "not in the short blend");
}

/// A song sung to its last word leaves nothing of its own to roll: the next one's last bar before its drop is rolled
/// under it, which takes nothing from the way it goes out.
#[test]
fn a_song_sung_to_the_end_drops_out_of_the_next_ones_roll() {
    let beat = 60_000.0 / 128.0;
    let a = profiled(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 239_000, ..track(128.0) }, band);
    let mut b = profiled(TrackAnalysis { drop_ms: (120.0 + 64.0 * beat) as i64, ..track(128.0) }, band);
    let build = |b: &TrackAnalysis, s: &AutoMixSettings| plan(Some(&a), Some(b), 240_000, 240_000, s);
    let plain = build(&b, &dj());
    assert!(plain.roll.is_none(), "no beat heard to roll");
    b.intro_beats = (0..=128).map(|k| crate::types::Beat {
        at_ms: (120.0 + k as f64 * beat).round() as i64, downbeat: k % 4 == 0, sure: true,
    }).collect();
    let p = build(&b, &dj());
    let roll = p.roll.expect(&p.reason);
    assert!(roll.incoming && roll.end_ms == swap_at(&p) && ((roll.end_ms - roll.start_ms) as f64 - 4.0 * beat).abs() <= 8.0, "{roll:?}: {}", p.reason);
    let from = p.in_start_ms as f64 + p.in_song_ms(roll.start_ms as f64) + 6.0;
    assert!(b.intro_beats.iter().any(|x| (x.at_ms as f64 - from).abs() <= 1.0), "{from}: {p:?}");
    assert_eq!((p.out_fade_start_ms, p.out_fade_end_ms, p.out_tail), (plain.out_fade_start_ms, plain.out_fade_end_ms, plain.out_tail), "goes out as it did");
    // Neither a word of the next song nor a drummer's own time.
    let sung = TrackAnalysis { vocal_start_ms: b.drop_ms - 3_000, vocal_end_ms: 200_000, ..b.clone() };
    assert!(build(&sung, &dj()).roll.is_none(), "{}", build(&sung, &dj()).reason);
    let loose = TrackAnalysis { intro_stability: 0.8, ..b.clone() };
    assert!(build(&loose, &dj()).roll.is_none(), "{}", build(&loose, &dj()).reason);
}

#[test]
fn the_glow_clears_for_an_opening_voice_or_kick() {
    let a = TrackAnalysis { exit_ms: 234_000, ..track(128.0) };
    let reverb = |b: &TrackAnalysis| {
        let p = plan(Some(&a), Some(b), 240_000, 240_000, &AutoMixSettings { beat_match: false, ..Default::default() });
        p.reverb.expect(&p.reason)
    };
    let open = reverb(&track(120.0));
    for busy in [profiled(track(120.0), band), TrackAnalysis { vocal_start_ms: 350, vocal_end_ms: 220_000, ..track(120.0) }] {
        let short = reverb(&busy);
        assert_eq!(short.decay_s, 2.0);
        assert!(short.decay_s < open.decay_s && short.wet_db < open.wet_db);
    }
}

/// A track whose singing ends `bars_left` bars before its music does, with nothing after the music.
fn sung_until(bars_left: f64) -> (TrackAnalysis, i64) {
    let bar: f64 = 4.0 * 60_000.0 / 128.0;
    let end = 120.0 + bar * ((238_500.0 - 120.0) / bar).floor();
    let vocal_end = (end - bars_left * bar) as i64;
    (TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: vocal_end, ..track(128.0) }, vocal_end)
}

/// Two songs that cannot be locked and allow no move fade as long in DJ as in the short blend: eight bars, four over two
/// voices; a DJ set runs its songs into one another, not past each other.
#[test]
fn fallback_fades_run_their_bars() {
    let bar: f64 = 4.0 * 60_000.0 / 128.0;
    let (a, _) = sung_until(8.0);
    let quiet = track(181.0);
    let sung = TrackAnalysis { vocal_start_ms: 200, vocal_end_ms: 200_000, ..track(181.0) };
    let off = |style: MixStyle, max_transition_s: f32| AutoMixSettings { filter_effects: false, style, max_transition_s, max_tempo_change_pct: 0.999 * style.tempo_pct(), ..Default::default() };
    for (b, bars) in [(&quiet, 8.0), (&sung, 4.0)] {
        for s in [off(MixStyle::Dj, 40.0), off(MixStyle::ShortBlend, 40.0)] {
            let p = plan(Some(&a), Some(b), 240_000, 240_000, &s);
            assert_eq!(p.kind, TransitionKind::MixRampFade, "{:?}: {}", s.style, p.reason);
            assert!((p.out_fade_end_ms as f64 - bars * bar).abs() <= 1.0, "{:?}: {bars} bars: {p:?}", s.style);
        }
    }
}

/// A song dying away over its last bars (turning quiet well before its music ends): a fallback fade on its grid
/// leaves before it turns quiet, as an effect does, not over the dying tail with the next song rising from near
/// silence.
#[test]
fn fades_leave_before_a_song_turns_quiet() {
    let beat: f64 = 60_000.0 / 128.0;
    let a = TrackAnalysis { mixramp_end_ms: 226_000, ..sung_until(0.0).0 };
    let b = TrackAnalysis { vocal_start_ms: 200, vocal_end_ms: 200_000, beats_per_bar: 3, ..track(181.0) };
    for style in [MixStyle::Dj, MixStyle::ShortBlend] {
        let s = AutoMixSettings { filter_effects: false, style, max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::MixRampFade, "{}", p.reason);
        assert!((p.out_start_ms + p.duration_ms) as f64 <= 226_000.0 + beat + 1.0, "{p:?}");
    }
}

#[test]
fn mixes_wait_for_the_last_line() {
    // Sung to the last bar: the bass swaps once the line ends, not on the outro line before it.
    let (a, vocal_end) = sung_until(1.0);
    let b = track(128.0);
    let swap_in_a = |a: &TrackAnalysis, s: &AutoMixSettings| {
        let p = plan(Some(a), Some(&b), 238_500, 240_000, s);
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        p.out_start_ms as f64 + p.out_song_ms(swap_at(&p) as f64)
    };
    let half_beat = 30_000.0 / 128.0;
    for s in [AutoMixSettings { max_transition_s: 40.0, ..Default::default() }, dj()] {
        assert!(swap_in_a(&a, &s) >= vocal_end as f64 - half_beat, "{:?}", s.style);
        let unsung = TrackAnalysis { vocal_end_ms: 0, ..a.clone() };
        assert!(swap_in_a(&unsung, &s) < vocal_end as f64 - half_beat, "{:?}: unsung, it swaps earlier", s.style);
    }
}

#[test]
fn one_deck_advances_while_the_other_repeats() {
    let bar = 1_875;
    for left in [8.0, 10.0, 12.0, 14.0] {
        let a = sung_bars(sung_until(left).0);
        for lead in [4, 6, 8] {
            let b = TrackAnalysis {
                drop_ms: 120 + lead * bar, intro_end_ms: 120 + lead * bar, drop_runup_tonal_db: -6.0,
                ..profiled(track(128.0), band)
            };
            let p = plan(Some(&a), Some(&b), 238_500, 240_000, &dj());
            assert!(p.out_loop.is_none() || p.in_loop.is_none(), "{left} left, {lead} in: {}", p.reason);
            check_skip(&p, &a, &b, 238_500);
        }
    }
}

#[test]
fn a_repeated_riff_does_not_run_over_the_opening_verse() {
    let bar = 1_875;
    let a = sung_bars(sung_until(8.0).0);
    let b = TrackAnalysis {
        drop_ms: 120 + 16 * bar, intro_end_ms: 120 + 16 * bar, steady_intro_ms: 120 + 2 * bar,
        vocal_start_ms: 120 + 2 * bar, vocal_end_ms: 205_000, ..track(128.0)
    };
    let p = plan(Some(&a), Some(&b), 238_500, 240_000, &dj());
    let landing = p.in_start_ms as f64 + p.in_song_ms(swap_at(&p) as f64);
    assert!(p.out_loop.is_none() || landing <= (b.vocal_start_ms + 2 * bar) as f64, "{}", p.reason);
}

#[test]
fn dj_loops_the_bars_after_the_singing() {
    // Sung until eight bars from its end, under a 16-bar run-up from an intro too unsteady to loop: rather than lay
    // the run-up over the singing, DJ plays its own bars, then its last four round, the four before them unsung too
    // (a held last note trails the singing), heard at most three times and landing on the swap at their end;
    // The short blend plays the song's own bars.
    let (a, vocal_end) = sung_until(8.0);
    let bar = 4.0 * 60_000.0 / 128.0;
    let b = TrackAnalysis { drop_ms: (120.0 + 16.0 * bar) as i64, intro_end_ms: (120.0 + 16.0 * bar) as i64, steady_intro_ms: (120.0 + 2.0 * bar) as i64, ..track(128.0) };
    let sung = sung_bars(a.clone());
    let p = plan(Some(&sung), Some(&b), 238_500, 240_000, &dj());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    let l = p.out_loop.expect(&p.reason);
    assert!(l.at_ms > 0 && (p.out_start_ms + l.at_ms) as f64 >= vocal_end as f64 + 4.0 * bar - 1.0 && (l.ms as f64 - 4.0 * bar).abs() < 1.0, "{p:?}");
    let swap = swap_at(&p) as f64;
    assert!((p.out_heard_ms(swap - 1.0) - (l.at_ms + l.ms) as f64).abs() < 2.0 && plays_to_swap(&p) <= moves::MAX_LOOP_PLAYS + 1e-6, "on the swap at the slice's end: {p:?}");
    let smooth = plan(Some(&sung), Some(&b), 238_500, 240_000, &AutoMixSettings::default());
    assert_eq!(smooth.out_loop, None, "{}", smooth.reason);
    // Bars that do not come round four bars on would be heard to jump at the seam; bars that fade out, even 0.6 dB a
    // bar, jump back up each time round; bars with any voice in them repeat it; and the bars just after the singing
    // may hold its last note: none is looped, where the same bars unsung, level and alike are.
    let unsung = profiled(a.clone(), band);
    assert!(plan(Some(&unsung), Some(&b), 238_500, 240_000, &dj()).out_loop.is_some());
    let moving = profiled(a.clone(), |i| BarProfile { repeat1: Some(0.5), repeat4: Some(0.5), repeat8: Some(0.5), ..band(i) });
    let fading = profiled(a.clone(), |i| BarProfile { level_db: -4.0 * i as f32, ..band(i) });
    let fading_gently = profiled(a.clone(), |i| BarProfile { level_db: -0.6 * i as f32, ..band(i) });
    let voiced = profiled(a.clone(), |i| BarProfile { voice: 0.6, ..band(i) });
    let backing = profiled(a.clone(), |i| BarProfile { voice: 0.15, ..band(i) });
    let (just_sung, _) = sung_until(5.0);
    for a in [moving, fading, fading_gently, voiced, backing, sung_bars(just_sung)] {
        let p = plan(Some(&a), Some(&b), 238_500, 240_000, &dj());
        assert_eq!(p.out_loop, None, "{}", p.reason);
    }
}

/// Thirteen unsung bars at the end, the last one decaying, under a 16-bar run-up: DJ loops bars before the last,
/// four clear of the singing, lands on the swap at their end, then lets the song go on into its last bar rather
/// than skip it.
#[test]
fn a_loop_released_lets_the_song_go_on() {
    let bar: f64 = 4.0 * 60_000.0 / 128.0;
    let (a, vocal_end) = sung_until(13.0);
    let last = |x: &BarProfile| x.start_ms as f64 + bar > 238_500.0 - bar;
    let a = sung_bars(a);
    let a = TrackAnalysis { outro_bars: a.outro_bars.iter().map(|x| if last(x) { BarProfile { level_db: -12.0, ..*x } } else { *x }).collect(), ..a };
    let b = TrackAnalysis { drop_ms: (120.0 + 16.0 * bar) as i64, intro_end_ms: (120.0 + 16.0 * bar) as i64, steady_intro_ms: (120.0 + 2.0 * bar) as i64, ..track(128.0) };
    let p = plan(Some(&a), Some(&b), 238_500, 240_000, &dj());
    let l = p.out_loop.expect(&p.reason);
    let slice_end = (p.out_start_ms + l.at_ms + l.ms) as f64;
    assert!(l.rounds.is_some() && (p.out_start_ms + l.at_ms) as f64 >= vocal_end as f64 + 4.0 * bar - 1.0, "looped clear of the singing, then released: {p:?}");
    assert!(plays_to_swap(&p) <= moves::MAX_LOOP_PLAYS + 1e-6 && (p.out_heard_ms(swap_at(&p) as f64 - 1.0) - (l.at_ms + l.ms) as f64).abs() < 2.0, "{p:?}");
    assert!(p.out_start_ms as f64 + p.out_heard_ms(p.duration_ms as f64) > slice_end + 0.5 * bar, "the song goes on past the slice: {p:?}");
    check_skip(&p, &a, &b, 238_500);
}

/// A loop's seam is the best of three: the bar after the slice like its first, the bar before it like its last, or
/// the slice one texture from bar to bar; unmeasured, it is not known.
#[test]
fn a_loop_seam_is_how_the_slice_goes_round() {
    let bar = 2_000.0;
    let bars = |f: &dyn Fn(usize) -> BarProfile| (0..16).map(|i| BarProfile { start_ms: i as i64 * 2_000, ..f(i) }).collect::<Vec<_>>();
    let at = |r1: Option<f32>, r4: Option<f32>| BarProfile { repeat1: r1, repeat4: r4, ..Default::default() };
    let cases: [(Vec<BarProfile>, Option<f32>); 5] = [
        (bars(&|i| at(Some(0.3), Some(if i == 4 { 0.9 } else { 0.4 }))), Some(0.9)),
        (bars(&|i| at(Some(0.3), Some(if i == 3 { 0.85 } else { 0.4 }))), Some(0.85)),
        (bars(&|i| at(Some(if (4..7).contains(&i) { 0.95 } else { 0.2 }), Some(0.4))), Some(0.95)),
        (bars(&|i| at(Some(if (4..6).contains(&i) { 0.95 } else { 0.2 }), Some(0.4))), Some(0.4)),
        (bars(&|_| at(None, None)), None),
    ];
    for (i, (b, want)) in cases.into_iter().enumerate() {
        assert_eq!(moves::seam(&b, 4.0 * bar, 4, bar), want, "case {i}");
    }
    // Eight bars each like the next but drifting (a riser): the first four are not like the four after them.
    let drifting = bars(&|i| BarProfile { repeat8: Some(0.4), ..at(Some(0.95), Some(if i < 4 { 0.5 } else { 0.95 })) });
    assert_eq!(moves::seam(&drifting, 0.0, 8, bar), Some(0.5), "a build is not one texture");
    let level = bars(&|_| BarProfile { repeat8: Some(0.4), ..at(Some(0.95), Some(0.95)) });
    assert_eq!(moves::seam(&level, 0.0, 8, bar), Some(0.95), "a held texture is");
    // Read at another tempo octave, the stored bars' repeats are not the planner's.
    let b = bars(&|_| at(Some(0.95), Some(0.95)));
    assert_eq!(moves::seam(&b, 4.0 * bar, 4, bar / 2.0), None);
}

/// Only a measured seam at the same level and with the same spectrum identifies a continuous recording.
#[test]
fn album_seams_run_on_only_where_the_sound_carries_on() {
    let edge = |db: f32, tilt: f32| Some(Edge { db, levels: vec![], bass_percent: vec![], waveform: vec![], harmony: vec![], tuning: 0.0, parts: vec![], mids: vec![], highs: vec![], bands: (0..8).map(|i| db - 3.0 - tilt * i as f32).collect(), chroma: vec![1.0 / 12.0_f32.sqrt(); 12] });
    let with = |tail, head| (TrackAnalysis { tail, ..track(120.0) }, TrackAnalysis { head, ..track(120.0) });
    let cases = [
        (edge(-24.0, 2.0), edge(-21.0, 2.5), true),
        (edge(-24.0, 2.0), edge(-80.0, 2.0), false),
        (edge(-70.0, 2.0), edge(-68.0, 2.0), false),
        (edge(-24.0, 2.0), edge(-12.0, 2.0), false),
        (edge(-24.0, 0.0), edge(-24.0, 4.0), false),
        (None, edge(-21.0, 2.0), false),
    ];
    for (i, (tail, head, runs)) in cases.into_iter().enumerate() {
        let (a, b) = with(tail, head);
        assert_eq!(runs_on(Some(&a), Some(&b), 240_000, 240_000), runs, "case {i}");
    }
    let (a, b) = with(edge(-24.0, 2.0), edge(-24.0, 2.0));
    assert!(!runs_on(Some(&a), Some(&b), 200_000, 240_000), "a stale measurement cannot identify a continuous recording");
}

/// Under a released loop the song heard after its rounds is the song past its slice, not as far on as it was read:
/// a voice still singing there is one a bend would stretch.
#[test]
fn a_released_loop_is_heard_through_its_rounds() {
    let mut p = blank(TransitionKind::BeatMatched, 100_000, 0, 20_000, String::new());
    p.out_loop = Some(OutLoop { at_ms: 0, ms: 8_000, rounds: Some(1) });
    (p.tempo_ratio, p.bend) = (0.9, Some(Bend { start_ms: 16_500, end_ms: 20_000 }));
    assert!((p.out_heard_ms(16_500.0) - 8_500.0).abs() < 1.0, "half a second past the slice: {p:?}");
    let a = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 110_000, ..track(120.0) };
    assert!(stretched_singing(&p, &a, Room { out_dur: 240_000, in_dur: 240_000, max_len: 40_000, slows: None, loose: false, line: None, over: None }).is_some(), "the bend would stretch its last line: {p:?}");
}

#[test]
fn dj_tempo_bends_during_the_mix() {
    let (a, b) = (track(128.0), track(122.0));
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    let bend = p.bend.expect(&p.reason);
    assert_eq!((bend.end_ms, p.tempo_ramp_ms), (p.duration_ms, 0), "the incoming song is at its own tempo as the mix ends");
    let loop_end = p.in_loop.map_or(0, |l| l.ms * (l.repeats as i64 + 1));
    assert!(bend.start_ms >= loop_end && bend.start_ms <= swap_at(&p) && (p.in_ratio_at(p.duration_ms as f64) - 1.0).abs() < 1e-9, "{p:?}");
    // The outgoing song plays whole bars of its own under the bend, and the beats stay together.
    let bars = p.out_song_ms(p.duration_ms as f64) / (4.0 * 60_000.0 / 128.0);
    assert!(((bars * 4.0) - (bars * 4.0).round()).abs() < 0.01, "{bars} bars");
    swaps_on_both_downbeats(&p, &a, &b);
    for t in [bend.start_ms, (bend.start_ms + bend.end_ms) / 2, bend.end_ms] {
        let t = t as f64;
        assert!((p.in_ratio_at(t) - p.out_ratio_at(t) * p.tempo_ratio).abs() < 1e-9, "both decks at one tempo at {t}");
    }
    check_skip(&p, &a, &b, 240_000);
    // The short blend ramps after the mix.

    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert!(p.bend.is_none() && p.tempo_ramp_ms > 0, "{}", p.reason);
}

#[test]
fn a_half_time_match_must_not_need_two_solo_tempo_changes() {
    for (out, inc) in [(140.0, 80.0), (80.0, 140.0), (140.0, 70.0), (70.0, 140.0)] {
        let (a, b) = (profiled(track(out), band), profiled(track(inc), band));
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.out_glide.is_none() && p.out_rates.is_empty() && p.in_rates.is_empty(), "{p:?}");
        assert_eq!((p.tempo_ratio, p.tempo_ramp_ms), (1.0, 0), "{}", p.reason);
        if out == 70.0 || inc == 70.0 {
            assert!(p.kind.beat_matched() && p.duration_ms > 16_000, "{}", p.reason);
        } else {
            assert!(p.duration_ms > 0 && !p.kind.beat_matched(), "{}", p.reason);
        }
        check_skip(&p, &a, &b, 240_000);
    }
}

#[test]
fn a_wide_bend_finishes_inside_the_mix_or_leaves_the_verse_at_its_own_tempo() {
    let a = profiled(track(128.0), band);
    for bpm in [117.0, 140.0, 110.0] {
        let b = sung_bars(TrackAnalysis { vocal_start_ms: 750, vocal_end_ms: 190_000, ..track(bpm) });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.out_glide.is_none() && p.tempo_ramp_ms == 0 && p.in_start_ms < b.vocal_start_ms, "{p:?}");
        assert_eq!(p.in_ratio_at(p.duration_ms as f64), 1.0);
        if bpm == 110.0 {
            assert_eq!(p.tempo_ratio, 1.0);
        } else {
            let bend = p.bend.expect(&p.reason);
            assert!(bend.start_ms >= p.in_heard_ms() && bend.end_ms <= p.out_fade_end_ms);
            swaps_on_both_downbeats(&p, &a, &b);
        }
    }
}

/// A tempo gap past the style's limit is met halfway, in both styles: the outgoing song alone glides, two percent
/// a bar at most, to the tempo between the two; the incoming one comes in where the glide ends, both then at one
/// tempo, each within half the gap of its own, the swap on a downbeat; after it the incoming one eases back. Past
/// twice the limit no stretch meets it.
#[test]
fn tempos_past_the_limit_meet_halfway() {
    let a = track(128.0);
    for (s, bpm, met) in [(dj_apart(), 110.0, true), (dj_apart(), 104.0, false), (AutoMixSettings::default(), 118.0, true), (AutoMixSettings::default(), 110.0, false)] {
        let b = track(bpm);
        let pct = (128.0 / bpm - 1.0) * 100.0;
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        if !met {
            assert_ne!(p.kind, TransitionKind::BeatMatched, "{:?} {pct:.0} %: {}", s.style, p.reason);
            continue;
        }
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{:?} {pct:.0} %: {}", s.style, p.reason);
        let g = p.out_glide.expect(&p.reason);
        assert_eq!((g.window.start_ms, g.window.end_ms), (0, p.in_delay_ms), "the outgoing song glides alone until the incoming one comes in: {p:?}");
        let bars = p.out_song_ms(p.in_delay_ms as f64) / (4.0 * 60_000.0 / 128.0);
        let most = if s.style == MixStyle::Dj { DJ_RIDE_PCT[3] } else { 2.0 };
        assert!((g.to - 1.0).abs() * 100.0 <= most * bars + 0.01, "{bars} bars for {:.1} %", (g.to - 1.0) * 100.0);
        assert!((128.0 * g.to - bpm * p.tempo_ratio).abs() < 0.05, "one tempo: {p:?}");
        let half = ((128.0 / bpm).sqrt() - 1.0) * 100.0 + 0.1;
        assert!((g.to - 1.0).abs() * 100.0 <= half && (p.tempo_ratio - 1.0).abs() * 100.0 <= half, "each within half the gap: {p:?}");
        assert!(p.bend.is_none() && p.tempo_ramp_ms > 0, "eased back after: {p:?}");
        swaps_on_both_downbeats(&p, &a, &b);
        check_skip(&p, &a, &b, 240_000);
    }
}

#[test]
fn a_slowdown_may_be_wider_than_the_speed_up_that_mirrors_it() {
    // 9.91 % slower is within a tenth; the way back would go 11 % fast.
    let p = plan(Some(&track(100.0)), Some(&track(111.0)), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && p.bend.is_none() && p.tempo_ramp_ms > 0, "{}", p.reason);
}

#[test]
fn a_tempo_limit_override_also_controls_meeting_halfway() {
    let (a, b) = (profiled(track(128.0), band), profiled(track(114.0), band));
    for max_tempo_change_pct in [0.0, 3.0, f32::NAN] {
        let s = AutoMixSettings { max_tempo_change_pct, ..dj() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert!(p.out_glide.is_none() && p.tempo_ratio == 1.0, "{}", p.reason);
    }
    let b = track(100.);
    let a = track(121.5);
    let preset = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(preset.tempo_ratio > 1.11 && preset.tempo_ratio <= 1.12, "{}", preset.reason);
    let limited = AutoMixSettings { max_tempo_change_pct: 11., ..dj() };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &limited);
    assert!(p.tempo_ratio <= 1.11 && tempo_reach(&limited) < 0.215, "{}", p.reason);
}

#[test]
fn a_tempo_change_respects_the_overlap_limit_in_wall_time() {
    let a = track(128.0);
    for (style, bpm) in [(MixStyle::Dj, 122.0), (MixStyle::ShortBlend, 118.0)] {
        let s = AutoMixSettings { style, max_transition_s: 8.0, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let p = plan(Some(&a), Some(&track(bpm)), 240_000, 240_000, &s);
        assert!(p.kind.beat_matched(), "{p:?}");
        assert!(p.duration_ms - p.in_delay_ms <= 8_000, "{p:?}");
    }
}

#[test]
fn a_solo_glide_needs_music_through_the_entry() {
    let b = track(114.0);
    let mut a = track(128.0);
    let make = |a: &TrackAnalysis| plan(Some(a), Some(&b), 240_000, 240_000, &dj());
    let p = make(&a);
    assert!(p.out_glide.is_some());
    let mut tail = Edge { levels: vec![30; Edge::LEVELS], ..Edge::default() };
    let landing = p.out_start_ms + p.out_song_ms(p.in_delay_ms as f64) as i64;
    let from = ((landing - 180_000 - 1500) / Edge::LEVEL_MS) as usize;
    tail.levels[from..].fill(72);
    a.tail = Some(tail);
    let replanned = make(&a);
    let lands = |p: &TransitionPlan| p.out_start_ms + p.out_song_ms(p.in_delay_ms as f64) as i64;
    assert!(replanned.out_glide.is_none() || lands(&replanned) <= landing - 1500, "{replanned:?}");
}

#[test]
fn dj_lands_the_drop_on_the_last_one() {
    let bar = 4.0 * 60_000.0 / 128.0;
    // The last chorus 20 bars before the last downbeat, the incoming drop eight bars in.
    let a = TrackAnalysis { last_drop_ms: (120.0 + 107.0 * bar) as i64, ..track(128.0) };
    let b = TrackAnalysis { drop_ms: (120.0 + 8.0 * bar) as i64, ..track(128.0) };
    let b = TrackAnalysis { vocal_start_ms: b.drop_ms, vocal_end_ms: 200_000, ..b };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.reason.contains("double drop"), "{}", p.reason);
    lands_on_swap(&p, &a, b.drop_ms);
    assert!((p.out_start_ms as f64 + p.out_song_ms(swap_at(&p) as f64) - a.last_drop_ms as f64).abs() < 2.0, "{p:?}");
    check_skip(&p, &a, &b, 240_000);
    // Not in the short blend, not over two voices, not across keys that do not blend.
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert!(!p.reason.contains("double drop"), "{}", p.reason);
    let sung = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: a.last_drop_ms + (8.0 * bar) as i64, ..a.clone() };
    let p = plan(Some(&sung), Some(&b), 240_000, 240_000, &dj());
    assert!(!p.reason.contains("double drop"), "{}", p.reason);
    let far = TrackAnalysis { key: camelot(2, false), ..b.clone() };
    let p = plan(Some(&a), Some(&far), 240_000, 240_000, &dj());
    assert!(!p.reason.contains("double drop"), "{}", p.reason);
}

/// `check_skip` without analyses.
fn check_skip_blind(p: &TransitionPlan, out_dur: i64) {
    assert!(p.in_start_ms <= MAX_SKIP_MS && out_dur - (p.out_start_ms + p.duration_ms) <= MAX_SKIP_MS, "{p:?}");
}

#[test]
fn unanalysed_is_equal_power_fade() {
    let s = AutoMixSettings { max_transition_s: 8.0, ..Default::default() };
    let p = plan(None, None, 200_000, 180_000, &s);
    assert_eq!(p.kind, TransitionKind::EqualPowerFade);
    assert_eq!(p.fade_curve, FadeCurve::EqualPower);
    assert_eq!((p.out_start_ms, p.in_start_ms, p.duration_ms), (192_000, 0, 8000));
    assert_eq!((p.bass_swap, p.low_pass, p.tempo_ratio), (None, None, 1.0));
    check_skip_blind(&p, 200_000);
    // Capped, and at most a third of a short track.
    let p = plan(None, None, 200_000, 180_000, &AutoMixSettings { max_transition_s: 30.0, ..Default::default() });
    assert_eq!(p.duration_ms, 12_000);
    let p = plan(None, None, 200_000, 36_000, &AutoMixSettings { max_transition_s: 30.0, ..Default::default() });
    assert_eq!(p.duration_ms, 12_000);
    let p = plan(None, None, 200_000, 33_000, &AutoMixSettings { max_transition_s: 30.0, ..Default::default() });
    assert_eq!(p.duration_ms, 11_000);
}

/// An interlude or a skit plays whole: nothing is mixed into it or out of it, analysed or not.
#[test]
fn an_interlude_is_not_mixed() {
    let s = AutoMixSettings { max_transition_s: 8.0, ..Default::default() };
    let (song, skit) = (track(128.0), TrackAnalysis { duration_ms: 9_000, ..track(128.0) });
    for (out, inc, out_ms, in_ms) in [(None, None, 200_000, 9_000), (None, None, 9_000, 200_000), (Some(&song), Some(&skit), 240_000, 9_000), (Some(&skit), Some(&song), 9_000, 240_000)] {
        let p = plan(out, inc, out_ms, in_ms, &s);
        assert_eq!((p.kind, p.out_start_ms, p.in_start_ms, p.duration_ms), (TransitionKind::Gapless, out_ms, 0, 0), "{}", p.reason);
    }
    assert_ne!(plan(None, None, 200_000, INTERLUDE_MS, &s).kind, TransitionKind::Gapless);
}

#[test]
fn stale_analysis_and_album_order() {
    // Stale analysis ignored.
    let a = TrackAnalysis { duration_ms: 300_000, ..track(128.0) };
    let p = plan(Some(&a), None, 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.kind, TransitionKind::EqualPowerFade);

    // Same album in order is gapless.
    let s = AutoMixSettings { gapless: true, ..Default::default() };
    let p = plan(Some(&track(128.0)), Some(&track(128.0)), 240_000, 240_000, &s);
    assert_eq!(p.kind, TransitionKind::Gapless);
    assert_eq!((p.out_start_ms, p.in_start_ms, p.duration_ms), (240_000, 0, 0));
}

/// Where the bass has changed hands, relative to the start of the mix.
fn swap_at(p: &TransitionPlan) -> i64 {
    p.bass_swap.map_or(-1, |s| s.at_ms + s.len_ms)
}

/// Where `t` of the incoming track (its own time) is heard, relative to the start of the mix.
fn lands(p: &TransitionPlan, t: i64) -> f64 {
    (t - p.in_start_ms) as f64 / p.tempo_ratio
}

/// Whether `t` of the outgoing track is on one of its downbeats.
fn on_downbeat(a: &TrackAnalysis, t: f64) -> bool {
    let beats = (t - a.beat_offset_ms) / (60_000.0 / a.bpm);
    (beats - beats.round()).abs() < 0.01 && (beats.round() as i64).rem_euclid(4) == a.downbeat_phase as i64
}

/// An end whose grid holds over a run of it only (a live band's steady bars) is mixed inside the run.
#[test]
fn mixes_play_where_the_end_grids_hold() {
    let (beat, bar) = (60_000.0 / 128.0, 4.0 * 60_000.0 / 128.0);
    let (a, b) = (track(128.0), TrackAnalysis { drop_ms: (120.0 + 32.0 * 60_000.0 / 128.0) as i64, ..track(128.0) });
    let heard = |p: &TransitionPlan| (p.out_start_ms as f64, p.out_loop.map_or(locked_to(p), |_| p.out_start_ms as f64 + p.out_held_ms()));
    let played = |p: &TransitionPlan| (p.in_start_ms as f64, p.in_start_ms as f64 + p.in_song_ms(p.duration_ms as f64));
    let free = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert_eq!(free.kind, TransitionKind::BeatMatched, "{}", free.reason);
    // The outgoing grid holds up to 2 bars before where the free mix ends, the incoming one from 2 bars in.
    let to = (heard(&free).1 - 2.0 * bar) as i64;
    let a_held = TrackAnalysis { outro_grid_from_ms: to - (24.0 * bar) as i64, outro_grid_to_ms: to, ..a.clone() };
    let from = (120.0 + 2.0 * bar) as i64;
    let b_held = TrackAnalysis { intro_grid_from_ms: from, intro_grid_to_ms: from + (24.0 * bar) as i64, ..b.clone() };
    let p = plan(Some(&a_held), Some(&b_held), 240_000, 240_000, &dj());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    let ((o0, o1), (i0, i1)) = (heard(&p), played(&p));
    assert!(o0 >= a_held.outro_grid_from_ms as f64 - beat / 2.0 && o1 <= to as f64 + beat / 2.0, "outgoing {o0}..{o1} past {to}: {p:?}");
    assert!(i0 >= from as f64 - beat / 2.0 && i1 <= b_held.intro_grid_to_ms as f64 + beat / 2.0, "incoming {i0}..{i1}: {p:?}");
    check_skip(&p, &a_held, &b_held, 240_000);
    // Gridded over the whole song instead, the span says nothing.
    let weak = TrackAnalysis { outro_bpm_confidence: 0.1, ..a_held.clone() };
    assert_eq!(at_end(&weak).0.outro_grid_to_ms, 0);
}

#[test]
fn confident_grids_beat_match() {
    let s = AutoMixSettings::default();
    let (a, b) = (track(128.0), track(124.0));
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    check_skip(&p, &a, &b, 240_000);
    assert!((p.tempo_ratio - 128.0 / 124.0).abs() < 1e-9);
    assert!(p.keep_pitch);
    assert_eq!(p.tempo_ramp_beats, 32, "a 3 % change ramps back over 8 bars");
    let (beat, bar) = (60_000.0 / 128.0, 4.0 * 60_000.0 / 128.0);
    // The whole 8-bar intro under the outgoing song, the swap at its end, one beat of tail (16 s at 128 BPM).
    assert_eq!(p.in_start_ms, 120);
    assert!((p.duration_ms as f64 - 8.0 * bar - beat).abs() <= 1.0, "{}: {}", p.duration_ms, p.reason);
    assert!((lands(&p, b.intro_end_ms) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
    assert!(on_downbeat(&a, p.out_start_ms as f64) && on_downbeat(&a, (p.out_start_ms + swap_at(&p)) as f64), "{}", p.out_start_ms);
    assert_eq!(p.bass_swap.unwrap().len_ms, bar.round() as i64, "The short blend hands the bass over across a bar");
    assert_eq!((p.in_fade_start_ms, p.in_fade_end_ms), (0, swap_at(&p)));
    assert_eq!((p.out_fade_start_ms, p.out_fade_end_ms), (swap_at(&p), p.duration_ms));
    assert_eq!(p.fade_curve, FadeCurve::SineSquared);
    assert_eq!(p.low_pass, None, "same key: no low-pass");
    assert_eq!(p.in_gain_db, 0.0, "loudness matching is off by default");
    assert!(p.reason.contains("same key") && p.reason.contains("end of the intro"), "{}", p.reason);

    // With room for more, a longer tail after the swap.
    let long = AutoMixSettings { max_transition_s: 40.0, ..Default::default() };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &long);
    assert!(p.duration_ms as f64 > 9.0 * bar && p.duration_ms <= 40_000, "{}", p.reason);
    assert!((lands(&p, b.intro_end_ms) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
    check_skip(&p, &a, &b, 240_000);
}

#[test]
fn enters_on_the_drop() {
    // Intro ends 4 bars in, drop 8 bars in: the swap is on the drop.
    let beat: f64 = 60_000.0 / 128.0;
    let b = TrackAnalysis { intro_end_ms: (120.0 + 16.0 * beat) as i64, drop_ms: (120.0 + 32.0 * beat) as i64, ..track(128.0) };
    let a = track(128.0);
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!((lands(&p, b.drop_ms) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
    assert!(p.reason.contains("on the drop"), "{}", p.reason);
    assert_eq!(p.in_start_ms, 120, "the whole run-up fits: nothing skipped");
    check_skip(&p, &a, &b, 240_000);

    // Drop 12 bars in: 4 bars (7.5 s) skipped to reach it. 20 bars in would skip 22 s: never.
    let b = TrackAnalysis { drop_ms: (120.0 + 48.0 * beat) as i64, intro_end_ms: (120.0 + 48.0 * beat) as i64, ..track(128.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert!((lands(&p, b.drop_ms) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
    assert_eq!(p.in_start_ms, (120.0 + 16.0 * beat).round() as i64, "{}", p.reason);
    check_skip(&p, &a, &b, 240_000);
    let b = TrackAnalysis { drop_ms: (120.0 + 80.0 * beat) as i64, intro_end_ms: (120.0 + 80.0 * beat) as i64, ..track(128.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    check_skip(&p, &a, &b, 240_000);
    assert!(lands(&p, b.drop_ms) > swap_at(&p) as f64, "the drop is out of reach: {}", p.reason);
    let long = AutoMixSettings { max_transition_s: 45.0, ..Default::default() };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &long);
    assert!((lands(&p, b.drop_ms) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
    check_skip(&p, &a, &b, 240_000);
}

#[test]
fn chordless_runup_escapes_key_cap() {
    // Camelot 2 caps chords over chords at 8 bars; a 16-bar drum run-up still fits whole, a pad one does not.
    let beat: f64 = 60_000.0 / 128.0;
    let a = track(128.0);
    let drop = (120.0 + 64.0 * beat) as i64;
    let drums = TrackAnalysis { key: camelot(2, false), drop_ms: drop, intro_end_ms: drop, drop_runup_tonal_db: -12.0, ..track(128.0) };
    let long = AutoMixSettings { max_transition_s: 40.0, ..Default::default() };
    let p = plan(Some(&a), Some(&drums), 240_000, 240_000, &long);
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!((lands(&p, drop) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
    assert_eq!(p.in_start_ms, 120, "the whole intro under the outgoing song: {}", p.reason);
    assert!(p.reason.contains("without chords"), "{}", p.reason);
    check_skip(&p, &a, &drums, 240_000);
    let pads = TrackAnalysis { drop_runup_tonal_db: -1.0, ..drums };
    let p = plan(Some(&a), Some(&pads), 240_000, 240_000, &long);
    assert!(p.duration_ms as f64 <= 8.25 * 4.0 * beat + 1.0, "{}", p.reason);
    check_skip(&p, &a, &pads, 240_000);
}

#[test]
fn instrumental_intro_starts_on_the_last_drop_and_lands_on_the_outro_phrase() {
    let bar = 2_000;
    let mut a = profiled(track(120.0), band);
    let last = a.outro_bars.last().unwrap().start_ms + bar;
    a.last_drop_ms = last - 16 * bar;
    a.outro_start_ms = a.last_drop_ms - 4 * bar;
    let b = profiled(TrackAnalysis { intro_end_ms: 120 + 16 * bar, ..track(120.0) }, band);
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert_eq!(p.out_start_ms, a.last_drop_ms, "{}", p.reason);
    assert_eq!(p.in_start_ms, 120);
    assert_eq!(p.in_delay_ms, 0);
    assert_eq!(p.out_start_ms + swap_at(&p), last);
}

#[test]
fn swaps_on_phrase_lines() {
    // A 16-bar intro into a 16 s mix: a run-up of 4 or 8 bars, never 6.
    let beat: f64 = 60_000.0 / 128.0;
    let a = track(128.0);
    let b = TrackAnalysis { drop_ms: (120.0 + 64.0 * beat) as i64, intro_end_ms: (120.0 + 64.0 * beat) as i64, drop_runup_tonal_db: -12.0, ..track(128.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    let runup = swap_at(&p) as f64 / (4.0 * beat);
    assert!((runup - 4.0).abs() < 0.01 || (runup - 8.0).abs() < 0.01, "{runup}: {}", p.reason);
    check_skip(&p, &a, &b, 240_000);

    // Full start swaps on phrase line.
    // No intro or drop: in on the first downbeat, swap on a four-bar line.
    let b = TrackAnalysis { intro_end_ms: 100, ..track(128.0) };
    let a = track(128.0);
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert_eq!(p.in_start_ms, 120);
    let bar = 4.0 * 60_000.0 / 128.0;
    let swap_bars = swap_at(&p) as f64 / bar;
    assert!(swap_bars.round() > 0.0 && (swap_bars - swap_bars.round()).abs() < 0.01 && swap_bars.round() as i64 % 4 == 0, "{swap_bars}: {}", p.reason);
    assert!(on_downbeat(&a, (p.out_start_ms + swap_at(&p)) as f64));
}

#[test]
fn near_keys_filter() {
    let a = track(128.0);
    let b = TrackAnalysis { key: camelot(7, false), ..track(124.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() });
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!(p.reason.contains("harmonic"), "{}", p.reason);
    let bar = 4.0 * 60_000.0 / 128.0;
    assert!(p.duration_ms as f64 > 9.0 * bar, "{}", p.duration_ms);
    assert_eq!(p.low_pass.map(|f| f.to_hz), Some(SWEEP_TO_HZ_SOFT), "soft low-pass");

    // Key distance two opens high pass.
    let a = track(128.0);
    let b = TrackAnalysis { key: camelot(2, false), ..track(128.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() });
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!(p.reason.contains("filter-open"), "{}", p.reason);
    assert!(p.duration_ms as f64 <= 8.25 * 4.0 * 60_000.0 / 128.0 + 1.0, "{}", p.duration_ms);
    assert!(p.high_pass.is_some_and(|f| f.to_hz > 500.0), "filter-open high-pass");
    assert_eq!(p.low_pass, None);
}

#[test]
fn short_outro_loops_unless_sung() {
    // Five bars of outgoing music, an 8-bar incoming intro: the last four outgoing bars loop under the run-up; of
    // six, a last bar that decays is left out of the loop, which ends on the bar before it.
    let beat = 60_000.0 / 128.0;
    let music = (5.0 * 4.0 * beat) as i64;
    let a = TrackAnalysis {
        silence_start_ms: 238_500 - music,
        silence_end_ms: 238_500,
        outro_start_ms: 238_500 - music,
        mixramp_end_ms: 238_500 - music / 2,
        ..track(128.0)
    };
    let a = profiled(a, band);
    let b = track(128.0);
    let bar = 4.0 * beat;
    let last = |x: &BarProfile| x.start_ms as f64 + bar > 238_500.0 - bar;
    let decaying = TrackAnalysis {
        outro_bars: a.outro_bars.iter().map(|x| if last(x) { BarProfile { level_db: -12.0, ..*x } } else { *x }).collect(),
        silence_start_ms: a.silence_start_ms - bar as i64,
        outro_start_ms: a.outro_start_ms - bar as i64,
        ..a.clone()
    };
    for (a, ends_on_last) in [(&a, true), (&decaying, false)] {
        let p = plan(Some(a), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        let l = p.out_loop.expect(&p.reason);
        assert!(p.reason.contains("remix"), "{}", p.reason);
        assert!(p.duration_ms > l.ms);
        assert_eq!(p.in_start_ms, 120, "{}", p.reason);
        check_skip(&p, a, &b, 240_000);
        let slice_end = (p.out_start_ms + l.at_ms + l.ms) as f64;
        assert_eq!(a.outro_bars.iter().any(|x| last(x) && (x.start_ms as f64) < slice_end), ends_on_last, "{p:?}");
    }
    // Bars that do not come round are not looped even where nothing else fits.
    let moving = TrackAnalysis { outro_bars: a.outro_bars.iter().map(|x| BarProfile { repeat1: Some(0.5), repeat4: Some(0.5), repeat8: Some(0.5), ..*x }).collect(), ..a.clone() };
    let p = plan(Some(&moving), Some(&b), 240_000, 240_000, &dj());
    assert_eq!(p.out_loop, None, "{}", p.reason);
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, ..a });
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() });
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert_eq!(p.out_loop, None, "{}", p.reason);
    check_skip(&p, &a, &b, 240_000);
}

#[test]
fn tempo_matched() {
    let a = TrackAnalysis { bpm: 64.0, ..track(128.0) };
    let b = track(128.0);
    let s = AutoMixSettings { out_tag_bpm: 128.0, max_transition_s: 40.0, ..Default::default() };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!((p.tempo_ratio - 1.0).abs() < 0.01, "folded to tag: ratio {}", p.tempo_ratio);

    // Half and double tempo match.
    let p = plan(Some(&track(174.0)), Some(&track(88.0)), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!((p.tempo_ratio - 174.0 / 176.0).abs() < 1e-9);
    assert_eq!(p.tempo_ramp_beats, 16);

    // Drifting band matched on end grids.
    let a = TrackAnalysis { stability: 0.0, ..track(128.0) };
    let b = TrackAnalysis { stability: 0.0, ..track(126.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    check_skip(&p, &a, &b, 240_000);

    // Mixes at outro tempo.
    let a = TrackAnalysis { bpm: 100.0, ..track(128.0) };
    let p = plan(Some(&a), Some(&track(128.0)), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert_eq!(p.tempo_ratio, 1.0, "the ends already agree: {}", p.reason);
}

/// Past the tempo limits a pair is not beat-matched: the short blend melts it over instead.
#[test]
fn tempo_limits_hand_over() {
    let (a, b) = (track(128.0), track(104.0)); // 23 %: past twice the short blend's 6 %
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert!(p.kind == TransitionKind::FilterRide && p.reason.contains("melt") && p.reason.contains("tempo gap"), "{}", p.reason);
    check_skip(&p, &a, &b, 240_000);

    let b = track(125.0); // 2.4 %: fine for time-stretch, too much for varispeed
    let s = AutoMixSettings { keep_pitch: false, ..Default::default() };
    assert_ne!(plan(Some(&a), Some(&b), 240_000, 240_000, &s).kind, TransitionKind::BeatMatched);
    let b = track(126.0); // 1.6 %
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
    assert_eq!(p.kind, TransitionKind::BeatMatched);
    assert!(!p.keep_pitch);

    let off = AutoMixSettings { beat_match: false, ..Default::default() };
    let p = plan(Some(&a), Some(&a), 240_000, 240_000, &off);
    assert_ne!(p.kind, TransitionKind::BeatMatched);
    assert!(p.reason.contains("beat matching off"));
}

#[test]
fn weak_grids_are_not_beat_matched() {
    let a = track(128.0);
    for b in [
        TrackAnalysis { bpm_confidence: 0.2, intro_bpm_confidence: 0.2, ..track(128.0) },
        TrackAnalysis { stability: 0.3, intro_stability: 0.3, ..track(128.0) },
        TrackAnalysis { bpm: 0.0, intro_bpm: 0.0, ..track(128.0) },
    ] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert_ne!(p.kind, TransitionKind::BeatMatched, "{b:?}");
        assert!(p.reason.contains("no reliable beat grid"));
    }

    // One grid aligns the fade (filters off, so no melt or afterglow is there to take it).
    // Outgoing grid only: 8 bars from an outgoing downbeat.
    let dry = AutoMixSettings { filter_effects: false, ..Default::default() };
    let (a, b) = (track(128.0), TrackAnalysis { bpm_confidence: 0.2, intro_bpm_confidence: 0.2, ..track(128.0) });
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dry);
    assert_eq!(p.kind, TransitionKind::MixRampFade);
    assert!(p.reason.contains("downbeat-aligned") && p.reason.contains("bars out"), "{}", p.reason);
    check_skip(&p, &a, &b, 240_000);
    let beat = 60_000.0 / 128.0;
    assert!((p.duration_ms as f64 - 8.0 * 4.0 * beat).abs() <= 1.0, "{}", p.duration_ms);
    let beats = (p.out_start_ms as f64 - 120.0) / beat;
    assert!((beats - beats.round()).abs() < 0.01 && (beats.round() as i64) % 4 == 0, "{beats}");

    // Incoming grid only: in on its first downbeat.
    let (a, b) = (TrackAnalysis { stability: 0.3, outro_stability: 0.3, ..track(128.0) }, track(128.0));
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dry);
    assert!(p.reason.contains("bars in"), "{}", p.reason);
    check_skip(&p, &a, &b, 240_000);
    assert_eq!(p.in_start_ms, 120);
}

/// `n` bars of `bar` ms from `from`, each as `f` makes it from its index. `dyn`, like the other helpers every test here
/// calls with a closure of its own: a generic one is compiled and optimized again for each.
fn bars(from: f64, bar: f64, n: usize, f: &dyn Fn(usize) -> BarProfile) -> Vec<BarProfile> {
    (0..n).map(|i| BarProfile { start_ms: (from + i as f64 * bar).round() as i64, ..f(i) }).collect()
}

/// A band bar: drums on every beat and the bass, unsung.
fn band(_: usize) -> BarProfile {
    BarProfile { level_db: 0.0, low_db: 0.0, pulse: 1.0, voice: 0.0, repeat1: Some(0.9), repeat4: Some(0.9), repeat8: Some(0.9), ..Default::default() }
}

/// A band's bar held back: its beat too far under a full band's to be set against it, the opening a long ride
/// is for.
fn held_back(i: usize) -> BarProfile {
    BarProfile { level_db: -10.0, low_db: -10.0, ..band(i) }
}

/// `t` with its opening's grid holding over its first two bars only: nothing locks to it, no loop ramp included.
fn loose(t: TrackAnalysis) -> TrackAnalysis {
    let bar = 4.0 * 60_000.0 / t.bpm;
    TrackAnalysis { intro_grid_from_ms: t.beat_offset_ms as i64, intro_grid_to_ms: (t.beat_offset_ms + 2.0 * bar) as i64, ..t }
}

/// `t` profiled as a band, its bars sung up to its singing's end.
fn sung_bars(t: TrackAnalysis) -> TrackAnalysis {
    let p = profiled(t.clone(), band);
    let sung = |x: &BarProfile| x.start_ms < t.vocal_end_ms && x.start_ms + bar_ms(&t) as i64 > t.vocal_start_ms;
    let voiced = |bars: &[BarProfile]| bars.iter().map(|x| BarProfile { voice: if sung(x) { 1.0 } else { 0.0 }, ..*x }).collect();
    TrackAnalysis { outro_bars: voiced(&p.outro_bars), intro_bars: voiced(&p.intro_bars), ..p }
}

/// `t`'s last 32 bars and first 32 as `f` makes them.
fn profiled(t: TrackAnalysis, f: impl Fn(usize) -> BarProfile) -> TrackAnalysis {
    profiled_by(t, &f)
}

fn profiled_by(t: TrackAnalysis, f: &dyn Fn(usize) -> BarProfile) -> TrackAnalysis {
    let bar = 4.0 * 60_000.0 / t.bpm;
    let last = t.beat_offset_ms + ((t.silence_end_ms as f64 - t.beat_offset_ms) / bar).floor() * bar - bar;
    TrackAnalysis { outro_bars: bars(last - 31.0 * bar, bar, 32, f), intro_bars: bars(t.beat_offset_ms, bar, 32, f), ..t }
}

#[test]
fn switch_before_the_hidden_track_even_when_its_last_note_is_the_loudest() {
    let mut tail = Edge { levels: vec![36; Edge::LEVELS], ..Edge::default() };
    tail.levels[200..260].fill(200);
    tail.levels[260..290].fill(22);
    let mut a = sung_bars(TrackAnalysis {
        tail: Some(tail), exit_ms: 220_000, gap_ms: 220_000, gap_end_ms: 232_000,
        silence_end_ms: 238_000, vocal_start_ms: 14_000, vocal_end_ms: 220_000,
        ..track(150.0)
    });
    a.outro_bars.retain(|bar| bar.start_ms < a.gap_ms);
    let b = sung_bars(TrackAnalysis {
        head: Some(Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() }),
        vocal_start_ms: 6_000, vocal_end_ms: 180_000, ..track(98.0)
    });
    let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &dj());
    check_skip(&p, &a, &b, a.duration_ms);
    assert!(p.out_start_ms + p.in_heard_ms() <= a.gap_ms + MIN_FADE_MS, "{p:?}");
    assert!(p.out_start_ms as f64 + p.out_held_ms() >= a.vocal_end_ms as f64, "{p:?}");
    assert_eq!(hidden_track(&a, a.duration_ms), Some((220_000.0, 232_000.0)));
    a.vocal_end_ms += 1_000;
    assert_eq!(hidden_track(&a, a.duration_ms), None);
    a.vocal_end_ms = a.gap_ms;
    a.gap_end_ms = a.gap_ms + 5_000;
    assert_eq!(hidden_track(&a, a.duration_ms), None);
    a.gap_end_ms = a.gap_ms + 12_000;
    a.silence_end_ms = a.gap_end_ms + MAX_SKIP_MS + 1;
    assert_eq!(hidden_track(&a, a.silence_end_ms), None);
}

#[test]
fn a_fading_answer_can_come_several_bars_after_the_last_clear_word() {
    let mut a = profiled(TrackAnalysis {
        vocal_start_ms: 8_000, vocal_end_ms: 223_000, exit_ms: 231_000,
        mixramp_end_ms: 236_000, ..track(120.0)
    }, |i| if i > 24 { held_back(i) } else { band(i) });
    let fade = |a: &TrackAnalysis| {
        let p = blank(TransitionKind::MixRampFade, 226_000, 100, 4_000, String::new());
        let p = shape_fade(p, Some(a), Some(&track(170.0)), &AutoMixSettings::default(), false, 12_000);
        p.out_start_ms + p.out_fade_start_ms
    };
    assert!(fade(&a) >= a.exit_ms);
    let timed = crate::types::VocalSpan { start_ms: 221_000, end_ms: a.vocal_end_ms };
    a.vocals.push(timed);
    assert!(fade(&a) < a.exit_ms);
    a.vocals.clear();
    for bar in &mut a.outro_bars { bar.level_db = 0.0; }
    assert!(fade(&a) < a.exit_ms);
}

#[test]
fn a_quiet_line_returns_after_the_apparent_fade() {
    let last = crate::types::VocalSpan { start_ms: 208_000, end_ms: 234_000 };
    let edge = Edge { levels: vec![70; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    // The last syllable is quieter than the chorus and ends a second
    // before the lyric time. An uninterrupted fade would have no rise.
    let voice = Edge::LEVELS - 40..Edge::LEVELS - 35;
    let mut a = profiled(TrackAnalysis {
        tail: Some(edge), vocals: vec![last], vocal_end_ms: 225_000, ..track(120.)
    }, band);
    let b = profiled(track(95.), band);
    let answer = |a: &TrackAnalysis| moves::after_return(&unmatched(a, &b, &dj()), &b);
    assert!(answer(&a).is_none());
    a.tail.as_mut().unwrap().levels[voice.clone()].fill(32);
    assert!(answer(&a).is_none(), "no voice at the time the lyrics suggest");
    a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS..][voice].fill(32);
    let p = answer(&a).expect("a line after the rest");
    assert!((hits_at(&p, p.in_start_ms) - 233_000).abs() <= 250);
    assert!(p.out_start_ms + p.out_fade_start_ms >= 232_750);
    a.vocals.clear();
    assert!(answer(&a).is_none(), "a level change alone is not a word");
}

#[test]
fn two_spoken_lines_cross_quickly_only_if_the_opening_can_carry_the_fade() {
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
    let mut tail = edge(28);
    tail.levels[Edge::LEVELS - 10..].fill(120);
    let a = sung_bars(TrackAnalysis {
        tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_200, vocal_start_ms: 5_000,
        vocal_end_ms: 238_200, bpm_confidence: 0.0, ..track(110.0)
    });
    for (level, range) in [(28, 800..=1100), (54, 1600..=2300)] {
        let b = sung_bars(TrackAnalysis {
            head: Some(edge(level)), silence_start_ms: 400, vocal_start_ms: 700, vocal_end_ms: 230_000,
            bpm_confidence: 0.0, ..track(170.0)
        });
        let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &AutoMixSettings::default());
        let crossing = a.stop_ms - p.out_start_ms - p.in_fade_start_ms;
        assert!(range.contains(&crossing), "{level}: {crossing} {p:?}");
        assert!(p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms);
        assert_eq!(p.in_start_ms, b.silence_start_ms);
    }
}

#[test]
fn two_spoken_lines_keep_the_pickup_and_share_a_beat_when_the_fade_cannot_grow() {
    let a = sung_bars(TrackAnalysis {
        stop_ms: 236_000, vocal_start_ms: 5_000, vocal_end_ms: 236_000, ..track(120.0)
    });
    let b = sung_bars(TrackAnalysis { vocal_start_ms: 600, vocal_end_ms: 230_000, ..track(120.0) });
    let p = blank(TransitionKind::MixRampFade, 228_000, b.silence_start_ms, 8000, String::new());
    let p = shape_fade(p, Some(&a), Some(&b), &dj(), true, 8000);
    let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
    assert!(first >= a.vocal_end_ms - 500, "{p:?}");
    assert_eq!(p.in_start_ms, b.silence_start_ms);
    assert!(p.in_fade_end_ms >= p.in_fade_start_ms + 900);
    assert_eq!(p.out_start_ms + p.out_fade_end_ms, a.vocal_end_ms);
    assert_eq!(p.duration_ms, 8000);
}

#[test]
fn two_lead_singers_on_an_immediate_attack_share_at_most_one_beat() {
    let edge = || Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() };
    let mut tail = edge();
    tail.levels[Edge::LEVELS - 10..].fill(120);
    let a = sung_bars(TrackAnalysis {
        tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_200, vocal_start_ms: 5_000,
        vocal_end_ms: 238_200, bpm_confidence: 0.0, ..track(110.0)
    });
    let b = sung_bars(TrackAnalysis {
        head: Some(edge()), silence_start_ms: 400, vocal_start_ms: 700, vocal_end_ms: 230_000,
        intro_beats: vec![crate::types::Beat { at_ms: 435, downbeat: true, sure: true }],
        bpm_confidence: 0.0, ..track(170.0)
    });
    for s in [AutoMixSettings::default(), dj_unmatched()] {
        let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
        let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
        assert!(first >= a.vocal_end_ms - 550, "{p:?}");
        assert!(p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms);
        // A DJ lets the song finish first.
        assert!(p.out_start_ms + p.in_fade_start_ms <= if s.style == MixStyle::Dj { a.vocal_end_ms } else { a.stop_ms - 400 });
    }
}

#[test]
fn a_longer_crossfade_must_not_pull_the_next_singer_over_the_last_word() {
    let edge = || Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
    let mut tail = edge();
    tail.levels[Edge::LEVELS - 9..].fill(120);
    let a = TrackAnalysis {
        tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_200, bpm: 0.0, outro_bpm: 0.0,
        vocal_start_ms: 5000, vocal_end_ms: 238_200, ..track(116.0)
    };
    // The next singer comes in after a bar but before a bar and a half.
    // The instrumental is long enough to make room for the whole word.
    let b = sung_bars(TrackAnalysis {
        head: Some(edge()), silence_start_ms: 200, vocal_start_ms: 2650, vocal_end_ms: 230_000,
        bpm_confidence: 0.0, ..track(170.0)
    });
    for s in [AutoMixSettings::default(), dj()] {
        let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
        let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
        // A DJ does not wait for what is sung into a dead ending.
        let word = if s.style == MixStyle::Dj { a.stop_ms } else { a.vocal_end_ms };
        assert!(first >= word, "next singer at {first}, {}", p.reason);
        assert!(a.stop_ms - p.out_start_ms - p.in_fade_start_ms >= 1800);
        assert!(p.vocal_duck.is_none());
        check_skip(&p, &a, &b, a.duration_ms);
        // If moving the music still leaves two voices, keep a real
        // fade and hold the incoming voice down through the release.
        let early = TrackAnalysis { vocal_start_ms: 500, ..b.clone() };
        let p = plan(Some(&a), Some(&early), a.duration_ms, early.duration_ms, &s);
        let duck = p.vocal_duck.expect("protect the last word");
        assert!(p.out_start_ms + duck.until_ms >= a.vocal_end_ms);
        assert!(duck.until_ms <= p.duration_ms && duck.release_ms > 0);
        assert!(a.stop_ms - p.out_start_ms - p.in_fade_start_ms >= 1600);
    }
}

#[test]
fn a_fading_bass_note_reaches_the_quiet_pickup() {
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
    let mut tail = edge(14);
    tail.levels[Edge::LEVELS - 15..Edge::LEVELS - 10].fill(28);
    tail.levels[Edge::LEVELS - 10..].fill(120);
    let a = TrackAnalysis {
        tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_200,
        bpm: 0.0, outro_bpm: 0.0, ..track(116.0)
    };
    let fade = |level| {
        let b = TrackAnalysis {
            head: Some(edge(level)), silence_start_ms: 200, bpm_confidence: 0.0, ..track(170.0)
        };
        let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &dj());
        assert!(a.stop_ms - p.out_start_ms - p.in_fade_start_ms >= 1800, "{}", p.reason);
        check_skip(&p, &a, &b, a.duration_ms);
        p
    };
    assert!(fade(52).bass_swap.is_none(), "the incoming guitar cannot carry the bass yet");
    assert!(fade(18).bass_swap.is_some(), "keep the handover when both kicks are loud");
}

#[test]
fn strings_carry_a_quiet_intro_to_its_first_chord() {
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    let mut tail = edge(20);
    tail.parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(20);
    let mut a = profiled(TrackAnalysis { tail: Some(tail), ..track(120.) }, band);
    let mut head = edge(38);
    head.levels[..28].fill(72);
    let mut b = profiled(TrackAnalysis { head: Some(head), key: camelot(6, false), ..track(95.) },
        |i| BarProfile { level_db: -15.0, pulse: 0.1, ..band(i) });
    let mix = |a: &TrackAnalysis, b: &TrackAnalysis| {
        moves::segues(&unmatched(a, b, &dj())).into_iter().map(|m| m.plan)
            .find(|m| m.in_start_ms == 100 && hits_at(m, 100) == 228_120).expect("a quiet instrumental opening")
    };
    let p = mix(&a, &b);
    let chord = hits_at(&p, 5_600) - p.out_start_ms;
    assert!(p.out_fade_start_ms >= chord - Edge::LEVEL_MS, "{p:?}");
    assert!(p.bass_swap.unwrap().at_ms >= chord);
    assert!(p.out_start_ms + p.out_fade_end_ms <= a.silence_end_ms);
    a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(20);
    let drums = mix(&a, &b);
    assert_eq!(drums.out_fade_start_ms, drums.in_delay_ms, "keep a competing beat out");
    a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(180);
    b.head.as_mut().unwrap().levels[..28].fill(43);
    let level = mix(&a, &b);
    assert_eq!(level.out_fade_start_ms, level.in_delay_ms, "a small fluctuation is no entrance");
}

#[test]
fn a_quiet_guitar_reaches_its_first_chord_before_the_band_stops() {
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
    let mut tail = edge(16);
    tail.levels[Edge::LEVELS - 10..].fill(120);
    let a = TrackAnalysis {
        tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_200,
        vocal_start_ms: 5000, vocal_end_ms: 238_200, bpm: 0.0, outro_bpm: 0.0, ..track(116.0)
    };
    let mut head = edge(38);
    // A short pluck first. The sustained chord is too quiet to
    // count as the full band arriving and louder than the pickup.
    head.levels[..23].fill(62);
    head.levels[1] = 32;
    let b = sung_bars(TrackAnalysis {
        head: Some(head), silence_start_ms: 200, bpm_confidence: 0.0,
        vocal_start_ms: 9400, vocal_end_ms: 230_000, ..track(170.0)
    });
    let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &AutoMixSettings::default());
    let overlap = a.stop_ms - p.out_start_ms - p.in_fade_start_ms;
    assert!(overlap >= 4400 && p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms, "{overlap} ms before the stop, {}", p.reason);
    check_skip(&p, &a, &b, a.duration_ms);
}

#[test]
fn a_loud_entrance_blends_before_a_measured_stop() {
    let edge = || Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
    let mut tail = edge();
    tail.levels[Edge::LEVELS - 9..].fill(120);
    // No outgoing tempo for a filter ride. Both styles have a
    // measured stop and a final syllable just past the last hit.
    let a = TrackAnalysis {
        tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_200,
        vocal_start_ms: 5000, vocal_end_ms: 238_200, bpm: 0.0, outro_bpm: 0.0, ..track(116.0)
    };
    let b = sung_bars(TrackAnalysis {
        head: Some(edge()), silence_start_ms: 200, vocal_start_ms: 60_000, vocal_end_ms: 230_000,
        bpm_confidence: 0.0, ..track(170.0)
    });
    for s in [AutoMixSettings::default(), dj()] {
        let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
        let overlap = a.stop_ms - p.out_start_ms - p.in_fade_start_ms;
        assert!(overlap >= 1800, "{overlap} ms, {}", p.reason);
        assert!(p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms, "{p:?}");
        assert!(p.out_fade_end_ms - p.out_fade_start_ms >= 1500);
        assert!(p.reverb.is_none() && p.echo.is_none());
        check_skip(&p, &a, &b, a.duration_ms);
    }
}

#[test]
fn a_short_pickup_can_land_on_the_last_clear_beat_of_a_cold_ending() {
    let mut tail = Edge { levels: vec![16; Edge::LEVELS], ..Edge::default() };
    tail.levels[Edge::LEVELS - 10..].fill(120);
    let beat = |at_ms, downbeat, sure| crate::types::Beat { at_ms, downbeat, sure };
    let a = sung_bars(TrackAnalysis {
        tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_000,
        vocal_start_ms: 5000, vocal_end_ms: 238_200, outro_beats: vec![
            beat(236_850, false, true), beat(237_370, false, true), beat(237_890, true, false)
        ], ..track(115.0)
    });
    let mut head = Edge { levels: vec![16; Edge::LEVELS], ..Edge::default() };
    head.levels[..13].fill(68);
    head.levels[13..18].fill(52);
    let mut b = sung_bars(TrackAnalysis {
        head: Some(head), silence_start_ms: 200, vocal_start_ms: 200, vocal_end_ms: 220_000,
        intro_beats: vec![beat(3590, true, true)], ..track(170.0)
    });
    let s = AutoMixSettings::default();
    let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
    let hit = p.out_start_ms + p.in_delay_ms + 3590 - p.in_start_ms;
    assert_eq!(hit, 237_370);
    assert!(p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms);
    assert!(p.in_fade_end_ms <= p.duration_ms && p.in_fade_end_ms > hit - p.out_start_ms);
    assert!(p.reverb.is_none() && p.echo.is_none());
    b.intro_beats[0].sure = false;
    let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
    assert!(p.out_start_ms + 3590 - p.in_start_ms > a.stop_ms);
}

#[test]
fn an_instrumental_riff_fills_a_recorded_fade_while_the_singer_trails_off() {
    let mut levels = vec![28; Edge::LEVELS];
    for (i, db) in levels[Edge::LEVELS - 50..].iter_mut().enumerate() {
        *db = 28 + (i * 2) as u8;
    }
    let a = sung_bars(TrackAnalysis {
        tail: Some(Edge { levels, ..Edge::default() }), mixramp_end_ms: 235_000,
        vocal_start_ms: 15_000, vocal_end_ms: 236_200, ..track(150.0)
    });
    let mut b = sung_bars(TrackAnalysis {
        head: Some(Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() }),
        vocal_start_ms: 50_000, vocal_end_ms: 160_000, ..track(98.0)
    });
    let faded = |b: &TrackAnalysis| {
        let mut p = blank(TransitionKind::MixRampFade, 230_000, 100, 8000, String::new());
        p.in_fade_end_ms = 6200;
        p.out_fade_start_ms = 6200;
        p.vocal_duck = Some(VocalDuck { until_ms: 6200, release_ms: 500, db: -18.0, hz: 1000.0 });
        p.bass_swap = Some(BassSwap { at_ms: 5700, len_ms: 1000, cut_hz: BASS_CUT_HZ });
        let room = Room { out_dur: a.duration_ms, in_dur: b.duration_ms, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        finish_mix(&mut p, &a, b, room, &dj(), None);
        p
    };
    let p = faded(&b);
    let duck = p.vocal_duck.unwrap();
    assert!(duck.release_ms >= 2500 && duck.until_ms <= 5000);
    let bass = p.bass_swap.unwrap();
    assert!(bass.at_ms + bass.len_ms <= 5000 && bass.len_ms >= 1000);
    assert!(p.in_fade_end_ms <= 5500 && p.out_fade_start_ms < 5000);
    assert!(p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms && p.reverb.is_none());
    b.vocal_start_ms = 1500;
    let held = faded(&b);
    assert_eq!(held.vocal_duck.unwrap().until_ms, 6200);
    assert_eq!(held.out_fade_start_ms, 6200);
}

#[test]
fn a_quiet_opening_blends_under_a_cold_ending_before_the_band_enters() {
    let mut tail = Edge { levels: vec![18; Edge::LEVELS], ..Edge::default() };
    tail.levels[Edge::LEVELS - 10..].fill(120);
    let a = sung_bars(TrackAnalysis {
        tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_000,
        vocal_start_ms: 5000, vocal_end_ms: 238_200, ..track(116.0)
    });
    let mut head = Edge { levels: vec![18; Edge::LEVELS], ..Edge::default() };
    head.levels[..18].fill(64);
    let b = sung_bars(TrackAnalysis {
        head: Some(head), silence_start_ms: 200, vocal_start_ms: 200, vocal_end_ms: 220_000,
        bpm_confidence: 0.0, ..track(170.0)
    });
    {
        let s = AutoMixSettings::default();
        let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
        let stop = a.stop_ms - p.out_start_ms;
        assert!(stop - p.in_delay_ms >= 1800 && stop - p.out_fade_start_ms >= 1500, "{p:?}");
        assert!(p.out_fade_end_ms >= stop && p.in_fade_end_ms <= stop + 500);
        assert!(p.reverb.is_none() && p.echo.is_none());
        assert_eq!(p.in_start_ms, b.silence_start_ms);
        assert!(matches!(p.opening, Some(crate::types::Opening::Lead { .. })));
        check_skip(&p, &a, &b, a.duration_ms);
    }
}

#[test]
fn a_break_before_the_pickup_keeps_the_cues_and_catches_the_last_full_bar() {
    let a = TrackAnalysis {
        outro_bars: bars(220_000.0, 2000.0, 8, &|i| BarProfile { level_db: if i < 3 { 0.0 } else { -16.0 }, ..band(i) }),
        ..track(120.0)
    };
    let b = TrackAnalysis { intro_bars: bars(0.0, 2000.0, 8, &band), ..track(120.0) };
    let mut p = blank(TransitionKind::BeatMatched, 220_000, 0, 12_000, String::new());
    p.in_delay_ms = 6000;
    p.in_fade_start_ms = 6000;
    p.in_fade_end_ms = 9000;
    p.out_fade_start_ms = 9000;
    p.out_fade_end_ms = 12_000;
    let mut expected = p.clone();
    moves::carry_break(&mut p, &a, &b, &AutoMixSettings { filter_effects: false, ..dj() });
    assert_eq!(p, expected);
    moves::carry_break(&mut p, &a, &b, &dj());
    let room = p.reverb.unwrap();
    assert!(room.fill_break);
    assert_eq!((room.send.start_ms, room.send.end_ms), (4000, 6500));
    expected.reverb = Some(room);
    assert_eq!(p, expected);
    // An established beat on deck B already covers the same breakdown.
    p.reverb = None;
    p.in_delay_ms = 0;
    p.in_fade_start_ms = 0;
    p.in_fade_end_ms = 2000;
    moves::carry_break(&mut p, &a, &b, &dj());
    assert!(p.reverb.is_none());
}

#[test]
fn a_fading_band_hands_over_early_unless_the_two_singers_need_the_space() {
    let mut a = track(120.0);
    let mut b = track(120.0);
    a.outro_bars = bars(220_000.0, 2000.0, 8, &|i| BarProfile { level_db: -9.0, ..band(i) });
    b.intro_bars = bars(0.0, 2000.0, 8, &band);
    let mut p = blank(TransitionKind::FilterRide, 220_000, 0, 12_000, String::new());
    p.bass_swap = Some(BassSwap { at_ms: 7000, len_ms: 2000, cut_hz: 200.0 });
    p.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 8000, db: -24.0 });
    let mut early = p.clone();
    moves::carry_break(&mut early, &a, &b, &dj());
    let swap = early.bass_swap.unwrap();
    assert_eq!((early.in_fade_end_ms, swap.at_ms, swap.len_ms), (1500, 0, 1500));
    assert_eq!(early.held_back.unwrap().at_ms, early.in_fade_end_ms);
    assert_eq!((early.out_start_ms, early.in_start_ms, early.duration_ms), (220_000, 0, 12_000));
    // A quiet bar before a crescendo isn't a fading band. Nor can an
    // even softer pickup carry the bass on its own.
    let mut rising = a.clone();
    rising.outro_bars[2].level_db = 0.0;
    let mut soft = b.clone();
    soft.intro_bars[0].level_db = -22.0;
    for (out, inc) in [(&rising, &b), (&a, &soft)] {
        let mut ride = p.clone();
        moves::carry_break(&mut ride, out, inc, &dj());
        assert_eq!((ride.in_fade_end_ms, ride.bass_swap, ride.held_back), (p.in_fade_end_ms, p.bass_swap, p.held_back));
    }
    a.vocal_end_ms = 228_000;
    b.vocal_end_ms = 90_000;
    let mut sung = p.clone();
    moves::carry_break(&mut sung, &a, &b, &dj());
    assert_eq!((sung.in_fade_end_ms, sung.bass_swap), (p.in_fade_end_ms, p.bass_swap));
    assert!(sung.reverb.unwrap().fill_break);
}

#[test]
fn a_vocal_pickup_before_the_first_downbeat_stays_whole() {
    let b = sung_bars(TrackAnalysis {
        vocal_start_ms: 150, vocal_end_ms: 200_000, beat_offset_ms: 520.0, intro_beat_offset_ms: 520.0,
        intro_end_ms: 16_520, drop_ms: 16_520, ..track(120.0)
    });
    for bpm in [120.0, 170.0] {
        let a = profiled(track(bpm), band);
        for s in [dj(), AutoMixSettings::default()] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert!(p.in_start_ms <= b.vocal_start_ms, "first word at 150, starts at {}: {}", p.in_start_ms, p.reason);
            check_skip(&p, &a, &b, 240_000);
        }
    }
}

#[test]
fn notes_that_rub_are_moved_together() {
    let scale = |root: usize| -> Vec<f32> { (0..12).map(|i| if [0, 2, 4, 5, 7, 9, 11].contains(&((i + 12 - root) % 12)) { 1.0 } else { 0.1 }).collect() };
    let song = |root: usize| {
        let edge = Edge { harmony: scale(root), ..Edge::default() };
        TrackAnalysis { key_confidence: 0.0, tail: Some(edge.clone()), head: Some(edge), ..track(120.0) }
    };
    // C against F sharp, as far apart as two scales are: a semitone brings it to F or G, next to it.
    assert_eq!(key_shift(&song(0), &song(6)).map(i32::abs), Some(1));
    assert!(camelot_dist(&song(0), &song(6)).is_some() && camelot_dist(&song(0), &transposed(&song(6), key_shift(&song(0), &song(6)).unwrap())).is_none());
    // The same notes, or neighbours: nothing to move.
    assert_eq!((key_shift(&song(0), &song(0)), key_shift(&song(0), &song(7))), (None, None));
}

#[test]
fn a_shared_chord_protects_the_last_voice_without_discarding_an_instrumental_blend() {
    let chord = Edge { harmony: (0..12).map(|i| if matches!(i, 0 | 4 | 7) { 1.0 } else { 0.1 }).collect(), ..Default::default() };
    let a = TrackAnalysis { tail: Some(chord.clone()), ..track(120.) };
    let b = TrackAnalysis { head: Some(chord), ..track(120.) };
    let p = blank(TransitionKind::BeatMatched, 230_000, 0, 10_000, String::new());
    assert!(!spoils_chord(&p, &a, &b, 1));
    let a = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 235_000, ..a };
    assert!(spoils_chord(&p, &a, &b, 1));
    assert!(!spoils_chord(&p, &a, &b, 0));
    assert!(!spoils_chord(&p, &a, &track(120.), 1));
    let a = TrackAnalysis { vocal_end_ms: 229_000, ..a };
    assert!(!spoils_chord(&p, &a, &b, 1));
}

#[test]
fn a_key_change_finishes_before_the_first_line() {
    let a = profiled(track(120.0), band);
    let b = |vocal_start_ms| sung_bars(TrackAnalysis { key: camelot(6, false), vocal_start_ms, vocal_end_ms: 225_000, ..track(120.0) });
    let s = AutoMixSettings::default();
    let long = plan(Some(&a), Some(&b(90_000)), 240_000, 240_000, &s);
    let ramp = long.in_key.expect("instrumental intro has room for a key change").ramp_ms;
    let ends = long.in_start_ms + long.in_song_ms(long.duration_ms as f64) as i64;
    let first = ends + ramp / 2;
    let p = plan(Some(&a), Some(&b(first)), 240_000, 240_000, &s);
    assert!(p.kind.beat_matched(), "{}", p.reason);
    assert!(p.in_key.is_none_or(|k| p.in_start_ms as f64 + p.in_song_ms((p.duration_ms + k.ramp_ms) as f64) <= first as f64), "the key glides under the voice at {first}: {p:?}");
    let p = plan(Some(&a), Some(&b(40_000)), 240_000, 240_000, &dj());
    assert!(p.in_key.is_none_or(|k| p.in_start_ms as f64 + p.in_song_ms((p.duration_ms + k.ramp_ms) as f64) < 40_000.0));
}

#[test]
fn dj_keeps_the_first_line_in_its_recorded_key() {
    let p = blank(TransitionKind::BeatMatched, 157_392, 355, 14_769, String::new());
    let mut b = TrackAnalysis { vocal_start_ms: 7_170, vocal_end_ms: 193_320, ..track(134.0) };
    let allowed = |b: &TrackAnalysis| key_returns(&p, -2.0, b, 193_320, MixStyle::Dj);
    assert_eq!(allowed(&b), None);
    b.vocal_start_ms = 60_000;
    assert!(allowed(&b).is_some());
    b.lufs = -12.0;
    let mut parts = vec![180; 1200];
    parts[935..945].fill(32);
    b.head = Some(Edge { parts, ..Default::default() });
    assert_eq!(allowed(&b), None, "the recorded voice precedes the timed lyric");
}

#[test]
fn a_key_change_cannot_slide_through_a_synth_hook() {
    let mut p = blank(TransitionKind::BeatMatched, 230_000, 120, 8_000, String::new());
    let hook = |at| profiled(track(120.0), |i| BarProfile { voice: if i == at { 0.8 } else { 0.0 }, ..band(i) });
    // The pitch returns over bars 4 through 11. The lead can play
    // before or after that return at a steady pitch.
    assert!(!in_key(&mut p, 1, &hook(4), 240_000, MixStyle::ShortBlend));
    assert!(p.in_key.is_none());
    assert!(in_key(&mut p, 1, &hook(3), 240_000, MixStyle::ShortBlend));
    assert!(in_key(&mut p, 1, &hook(12), 240_000, MixStyle::ShortBlend));
}

#[test]
fn a_key_change_finishes_before_the_next_mix() {
    let p = blank(TransitionKind::FilterRide, 228_000, 0, 12_000, String::new());
    let b = track(120.0);
    // A two-semitone glide ends at 44 s. The next mix can already need the ending at 36 s.
    assert_eq!(key_returns(&p, 2.0, &b, 54_000, MixStyle::ShortBlend), None);
    assert_eq!(key_returns(&p, 2.0, &b, 240_000, MixStyle::ShortBlend), Some(32_000));
}

#[test]
fn the_bass_waits_for_the_incoming_kick() {
    let a = profiled(track(120.0), band);
    let b = profiled(TrackAnalysis { steady_intro_ms: 2120, ..track(120.0) }, |i| if i < 3 { BarProfile { low_db: -30.0, pulse: 0.1, ..band(i) } } else { band(i) });
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    let bass = p.bass_swap.expect("a bass swap");
    let kick = b.intro_bars[3].start_ms;
    let handed = p.in_start_ms as f64 + p.in_song_ms((bass.at_ms + bass.len_ms) as f64);
    assert!(handed >= kick as f64 - 1.0, "bass handed over at {handed}, kick at {kick}: {p:?}");
    assert!(handed <= b.intro_end_ms as f64 + 1.0, "with the landing: {}", p.reason);
}

#[test]
fn a_checked_final_word_can_outlast_the_drum_stop() {
    use crate::types::VocalSpan;
    let mut a = TrackAnalysis { stop_ms: 236_000, ..track(120.0) };
    let vocals = vec![VocalSpan { start_ms: 10_000, end_ms: 14_000 }, VocalSpan { start_ms: 235_700, end_ms: 236_750 }];
    a.apply_vocals(crate::automix::VocalPhrases::Timed(vocals));
    let ending = Ending::of(&a, a.duration_ms);
    assert!(ending.leave(0.0) >= a.vocal_end_ms as f64, "{ending:?}");
    let b = track(170.0);
    for s in [dj(), AutoMixSettings { style: MixStyle::ShortBlend, ..dj() }] {
        let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
        assert!(p.out_start_ms as f64 + p.out_held_ms() >= a.vocal_end_ms as f64, "{p:?}");
    }
}

#[test]
fn pre_roll_keeps_a_quiet_pickup_after_the_last_word() {
    use crate::types::VocalSpan;
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 236_200, ..track(120.0) });
    let mut b = sung_bars(TrackAnalysis { mixramp_start_ms: 5_000, ..track(175.0) });
    b.apply_vocals(crate::automix::VocalPhrases::Timed(vec![VocalSpan { start_ms: 550, end_ms: 960 }, VocalSpan { start_ms: 3_000, end_ms: 4_000 }]));
    let s = AutoMixSettings { filter_effects: false, beat_match: false, ..dj() };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
    let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
    assert!(p.in_start_ms <= 550 && first >= a.vocal_end_ms, "first word at {first}: {p:?}");
    let middle = (p.in_fade_start_ms + p.in_fade_end_ms) / 2;
    assert!(p.out_start_ms + middle <= first, "first syllable buried under the fade: {p:?}");
    let filtered = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { filter_effects: true, ..s });
    let until = filtered.in_delay_ms + b.vocal_start_ms - filtered.in_start_ms;
    assert!(filtered.vocal_duck.is_none_or(|d| d.until_ms <= until), "first word still filtered: {filtered:?}");
}

#[test]
fn save_a_sudden_instrumental_drop_for_after_the_last_refrain() {
    let a = TrackAnalysis { vocal_end_ms: 228_000, exit_ms: 232_000, ..track(120.0) };
    let mut b = TrackAnalysis {
        drop_ms: 16_000,
        intro_bars: bars(0.0, 2_000.0, 12, &|i| if i < 8 { held_back(i) } else { band(i) }),
        ..track(120.0)
    };
    let mut m = blank(TransitionKind::BeatMatched, 204_000, 0, 36_000, String::new());
    m.bass_swap = Some(BassSwap { at_ms: 15_500, len_ms: 500, cut_hz: BASS_CUT_HZ });
    assert_eq!(bars_under_drop(&m, &a, &b), 3.0);
    m.out_start_ms = 216_000;
    assert_eq!(bars_under_drop(&m, &a, &b), 0.0);
    m.out_start_ms = 204_000;
    m.out_unsung_from_ms = Some(218_000);
    assert_eq!(bars_under_drop(&m, &a, &b), 0.0);
    m.out_unsung_from_ms = None;
    b.intro_bars[7].level_db = -2.0;
    assert_eq!(bars_under_drop(&m, &a, &b), 0.0, "a steady groove can keep going");
}

#[test]
fn let_a_quiet_guitar_take_over_during_the_ring_out() {
    let a = TrackAnalysis { vocal_end_ms: 228_000, ..track(120.0) };
    let mut b = TrackAnalysis {
        mixramp_start_ms: 4_800, intro_end_ms: 4_760, vocal_start_ms: 40_000, vocal_end_ms: 180_000,
        vocals: vec![crate::types::VocalSpan { start_ms: 40_000, end_ms: 46_000 }],
        head: Some(Edge { parts: vec![150; 4 * Edge::LEVELS], ..Edge::default() }),
        ..track(110.0)
    };
    let play = |b: &TrackAnalysis, until_ms| {
        let mut m = blank(TransitionKind::MixRampFade, 210_000, 100, 25_000, String::new());
        m.out_fade_start_ms = until_ms;
        m.vocal_duck = Some(VocalDuck { until_ms, release_ms: 1_200, db: -18.0, hz: 1_000.0 });
        bridge::quiet_intro(&mut m, &a, b, FOUR_MINUTES);
        m
    };
    let m = play(&b, 22_000);
    assert_eq!(m.in_start_ms, b.intro_end_ms);
    assert!(m.vocal_duck.is_none() && m.fader_ride.unwrap().window.end_ms == m.duration_ms);
    assert!(play(&b, 18_000).vocal_duck.is_some(), "the singer is still there");
    b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(20);
    assert!(play(&b, 22_000).vocal_duck.is_some(), "keep the two kits apart");
    b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(150);
    b.vocal_start_ms = 25_000;
    assert_eq!(play(&b, 22_000).in_start_ms, 100, "do not pull the voice into the overlap");
}

#[test]
fn let_a_long_instrumental_intro_wait_for_the_closing_refrain() {
    let mut a = TrackAnalysis {
        vocal_end_ms: 228_000, exit_ms: 232_000, ..track(120.0)
    };
    let mut b = TrackAnalysis {
        intro_end_ms: 24_000, vocal_start_ms: 42_000, vocal_end_ms: 185_000,
        intro_bars: bars(0.0, 2_000.0, 12, &band), ..track(120.0)
    };
    let mut m = blank(TransitionKind::BeatMatched, 204_000, 0, 36_000, String::new());
    m.bass_swap = Some(BassSwap { at_ms: 7_500, len_ms: 500, cut_hz: BASS_CUT_HZ });
    assert_eq!(bars_under_drop(&m, &a, &b), 0.0, "a grid can end mid-phrase on a recorded fade");
    a.vocals.push(crate::types::VocalSpan { start_ms: 210_000, end_ms: 228_000 });
    assert!(bars_under_drop(&m, &a, &b) > 0.0);
    b.intro_bars[5].low_db = -12.0;
    assert_eq!(bars_under_drop(&m, &a, &b), 0.0, "a single hit");
    b.intro_bars[5].low_db = 0.0;
    b.vocal_start_ms = 25_000;
    assert_eq!(bars_under_drop(&m, &a, &b), 0.0, "a verse needs the room");
}

#[test]
fn a_drum_intro_carries_the_last_line_to_the_drop() {
    let a = TrackAnalysis {
        exit_ms: 230_120, silence_end_ms: 238_120, vocal_start_ms: 15_000, vocal_end_ms: 238_050,
        outro_beats: beats_at(180_000.0, 238_120.0, |_| 0.0), ..track(120.0)
    };
    let b = profiled(TrackAnalysis {
        drop_ms: 8_120, drop_runup_tonal_db: -8.0, vocal_start_ms: 8_200, vocal_end_ms: 180_000,
        intro_beats: beats_at(0.0, 60_000.0, |_| 0.0), ..track(120.0)
    }, band);
    let mix = |b: &TrackAnalysis, s: &AutoMixSettings| plan(Some(&a), Some(b), 240_000, 240_000, s);
    for s in [dj(), AutoMixSettings::default()] {
        let p = mix(&b, &s);
        assert!(p.kind.beat_matched() && p.out_rates.is_empty() && p.in_loop.is_none(), "{p:?}");
        assert_eq!(p.out_start_ms + p.in_fade_end_ms, a.exit_ms);
        assert_eq!(p.out_start_ms + p.out_fade_end_ms, a.silence_end_ms);
        assert_eq!(p.in_start_ms + p.duration_ms, b.drop_ms);
        assert!(p.out_start_ms + p.out_fade_start_ms >= a.vocal_end_ms - MIN_FADE_MS);
        for unsafe_intro in [
            TrackAnalysis { vocal_start_ms: 3_000, ..b.clone() },
            TrackAnalysis { drop_runup_tonal_db: 0.0, ..b.clone() },
            TrackAnalysis { intro_beats: Vec::new(), ..b.clone() },
            loose(TrackAnalysis { intro_beats: beats_at(0.0, 4_200.0, |_| 0.0), ..b.clone() }),
        ] {
            assert!(!mix(&unsafe_intro, &s).sounds_same(&p));
        }
    }
}

#[test]
fn a_quiet_reply_needs_room_only_without_word_timings() {
    let mut a = TrackAnalysis { vocal_start_ms: 8_000, vocal_end_ms: 230_000, exit_ms: 232_000, ..track(120.0) };
    let b = TrackAnalysis { vocal_start_ms: 1_100, vocal_end_ms: 200_000, ..track(175.0) };
    let first = |a: &TrackAnalysis| {
        let p = blank(TransitionKind::MixRampFade, 225_000, 100, 8_000, String::new());
        let p = shape_fade(p, Some(a), Some(&b), &dj(), true, 16_000);
        assert!(p.in_fade_end_ms > p.in_fade_start_ms && p.in_fade_end_ms <= p.out_fade_end_ms);
        p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms
    };
    assert_eq!(first(&a), 236_000);
    a.mixramp_end_ms = 233_000;
    assert_eq!(first(&a), 233_000);
    a.stop_ms = a.vocal_end_ms - 100;
    assert_eq!(first(&a), 230_000, "a ringing note after a stop gets no extra bar");
    a.stop_ms = 0;
    a.vocals.push(crate::types::VocalSpan { start_ms: 229_200, end_ms: 230_000 });
    assert_eq!(first(&a), 230_000);
}

#[test]
fn a_delayed_intro_leaves_the_solo_singer_unfiltered() {
    let a = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 231_000, ..track(120.0) };
    let b = TrackAnalysis { vocal_start_ms: 1_100, vocal_end_ms: 200_000, ..track(175.0) };
    let p = blank(TransitionKind::MixRampFade, 225_000, 100, 11_000, String::new());
    let mut p = shape_fade(p, Some(&a), Some(&b), &dj(), true, 16_000);
    moves::dip_mids(&mut p, &dj());
    let dip = p.mid_dip.unwrap().window;
    assert!(p.in_delay_ms > 0 && dip.start_ms >= p.in_delay_ms);
    assert!(dip.start_ms >= p.vocal_duck.unwrap().until_ms);
    assert_eq!(dip.end_ms, p.out_fade_end_ms);
}

#[test]
fn a_stop_does_not_snap_the_fader_shut_on_a_syllable() {
    let mut a = TrackAnalysis { stop_ms: 235_000, vocal_start_ms: 10_000, vocal_end_ms: 234_975, ..track(120.0) };
    let fade_end = |a: &TrackAnalysis| {
        let room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let mut p = blank(TransitionKind::MixRampFade, 234_000, 0, 2_000, String::new());
        p.out_fade_start_ms = 975;
        play_out(&mut p, a, None, room, &AutoMixSettings::default());
        p.out_start_ms + p.out_fade_end_ms
    };
    assert_eq!(fade_end(&a), a.stop_ms + MIN_FADE_MS);
    a.mixramp_end_ms = a.stop_ms;
    assert_eq!(fade_end(&a), a.stop_ms);
}

#[test]
fn only_the_instrumental_hook_steps_back_under_a_singer() {
    use crate::types::{VocalSpan, Window};
    let hook = profiled(track(120.0), |i| BarProfile { voice: 0.8, ..band(i) });
    let mut singer = track(120.0);
    singer.apply_vocals(crate::automix::VocalPhrases::Timed(vec![
        VocalSpan { start_ms: 1_120, end_ms: 3_120 },
        VocalSpan { start_ms: 231_000, end_ms: 231_700 },
        VocalSpan { start_ms: 233_000, end_ms: 235_000 },
    ]));
    let mut p = blank(TransitionKind::BeatMatched, 230_000, 120, 6_000, String::new());
    p.in_delay_ms = 1_000;
    moves::clear_lead(&mut p, &singer, &hook, &dj());
    let d = p.mid_dip.take().unwrap();
    assert!(d.incoming && !d.outgoing);
    assert_eq!(d.window, Window { start_ms: 3_000, end_ms: 5_000 });
    moves::clear_lead(&mut p, &hook, &singer, &dj());
    let d = p.mid_dip.take().unwrap();
    assert!(d.outgoing && !d.incoming);
    assert_eq!(d.window, Window { start_ms: 2_000, end_ms: 4_000 });
    moves::clear_lead(&mut p, &hook, &singer, &AutoMixSettings { filter_effects: false, ..dj() });
    assert!(p.mid_dip.is_none());
    moves::clear_lead(&mut p, &profiled(track(120.0), band), &singer, &dj());
    assert!(p.mid_dip.is_none());
}

#[test]
fn both_sides_of_a_handoff_survive_the_faders_and_filters() {
    use crate::automix::eval::deck_level;
    use crate::types::VocalSpan;
    let a = TrackAnalysis { vocal_end_ms: 235_000, vocals: vec![VocalSpan { start_ms: 234_000, end_ms: 235_000 }], ..track(120.0) };
    let b = sung_bars(TrackAnalysis { vocal_start_ms: 1_150, vocal_end_ms: 200_000, ..track(126.0) });
    let mut p = blank(TransitionKind::BeatMatched, 230_000, 100, 8_000, String::new());
    p.tempo_ratio = 1.05;
    p.in_delay_ms = 4_500;
    p.in_fade_start_ms = p.in_delay_ms;
    p.fade_curve = FadeCurve::SineSquared;
    p.out_fade_end_ms = 5_300;
    p.high_pass = Some(Sweep { start_ms: 0, end_ms: 5_000, from_hz: 40.0, to_hz: 2_000.0 });
    p.in_high_pass = Some(Sweep { start_ms: 6_000, end_ms: 8_000, from_hz: 2_400.0, to_hz: 40.0 });
    p.vocal_duck = Some(VocalDuck { until_ms: 7_000, release_ms: 500, db: VOCAL_DUCK_DB, hz: VOCAL_DUCK_HZ });
    voice_faders(&mut p, &a, &b, &dj());
    // Probe the last and first 200 ms at the mixer output, including
    // the delay and tempo change. A deck merely playing can be inaudible.
    let out = deck_level(&p, true);
    let inc = deck_level(&p, false);
    assert!(out[96..100].iter().all(|&g| g > 0.5), "{p:?}");
    assert!(inc[110..114].iter().all(|&g| g > 0.5), "{p:?}");
    assert_eq!((p.in_delay_ms, p.duration_ms), (4_500, 8_000));
}

#[test]
fn a_final_reply_uses_the_overlap_left_after_a_solo_glide() {
    let a = sung_bars(TrackAnalysis { exit_ms: 231_000, vocal_end_ms: 231_050, ..track(120.0) });
    let b = track(120.0);
    let room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let mut p = blank(TransitionKind::BeatMatched, 222_000, 100, 9_500, String::new());
    p.in_delay_ms = 3_000;
    let mut slowing = p.clone();
    finish_line(&mut p, &a, &b, room);
    assert_eq!(p.out_start_ms + p.out_fade_end_ms, 235_000 + MIN_FADE_MS);
    assert!(p.duration_ms - p.in_delay_ms <= room.max_len);
    finish_line(&mut slowing, &a, &b, Room { slows: Some(232_000.0), ..room });
    assert_eq!(slowing.out_start_ms + slowing.out_fade_end_ms, 232_000);
}

#[test]
fn a_timed_last_word_can_be_held_until_the_band_stops() {
    use crate::types::VocalSpan;
    // The last timestamp marks the start of the final sustained syllable.
    let last = 232_000;
    let mut a = track(120.0);
    a.vocal_end_ms = last;
    a.vocals = vec![VocalSpan { start_ms: 228_000, end_ms: last }];
    a.stop_ms = 234_000;
    let mut parts = vec![180; 4 * Edge::LEVELS];
    let at = parts.len() - ((a.duration_ms - last) / Edge::LEVEL_MS) as usize;
    parts[at - 1..at + 10].fill(32);
    a.tail = Some(Edge { parts, ..Edge::default() });

    let room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let end = |a: &TrackAnalysis, b: &TrackAnalysis| {
        let mut p = blank(TransitionKind::BeatMatched, 224_000, 0, 8_000, String::new());
        finish_line(&mut p, a, b, room);
        p.out_start_ms + p.out_fade_end_ms
    };
    let mut b = track(120.0);
    assert_eq!(end(&a, &b), a.stop_ms + MIN_FADE_MS);
    b.vocal_start_ms = 9_000;
    b.vocal_end_ms = 18_000;
    b.vocals = vec![VocalSpan { start_ms: b.vocal_start_ms, end_ms: b.vocal_end_ms }];
    assert_eq!(end(&a, &b), last + MIN_FADE_MS, "keep the pickup clear");
    a.tail.as_mut().unwrap().parts[at + 1] = 180;
    assert_eq!(end(&a, &track(120.0)), last + MIN_FADE_MS, "a new sound after a rest");
}

#[test]
fn a_quiet_reply_after_the_drums_keeps_the_dry_deck_open() {
    let mut a = sung_bars(TrackAnalysis {
        vocal_start_ms: 8_400, vocal_end_ms: 198_120, exit_ms: 200_764,
        mixramp_end_ms: 207_900, silence_end_ms: 212_300, duration_ms: 216_582,
        beat_offset_ms: 37.0, downbeat_phase: 2, ..track(110.0)
    });
    for bar in &mut a.outro_bars {
        if bar.start_ms > 204_000 { bar.level_db = -36.0; }
    }
    let s = AutoMixSettings { max_transition_s: 12.0, ..Default::default() };
    for bpm in [150.0, 173.0] {
        let p = plan(Some(&a), Some(&track(bpm)), a.duration_ms, 240_000, &s);
        assert!(faded_out(&p).1 >= 205_064.0, "{p:?}");
        assert!(p.duration_ms <= 12_000);
    }
}

#[test]
fn a_voice_ringing_past_a_stop_gets_just_one_short_fade() {
    let room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let mut a = sung_bars(TrackAnalysis { stop_ms: 235_000, vocal_end_ms: 235_900, ..track(120.0) });
    let end = |a: &TrackAnalysis| {
        let mut p = blank(TransitionKind::BeatMatched, 230_000, 100, 8_000, String::new());
        play_out(&mut p, a, None, room, &dj());
        p.out_fade_end_ms
    };
    assert_eq!(end(&a), 5_000 + MIN_FADE_MS);
    a.mixramp_end_ms = 235_000;
    assert_eq!(end(&a), 5_000);
}

#[test]
fn a_partial_bar_at_a_sung_stop_can_still_cover_a_pickup() {
    let a = profiled(TrackAnalysis { stop_ms: 235_000, vocal_end_ms: 234_900, ..track(120.0) }, |i| BarProfile { voice: 0.35, ..band(i) });
    let mut b = profiled(TrackAnalysis { vocal_start_ms: 400, vocal_end_ms: 4_000, ..track(120.0) }, |i| BarProfile { voice: 0.25, ..band(i) });
    let mut p = blank(TransitionKind::BeatMatched, 233_000, 100, 3_000, String::new());
    p.in_delay_ms = 1_000;
    assert!((moves::lead_overlap(&p, &a, &b) - 0.6).abs() < 0.01);
    b.vocals.push(crate::types::VocalSpan { start_ms: 400, end_ms: 600 });
    assert!((moves::lead_overlap(&p, &a, &b) - 0.2).abs() < 0.01);
    p.in_delay_ms = 1_600;
    assert_eq!(moves::lead_overlap(&p, &a, &b), 0.0);
    // Ending a second early also avoids overlap, at the price of the last word.
    p.out_fade_end_ms = 900;
    let lost = sung_cut_s(&p, &a, MixStyle::ShortBlend);
    assert!(LOCKED_WORTH - word_cost(&a, &b, &p, lost, 0.0, MixStyle::ShortBlend) <= moves::FADE_WORTH);
}

#[test]
fn alternating_words_in_a_sung_bar_leave_room() {
    use crate::types::VocalSpan;
    let sung = |start_ms, end_ms| VocalSpan { start_ms, end_ms };
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 230_000, vocal_end_ms: 233_000,
        vocals: vec![sung(230_000, 230_500), sung(232_500, 233_000)], ..track(120.0) });
    let mut b = sung_bars(TrackAnalysis { vocal_start_ms: 500, vocal_end_ms: 2_500,
        vocals: vec![sung(500, 2_500)], ..track(120.0) });
    let p = blank(TransitionKind::MixRampFade, 230_000, 0, 3_000, String::new());
    assert_eq!(moves::lead_overlap(&p, &a, &b), 0.0);
    b.vocals[0].end_ms += 200;
    b.vocal_end_ms += 200;
    assert!((moves::lead_overlap(&p, &a, &b) - 0.2).abs() < 0.03);
    let cut = blank(TransitionKind::MixRampFade, 230_000, 0, 1_000, String::new());
    assert_eq!(sung_cut_s(&cut, &a, MixStyle::ShortBlend), 0.5);
    let partial = blank(TransitionKind::BeatMatched, 230_000, 0, 2_800, String::new());
    let lost = sung_cut_s(&partial, &a, MixStyle::ShortBlend);
    assert!(LOCKED_WORTH - word_cost(&a, &b, &partial, lost, 0.0, MixStyle::ShortBlend) <= moves::FADE_WORTH);
}

#[test]
fn a_fade_brings_the_first_line_in_after_the_last() {
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 236_200, ..track(120.0) });
    let b = sung_bars(TrackAnalysis { vocal_start_ms: 1_100, vocal_end_ms: 200_000, ..track(175.0) });
    let s = AutoMixSettings { filter_effects: false, beat_match: false, ..dj() };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
    assert_eq!(p.kind, TransitionKind::MixRampFade, "{p:?}");
    let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
    assert!(first >= a.vocal_end_ms, "both sing for {} ms: {p:?}", a.vocal_end_ms - first);
    assert!(p.in_fade_end_ms > p.in_delay_ms && p.in_fade_end_ms <= p.out_fade_end_ms, "{p:?}");
}

#[test]
fn a_quiet_head_cannot_undo_the_wait_for_the_last_word() {
    use crate::types::VocalSpan;
    let a = TrackAnalysis {
        vocal_start_ms: 236_000, vocal_end_ms: 237_800,
        vocals: vec![VocalSpan { start_ms: 236_000, end_ms: 237_800 }], ..track(120.0)
    };
    // The band comes in before the singer. Starting the quiet head
    // any earlier would still bring the first word in over the last.
    let b = TrackAnalysis {
        mixramp_start_ms: 2_000, vocal_start_ms: 3_100, vocal_end_ms: 4_900,
        vocals: vec![VocalSpan { start_ms: 3_100, end_ms: 4_900 }], ..track(175.0)
    };
    for filter_effects in [false, true] {
        let s = AutoMixSettings { filter_effects, beat_match: false, ..dj() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        // With its effects a DJ waits for the end and switches there.
        if !p.reason.starts_with("switch") {
            assert_eq!(p.in_start_ms, b.silence_start_ms);
            assert!(p.out_start_ms + p.in_delay_ms < a.vocal_end_ms);
        }
        assert_eq!(p.reason.starts_with("switch"), filter_effects, "{}", p.reason);
        assert_eq!(moves::lead_overlap(&p, &a, &b), 0.0, "{p:?}");
    }
}

#[test]
fn a_slow_beat_is_not_a_reason_to_stack_two_timed_words() {
    use crate::types::VocalSpan;
    let line = |start_ms| {
        let end_ms = start_ms + 1_800;
        TrackAnalysis {
            vocal_start_ms: start_ms, vocal_end_ms: end_ms,
            vocals: vec![VocalSpan { start_ms, end_ms }], ..track(80.0)
        }
    };
    let (a, b) = (line(229_800), line(100));
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.in_start_ms <= b.vocal_start_ms && sung_cut_s(&p, &a, MixStyle::ShortBlend) == 0.0);
    assert_eq!(moves::lead_overlap(&p, &a, &b), 0.0, "{p:?}");
}

#[test]
fn a_hit_waits_for_the_last_syllable_of_an_unfinished_bar() {
    let at = 7_800;
    let mut head = Edge { levels: vec![26; Edge::LEVELS], ..Edge::default() };
    head.levels[..(at / Edge::LEVEL_MS) as usize].fill(72);
    let b = profiled(loose(TrackAnalysis {
        intro_end_ms: at, head: Some(head), ..track(160.0)
    }), |i| if i < 5 { BarProfile { level_db: -22.0, low_db: -22.0, ..band(i) } } else { band(i) });
    let mut sung = sung_bars(TrackAnalysis {
        vocal_start_ms: 10_000, vocal_end_ms: 239_500, silence_end_ms: 240_000,
        mixramp_end_ms: 239_700, ..track(80.0)
    });
    sung.outro_bars.push(BarProfile { start_ms: 237_120, voice: 1.0, ..band(0) });
    let p = plan(Some(&sung), Some(&b), 240_000, 240_000, &dj());
    let hit = p.out_start_ms + p.in_delay_ms + at - p.in_start_ms;
    assert!((sung.vocal_end_ms..=240_500).contains(&hit), "first attack at {hit}: {p:?}");
}

#[test]
fn the_first_word_waits_for_the_last_line() {
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 234_000, ..track(120.0) });
    let b = sung_bars(TrackAnalysis { vocal_start_ms: 9_000, vocal_end_ms: 200_000, ..track(170.0) });
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj_unmatched());
    let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
    assert!(first >= a.vocal_end_ms, "both sing for {} ms: {p:?}", a.vocal_end_ms - first);
}

#[test]
fn two_lead_vocals_trade_places_on_the_last_word() {
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 237_900, mixramp_end_ms: 238_200, ..track(120.0) });
    let b = sung_bars(TrackAnalysis { vocal_start_ms: 120, vocal_end_ms: 200_000, ..track(120.0) });
    for s in [dj_unmatched(), AutoMixSettings::default()] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        let last = p.wall_of_out_heard((a.vocal_end_ms - p.out_start_ms) as f64);
        let first = p.wall_of_in_song((b.vocal_start_ms - p.in_start_ms) as f64).max(p.in_delay_ms as f64);
        assert!(last <= first + 500.0, "two leads overlap for {:.0} ms: {p:?}", last - first);
        assert!(p.in_start_ms <= b.vocal_start_ms && p.out_start_ms as f64 + p.out_held_ms() >= a.vocal_end_ms as f64, "lost a word: {p:?}");
    }
    // On one beat a DJ puts them over each other for a line at most, less where the words' times are known.
    let words = |from: i64, to: i64| vec![crate::types::VocalSpan { start_ms: from, end_ms: to }];
    let known = (TrackAnalysis { vocals: words(10_000, 237_900), ..a.clone() }, TrackAnalysis { vocals: words(120, 200_000), ..b.clone() });
    // Two bars more where it sings on past the phrase it is left at.
    for (a, b, most) in [(&a, &b, LOOSE_BOTH_S + 4.0), (&known.0, &known.1, LOOSE_WORDS_S)] {
        let p = plan(Some(a), Some(b), 240_000, 240_000, &dj());
        assert!(moves::lead_overlap(&p, a, b) <= most, "{}", p.reason);
    }
}

/// The incoming band comes in six bars into a quiet opening, off its four-bar lines and before any singing: the mix
/// lands there, on the new section (DJ's longer run-ups may prefer a later phrase line).
#[test]
fn mixes_land_on_a_new_section() {
    let opening = |i: usize| if i < 6 { BarProfile { level_db: -12.0, low_db: -24.0, pulse: 0.0, ..band(i) } } else { BarProfile { change: if i == 6 { 1.0 } else { 0.0 }, ..band(i) } };
    let b = TrackAnalysis { intro_end_ms: 0, ..profiled(track(120.0), opening) };
    let a = profiled(track(120.0), band);
    let section = b.intro_bars[6].start_ms;
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    let lands = p.in_start_ms + p.in_song_ms(swap_at(&p) as f64).round() as i64;
    assert!(p.reason.contains("in on a new section") && (lands - section).abs() <= 2, "lands at {lands}, not {section}: {}", p.reason);
}

fn after(previous: TransitionKind) -> AutoMixSettings {
    AutoMixSettings { previous: Some(previous), ..dj_apart() }
}

/// The outgoing song is not sped up or slowed down past [`SUNG_STRETCH_PCT`] while it sings: tempos 19 % apart meet
/// halfway out of an instrumental ending, not out of one that sings on through the glide.
#[test]
fn singing_is_not_stretched_far() {
    let b = track(152.5);
    let p = plan(Some(&track(128.0)), Some(&b), 240_000, 240_000, &dj_apart());
    assert!(p.kind.beat_matched() && p.out_glide.is_some_and(|g| (g.to - 1.0).abs() * 100.0 > SUNG_STRETCH_PCT), "{}", p.reason);
    let (sung, _) = sung_until(0.5);
    let p = plan(Some(&sung), Some(&b), 240_000, 240_000, &dj_apart());
    // Not that far for a clean mix; further than none at all.
    assert!(p.kind.beat_matched() && p.reason.contains("singing would be stretched"), "{}", p.reason);
    assert!(p.out_glide.is_some_and(|g| (g.to - 1.0).abs() * 100.0 <= LOOSE_STRETCH_PCT), "{p:?}");
    // Tempos 9 % apart, within the limit: the tempo bends over the end of an instrumental ending; under a voice
    // the mix keeps its length unbent, the incoming song easing back after it.
    let near = TrackAnalysis { steady_intro_ms: 1, ..track(140.0) };
    let bar = 4.0 * 60_000.0 / 128.0;
    let bent = plan(Some(&track(128.0)), Some(&near), 240_000, 240_000, &dj_apart());
    let p = plan(Some(&sung), Some(&near), 240_000, 240_000, &dj_apart());
    assert!(bent.kind.beat_matched() && bent.bend.is_some(), "{}", bent.reason);
    assert!(p.kind.beat_matched() && p.bend.is_none() && p.tempo_ramp_ms > 0 && locked_to(&p) - p.out_start_ms as f64 >= 8.0 * bar, "{p:?}");
}

/// A last line sung a bar or two into the closing breakdown is heard whole: the mix leaves after it, not at the
/// breakdown's start. A fade that runs to the song's own end holds the voice to its last word.
#[test]
fn the_last_line_is_heard() {
    let bar: f64 = 4.0 * 60_000.0 / 128.0;
    let end = 120.0 + bar * ((238_500.0 - 120.0) / bar).floor();
    let exit = (end - 6.0 * bar) as i64;
    let vocal_end = exit + (1.5 * bar) as i64;
    let a = TrackAnalysis { exit_ms: exit, vocal_start_ms: 10_000, vocal_end_ms: vocal_end, ..track(128.0) };
    let far = TrackAnalysis { bpm_confidence: 0.1, intro_bpm_confidence: 0.1, ..track(150.0) };
    for s in [dj(), AutoMixSettings { max_transition_s: 40.0, ..Default::default() }] {
        let p = plan(Some(&a), Some(&far), 240_000, 240_000, &s);
        assert!(p.out_start_ms + p.duration_ms >= vocal_end, "{:?} ends before the last word: {}", s.style, p.reason);
    }
    // Its exit moved to the last word is no stop: the next song is not dropped in there as on a song that stops.
    let quiet_after = TrackAnalysis { silence_end_ms: (end - 2.0 * bar) as i64, mixramp_end_ms: (end - 2.0 * bar) as i64, ..a.clone() };
    let ending = Ending::of(&quiet_after, 240_000);
    assert!(ending.sung_into && ending.ring_out().is_none(), "{ending:?}");
    // Sung to half a second before its end: a fade to its end falls only after the last word.
    let to_end = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, silence_end_ms: 238_500, mixramp_end_ms: 238_400, ..track(128.0) };
    let off = AutoMixSettings { filter_effects: false, ..dj() };
    let p = plan(Some(&to_end), Some(&far), 240_000, 240_000, &off);
    assert_eq!(p.kind, TransitionKind::MixRampFade, "{}", p.reason);
    // At most the shortest fall over its end, not a bar of it.
    assert!(p.out_start_ms + p.out_fade_start_ms >= to_end.vocal_end_ms - MIN_FADE_MS, "falls over the last word: {p:?}");
}

/// A low-pass closing no lower than this leaves the outgoing song's body in.
const MELT_GENTLE_HZ: f32 = 400.0;

/// Tempos too far apart to lock: the short blend melts one into the other, the lows changing hands over a bar, its low-pass
/// leaving the body in, and the outgoing singer done early in it.
#[test]
fn short_blend_melts_across_a_tempo_gap() {
    let beat: f64 = 60_000.0 / 128.0;
    let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 225_000, ..track(128.0) };
    let p = plan(Some(&a), Some(&track(170.0)), 240_000, 240_000, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() });
    assert!(p.kind == TransitionKind::FilterRide && p.reason.contains("melt"), "{}", p.reason);
    let (lp, swap) = (p.low_pass.expect("A darkens"), p.bass_swap.expect("one bass at a time"));
    assert!(lp.to_hz > MELT_GENTLE_HZ && swap.len_ms as f64 >= 4.0 * beat - 1.0, "{p:?}");
    assert!(!sings_after(&a, p.out_start_ms as f64 + 0.3 * p.duration_ms as f64), "{p:?}");
}

/// The same for a DJ: the build-up of the next song comes up under the old one as far as it has no drums, and the old
/// one is still heard as it hits. Each keeps its own tempo.
#[test]
fn a_dj_brings_a_build_up_in_under_the_old_song() {
    let a = profiled(track(128.0), band);
    let bar: f64 = 240_000.0 / 95.0;
    let hit = (120.0 + 12.0 * bar).round() as i64;
    let b = |drums_from: usize| profiled(TrackAnalysis { intro_end_ms: hit, drop_ms: hit, ..track(95.0) }, move |i| {
        let pulse = if i < drums_from { 0.0 } else { 1.0 };
        if i < 12 { BarProfile { level_db: -7.0, low_db: -18.0, pulse, ..band(i) } } else { band(i) }
    });
    let p = switched(&a, &b(12));
    assert!(p.reason.contains("of its opening under the old song") && p.tempo_ratio == 1.0 && p.out_glide.is_none(), "{}", p.reason);
    check_skip(&p, &a, &b(12), 240_000);
    let lands = (p.in_delay_ms + hit - p.in_start_ms) as f64;
    assert!(p.in_delay_ms as f64 <= lands - 0.9 * bar && p.bass_swap.is_some_and(|s| (lands - s.at_ms as f64).abs() < 500.0), "{p:?}");
    assert!(p.out_fade_end_ms as f64 >= lands, "both are heard there: {p:?}");
    // Drums in the build-up: nothing of it under the other song's.
    let p = switched(&a, &b(0));
    assert!((p.in_start_ms - hit).abs() <= 60, "{p:?}");
    // The short blend leaves far tempos to a fade.
    assert!(!plan(Some(&a), Some(&b(12)), 240_000, 240_000, &AutoMixSettings::default()).reason.starts_with("switch"));
}

#[test]
fn rounding_a_glide_at_the_end_of_the_grid_keeps_the_same_fade() {
    let intro = track(124.8);
    let verse = TrackAnalysis { vocal_start_ms: 8_000, vocal_end_ms: 16_000, ..intro.clone() };
    let s = AutoMixSettings { filter_effects: false, ..dj() };
    let mix = |end, grid, body, b: &TrackAnalysis| {
        let a = TrackAnalysis {
            duration_ms: end, silence_end_ms: end, mixramp_end_ms: body, outro_grid_to_ms: grid, ..track(120.0)
        };
        let room = Room::new(Some(&a), Some(b), end, b.duration_ms, &s);
        let mut p = blank(TransitionKind::BeatMatched, 219_280, 0, 18_000, String::new());
        p.out_glide = Some(Glide { window: crate::types::Window { start_ms: 0, end_ms: 4_000 }, to: 1.04 });
        (p.out_fade_start_ms, p.out_fade_end_ms) = (14_000, 18_000);
        play_out(&mut p, &a, Some(b), room, &s);
        let beats = warp::Kept::of(&a, b);
        finish_matched(&mut p, &a, b, room, &s, Known { beats: &beats, ear: None });
        p
    };
    // At this speed the extra millisecond of audio takes 0.96 ms to play.
    for end in [240_000, 240_001] {
        let p = mix(end, end, end, &verse);
        assert_eq!(p.out_tail, None);
        assert_eq!(p.out_fade_end_ms, end - 220_000);
        // Once the band has fallen away, the remaining chord
        // can still support an instrumental but must yield to a voice.
        assert_eq!(mix(end, end, 237_500, &intro).out_tail, None);
        let under = mix(end, end, 237_500, &verse);
        assert_eq!(under.out_fade_end_ms, 18_000);
        assert_eq!(under.out_tail.unwrap().end_ms, p.out_fade_end_ms);
    }
    assert!(mix(240_001, 239_500, 240_001, &intro).out_tail.is_some(), "the beats really do part before the end");
}

#[test]
fn a_last_fill_can_give_way_to_strings_after_the_grid_ends() {
    let mut parts = vec![180; 4 * Edge::LEVELS];
    parts[..250].fill(30);
    parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(30);
    let mut a = profiled(TrackAnalysis {
        tail: Some(Edge { parts, ..Edge::default() }), outro_grid_to_ms: 230_000, ..track(120.0)
    }, band);
    let b = track(128.0);
    let p = blank(TransitionKind::BeatMatched, 220_000, 0, 16_000, String::new());
    let holds = |a: &TrackAnalysis| beats_hold(&p, a, &warp::Kept::of(a, &b));
    assert_eq!(moves::drums_end(&a), Some(230_000));
    assert_eq!(holds(&a), a.silence_end_ms);
    a.vocal_end_ms = 236_000;
    assert_eq!(holds(&a), 230_000, "a returning singer");
    a.vocal_end_ms = 0;
    a.outro_beats.push(crate::types::Beat { at_ms: 232_500, sure: true, downbeat: false });
    assert_eq!(holds(&a), 230_000, "a measured beat past the last fill");
    a.outro_beats.clear();
    a.tail.as_mut().unwrap().parts[280..Edge::LEVELS].fill(30);
    assert_eq!(holds(&a), 230_000, "the drums start again");
}

// These records cannot share one beat. There are exactly three
// or six bars of the old groove under the new four-bar build.
fn distant_drop(bpm: f64, drums: u8) -> (TrackAnalysis, TrackAnalysis) {
    let edge = |level| {
        let mut parts = vec![120; Edge::LEVELS * 4];
        parts[..Edge::LEVELS].fill(level);
        parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(32);
        Some(Edge { parts, levels: vec![26; Edge::LEVELS], mids: vec![30; Edge::LEVELS], ..Edge::default() })
    };
    let a = profiled(TrackAnalysis { tail: edge(24), ..track(bpm) }, band);
    let b = profiled(TrackAnalysis { head: edge(drums), drop_ms: 16_120, ..track(120.0) },
        |i| if i < 8 { held_back(i) } else { band(i) });
    (a, b)
}

#[test]
fn three_beats_to_four_need_real_attacks_and_a_repeating_instrumental() {
    use crate::types::Beat;
    let (mut a, mut b) = distant_drop(160.0, 24);
    a.vocal_end_ms = 236_000;
    a.stop_ms = 238_000;
    a.outro_beats = (0..=20).map(|i| Beat { at_ms: 230_500 + i * 375, downbeat: i % 4 == 0, sure: i < 20 }).collect();
    b.vocal_start_ms = 24_000;
    b.vocal_end_ms = 160_000;
    b.intro_beats = (0..=32).map(|i| Beat { at_ms: 120 + i * 500, downbeat: i % 4 == 0, sure: true }).collect();
    b.intro_bars = (0..10).map(|i| BarProfile {
        start_ms: 120 + i * 2_000, low_db: -1.0, repeat1: Some(0.8), pulse: 0.9, change: if i == 8 { 0.9 } else { 0.1 },
        ..BarProfile::default()
    }).collect();
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::across_tempos(a, b, FOUR_MINUTES, &dj());
    let p = play(&a, &b).unwrap();
    assert_eq!(hits_at(&p, b.drop_ms), a.stop_ms);
    assert_eq!(hits_at(&p, 10_120), a.stop_ms - 16 * 375);
    assert_eq!(p.in_ratio_at(p.duration_ms as f64), 1.0);
    check_skip(&p, &a, &b, a.duration_ms);
    a.outro_beats[8].sure = false;
    assert!(play(&a, &b).is_none());
    a.outro_beats[8].sure = true;
    b.intro_bars[1].voice = 0.8;
    assert!(play(&a, &b).is_none());
    b.intro_bars[1].voice = 0.0;
    b.intro_beats[26].at_ms += 90;
    assert!(play(&a, &b).is_none());
}

#[test]
fn distant_tempos_meet_on_the_drop_without_bending_the_old_song() {
    for bpm in [90.0, 183.0] {
        let (a, b) = distant_drop(bpm, 80);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind == TransitionKind::EchoOut && p.echo.is_some(), "{}", p.reason);
        let hand = p.takeover_ms.unwrap() as f64;
        let at = |t| p.out_start_ms as f64 + p.wall_of_in_song((t - p.in_start_ms) as f64);
        assert!(on_downbeat(&a, at(8_120)) && on_downbeat(&a, at(b.drop_ms)), "{p:?}");
        assert!((p.in_start_ms as f64 + p.in_song_ms(hand) - b.drop_ms as f64).abs() <= 1.5);
        assert!(p.bass_swap.unwrap().at_ms < p.out_fade_end_ms && (p.out_fade_end_ms as f64) < hand);
        assert!(p.held_back.is_none() && p.out_ratio_at(hand) == 1.0);
        assert_eq!(p.in_ratio_at(60_000.0), 1.0);
        assert_eq!(p.tempo_ramp_ms > 0, bpm != 90.0);
        check_skip(&p, &a, &b, a.duration_ms);
    }
}

#[test]
fn distant_tempos_give_a_fill_room_but_never_skip_an_earlier_word() {
    let (a, mut b) = distant_drop(180.0, 35);
    let play = |b: &TrackAnalysis| moves::across_tempos(&a, b, FOUR_MINUTES, &dj());
    let p = play(&b).unwrap();
    assert_eq!(p.in_start_ms, 11_870, "two bars and half a beat for the entrance");
    assert_eq!(p.in_fade_start_ms, p.in_delay_ms);
    assert!(p.held_back.is_some_and(|h| h.part == crate::types::Part::Drums && h.at_ms == p.out_fade_end_ms));
    assert_eq!(hits_at(&p, b.drop_ms), p.out_start_ms + p.takeover_ms.unwrap());
    check_skip(&p, &a, &b, a.duration_ms);
    b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 50..][..6].fill(24);
    assert!(play(&b).is_none(), "a pickup under the closed fader");
    b.vocal_start_ms = 10_000;
    b.vocal_end_ms = 45_000;
    let p = play(&b).unwrap();
    assert!(p.in_start_ms < b.vocal_start_ms && p.held_back.is_none());
    b.vocal_start_ms = 500;
    assert!(play(&b).is_none(), "a different first line");
}

#[test]
fn distant_tempos_answer_a_sung_bar_that_the_lyrics_missed() {
    let (mut a, b) = distant_drop(90.0, 80);
    let long = moves::across_tempos(&a, &b, FOUR_MINUTES, &dj()).unwrap();
    let word = long.out_start_ms + long.takeover_ms.unwrap() - 8_000;
    let at = ((word - 180_000) / Edge::LEVEL_MS) as usize;
    a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + at..][..11].fill(24);
    let reply = moves::across_tempos(&a, &b, FOUR_MINUTES, &dj()).unwrap();
    assert!(reply.out_start_ms >= word + 2_200);
    assert!(reply.in_start_ms > long.in_start_ms && reply.held_back.is_none());
    assert_eq!(hits_at(&reply, b.drop_ms), hits_at(&long, b.drop_ms));
}

#[test]
fn distant_tempos_let_the_roll_introduce_a_voice_but_keep_the_groove_under_sparse_claps() {
    let (a, mut b) = distant_drop(180.0, 35);
    b.vocal_start_ms = 15_200;
    b.vocal_end_ms = 45_000;
    let n = Edge::LEVELS;
    b.head.as_mut().unwrap().parts[3 * n + 76..][..6].fill(24);
    let play = |b: &TrackAnalysis, previous| moves::across_tempos(&a, b, FOUR_MINUTES, &AutoMixSettings { previous, ..dj() });
    let call = play(&b, None).unwrap();
    assert_eq!(call.kind, TransitionKind::FilterOut);
    assert!(call.echo.is_none() && call.held_back.is_none());
    assert!(call.in_start_ms >= b.drop_ms - 2_500);
    assert!(hits_at(&call, b.vocal_start_ms) > call.out_start_ms + call.in_fade_end_ms);
    assert_eq!(hits_at(&call, b.drop_ms), call.out_start_ms + call.takeover_ms.unwrap());
    assert!(play(&b, Some(call.kind)).is_none());
    let h = b.head.as_mut().unwrap();
    h.parts[3 * n + 53..][..5].fill(24);
    assert!(play(&b, None).is_none(), "a line in the part we would skip");

    b.vocal_start_ms = 15_880;
    let h = b.head.as_mut().unwrap();
    h.parts[3 * n..3 * n + 79].fill(100);
    h.parts[2 * n..3 * n].fill(80);
    h.parts[..n].fill(100);
    for i in (0..n).step_by(5) { h.parts[i] = 24; }
    let claps = play(&b, None).unwrap();
    assert!(claps.held_back.is_some_and(|h| h.part == crate::types::Part::Drums && h.at_ms < claps.out_fade_start_ms));
    assert!(claps.out_fade_end_ms + 250 > claps.takeover_ms.unwrap());
    assert_eq!(hits_at(&claps, b.drop_ms), claps.out_start_ms + claps.takeover_ms.unwrap());
    check_skip(&claps, &a, &b, a.duration_ms);
}

#[test]
fn distant_tempos_can_use_a_repeated_sample_but_not_just_a_repeated_beat() {
    let (mut a, mut b) = distant_drop(180.0, 60);
    b.vocal_start_ms = 120;
    b.vocal_end_ms = 28_000;
    let n = Edge::LEVELS;
    let head = b.head.as_mut().unwrap();
    for i in 1..81 {
        let v = 25 + ((i % 40) % 7) as u8 * 4;
        head.mids[i] = v;
        head.parts[3 * n + i] = v;
    }
    let pick = |a: &TrackAnalysis, b: &TrackAnalysis, part_singers| {
        moves::across_tempos(a, b, FOUR_MINUTES, &AutoMixSettings { part_singers, ..dj() })
    };
    let m = pick(&a, &b, false).unwrap();
    assert_eq!(hits_at(&m, b.drop_ms), m.out_start_ms + m.takeover_ms.unwrap());
    assert!(m.fader_ride.is_some_and(|r| r.db < 0.0 && !r.outgoing && r.window.end_ms < m.out_fade_start_ms));
    let voice = &mut a.tail.as_mut().unwrap().parts[3 * n..];
    voice[((m.out_start_ms - 180_000) / Edge::LEVEL_MS + 5) as usize..].fill(24);
    let plain = pick(&a, &b, false).unwrap();
    assert!(plain.out_unsung_from_ms.is_none());
    let offered = pick(&a, &b, true).unwrap();
    if can_hold_singers() {
        let rest = offered.out_unsung_from_ms.unwrap();
        assert!(rest > m.out_start_ms && rest <= m.out_start_ms + m.in_delay_ms);
        assert_eq!(offered.in_start_ms, plain.in_start_ms);
        assert_eq!(offered.bass_swap, plain.bass_swap);
        assert!(offered.out_eq.unwrap().mid.unwrap().db > plain.out_eq.unwrap().mid.unwrap().db);
    }
    // A much quieter hum can move behind the sample using just
    // EQ. The fallback and the prepared mix keep the same drums.
    a.tail.as_mut().unwrap().parts[..n].fill(12);
    let drums = pick(&a, &b, true).unwrap();
    assert!(drums.out_unsung_from_ms.is_none());
    assert!(drums.sounds_same(&pick(&a, &b, false).unwrap()));
    assert_eq!(drums.in_start_ms, plain.in_start_ms);
    assert_eq!(drums.takeover_ms, plain.takeover_ms);
    assert!(drums.echo.unwrap().wet_db < plain.echo.unwrap().wet_db);
    assert!(drums.out_eq.unwrap().high.unwrap().window.end_ms < plain.out_eq.unwrap().high.unwrap().window.end_ms);
    // The last bar becomes a pickup in its own right only if
    // the drums actually stop and the old band still has a hit.
    let last = drums.out_start_ms + drums.takeover_ms.unwrap() - 1_333;
    a.outro_beats.push(crate::types::Beat { at_ms: last, sure: true, downbeat: true });
    b.head.as_mut().unwrap().parts[61..81].fill(20);
    assert_eq!(pick(&a, &b, true).unwrap().in_start_ms, plain.in_start_ms);
    b.head.as_mut().unwrap().parts[71..81].fill(90);
    assert_eq!(pick(&a, &b, true).unwrap().in_start_ms, plain.in_start_ms, "no rest to open in");
    for i in [23, 63] {
        b.head.as_mut().unwrap().parts[3 * n + i..][..3].fill(70);
    }
    let call = pick(&a, &b, true).unwrap();
    assert_eq!(call.tempo_ratio, 1.0);
    assert_eq!(hits_at(&call, b.drop_ms - 3_000), last);
    assert_eq!(call.out_start_ms + call.in_fade_end_ms, last - 125);
    assert!(call.out_start_ms + call.out_fade_end_ms < last + 250);
    assert!(call.out_tail.is_none() && call.fader_ride.is_none());
    assert!(call.sounds_same(&pick(&a, &b, false).unwrap()));
    check_skip(&call, &a, &b, a.duration_ms);
    a.outro_beats[0].sure = false;
    assert_eq!(pick(&a, &b, true).unwrap().in_start_ms, plain.in_start_ms);
    b.head.as_mut().unwrap().parts[3 * n + 78] = 100;
    assert!(pick(&a, &b, true).is_none(), "a different last syllable");
    let head = b.head.as_mut().unwrap();
    head.parts[3 * n..].fill(100);
    assert!(pick(&a, &b, true).is_none(), "no evidence of the singer");
}

#[test]
fn only_a_repeated_sample_can_answer_a_word_over_the_last_hit() {
    use crate::types::Beat;
    let (mut a, mut b) = distant_drop(120.0, 60);
    let n = Edge::LEVELS;
    a.vocal_end_ms = 236_120;
    a.silence_end_ms = 238_300;
    a.outro_beats = vec![Beat { at_ms: 236_120, downbeat: true, sure: true }];
    a.outro_bars = vec![
        BarProfile { start_ms: 234_120, ..band(0) },
        BarProfile { start_ms: 236_120, voice: 0.75, pulse: 0.25, ..band(1) },
    ];
    let tail = a.tail.as_mut().unwrap();
    tail.parts[281..n].fill(180);
    tail.parts[3 * n + 280..3 * n + 283].fill(24);
    b.vocal_start_ms = 120;
    b.vocal_end_ms = 28_000;
    b.intro_beats = vec![Beat { at_ms: 8_120, downbeat: true, sure: true }];
    let head = b.head.as_mut().unwrap();
    for i in 1..81 {
        let v = 25 + ((i % 40) % 7) as u8 * 4;
        head.mids[i] = v;
        head.parts[3 * n + i] = v;
    }
    let s = dj();
    let mut wash = blank(TransitionKind::ReverbWash, 234_620, 0, 6_000, String::new());
    wash.in_delay_ms = 700;
    wash.out_fade_start_ms = 2_000;
    wash.high_pass = Some(Sweep { start_ms: 2_000, end_ms: 6_000, from_hz: 20.0, to_hz: 300.0 });
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, b, &s), b);
    let answer = play(&a, &b).unwrap();
    assert!(answer.in_start_ms < 8_120 && answer.in_start_ms > 8_000);
    assert!(answer.in_fade_end_ms <= answer.in_delay_ms + 8_120 - answer.in_start_ms);
    assert!(hits_at(&answer, 8_120) >= 237_120);
    check_skip(&answer, &a, &b, a.duration_ms);
    a.tail.as_mut().unwrap().parts[3 * n + 287] = 18;
    assert!(play(&a, &b).is_none(), "a second word is still audible");
    a.tail.as_mut().unwrap().parts[3 * n + 287] = 120;
    b.head.as_mut().unwrap().mids[50] = 120;
    assert!(play(&a, &b).is_none(), "a different first phrase");
}

#[test]
fn distant_tempos_need_a_real_drop_a_steady_bar_and_the_settings_for_it() {
    let (a, mut b) = distant_drop(93.0, 80);
    let play = |a: &TrackAnalysis, b: &TrackAnalysis, s: AutoMixSettings| moves::across_tempos(a, b, FOUR_MINUTES, &s);
    assert!(play(&a, &b, dj()).is_some());
    for settings in [
        AutoMixSettings::default(), dj_unmatched(), AutoMixSettings { keep_pitch: false, ..dj() },
        AutoMixSettings { bass_swap: false, ..dj() }, AutoMixSettings { filter_effects: false, ..dj() },
        AutoMixSettings { previous: Some(TransitionKind::EchoOut), ..dj() },
        AutoMixSettings { max_tempo_change_pct: 2.0, ..dj() },
    ] {
        assert!(play(&a, &b, settings).is_none());
    }
    assert!(moves::across_tempos(&a, &b, Room { max_len: 4_000, ..FOUR_MINUTES }, &dj()).is_none());
    assert!(play(&TrackAnalysis { vocal_end_ms: 237_000, ..a.clone() }, &b, dj()).is_none());
    assert!(play(&TrackAnalysis { beats_per_bar: 3, ..a.clone() }, &b, dj()).is_none());
    assert!(play(&TrackAnalysis { outro_grid_to_ms: 225_000, ..a.clone() }, &b, dj()).is_none());
    b.intro_bars[8].low_db = -12.0;
    assert!(play(&a, &b, dj()).is_none());
}

/// A pickup ends in a snare roll. Keep the opening riff and the roll together, at
/// native tempo. Another drummer playing through the opening rules that out.
#[test]
fn a_fill_is_not_four_bars_of_drums() {
    let a = profiled(TrackAnalysis {
        tail: Some(Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() }), ..track(95.0)
    }, band);
    let drop = 8_120;
    let intro = |drums_from: usize, pulses: bool| {
        let mut parts = vec![180; 4 * Edge::LEVELS];
        parts[drums_from..Edge::LEVELS].fill(28);
        let mut levels = vec![36; Edge::LEVELS];
        if pulses {
            levels[..30].as_chunks_mut::<5>().0.iter_mut().for_each(|x| x[..2].fill(70));
        }
        let head = Some(Edge { levels, parts, ..Edge::default() });
        profiled(TrackAnalysis { head, drop_ms: drop, intro_end_ms: drop, ..track(120.0) }, |i| if i < 4 { held_back(i) } else { band(i) })
    };
    let s = dj();
    let with_pickup = |b: &TrackAnalysis| moves::segues(&unmatched(&a, b, &s)).into_iter()
        .map(|m| m.plan).find(|p| p.in_start_ms < 200 && p.bass_swap.is_some_and(|x| x.at_ms > 7_000));
    let p = with_pickup(&intro(36, false)).expect("the fill leads into the hit");
    assert!(p.in_fade_end_ms < 7_000 && p.tempo_ratio == 1.0 && p.out_glide.is_none(), "{p:?}");
    assert!(on_downbeat(&a, hits_at(&p, drop) as f64));
    assert!(with_pickup(&intro(0, false)).is_none());
    assert!(with_pickup(&intro(36, true)).is_none(), "a pulsing intro fights the old tempo");
    let b = intro(36, false);
    let mut pair = unmatched(&a, &b, &s);
    pair.room.max_len = 11_000;
    let short = moves::segues(&pair).into_iter().map(|m| m.plan).find(|p| p.in_start_ms < 200 && p.bass_swap.is_some_and(|x| x.at_ms > 7_000)).unwrap();
    assert!(short.out_fade_end_ms <= short.duration_ms && short.duration_ms <= pair.room.max_len, "{short:?}");

    // The last drum bar can give way to the guitar. Leave the snare
    // pickup at the new tempo alone, with only the room still up.
    let mut fading = a.clone();
    fading.tail.as_mut().unwrap().parts[..Edge::LEVELS - 24].fill(28);
    let mut b = b;
    b.head.as_mut().unwrap().levels[..40].fill(44);
    let pickup = |a: &TrackAnalysis| moves::segues(&unmatched(a, &b, &s)).into_iter()
        .map(|m| m.plan).filter(|p| p.in_start_ms < 200 && p.bass_swap.is_some_and(|x| x.at_ms > 7_000));
    let p = pickup(&fading).find(|p| p.out_fade_end_ms == 6_000).expect("a full bar for the fill");
    assert!(p.low_pass.unwrap().start_ms < p.out_fade_start_ms);
    assert!(p.reverb.unwrap().send.end_ms < p.out_fade_end_ms);
    let lift = p.fader_ride.unwrap();
    assert!(!lift.outgoing && lift.db > 0.0 && lift.window.end_ms < 8_000);
    assert_eq!(p.tempo_ratio, 1.0);

    fading.vocal_end_ms = p.out_start_ms + 6_000;
    let p = pickup(&fading).find(|p| (p.out_start_ms + 6_000 - fading.vocal_end_ms).abs() < 800).expect("a last line over the riff");
    assert!(p.out_start_ms + p.out_fade_start_ms >= fading.vocal_end_ms - 320);
    assert!(p.out_fade_end_ms >= 8_000);
}

#[test]
fn a_long_riser_leaves_the_first_line_audible_over_the_closing_drums() {
    use crate::types::{FaderRide, NoiseSweep, Window};
    let n = Edge::LEVELS;
    let mut a = TrackAnalysis { tail: Some(Edge { parts: vec![180; 4 * n], ..Edge::default() }), ..track(120.0) };
    let mut b = TrackAnalysis {
        vocal_start_ms: 6_100, vocal_end_ms: 120_000,
        head: Some(Edge { parts: vec![180; 4 * n], ..Edge::default() }), ..track(120.0)
    };
    b.head.as_mut().unwrap().parts[3 * n + 31..].fill(24);
    let mut m = blank(TransitionKind::BeatMatched, 216_000, 6_000, 24_000, "a riser into it".into());
    m.bass_swap = Some(BassSwap { at_ms: 19_500, len_ms: 500, cut_hz: BASS_CUT_HZ });
    m.in_delay_ms = 8_000;
    m.in_fade_start_ms = 8_000;
    m.in_fade_end_ms = 14_000;
    m.out_fade_start_ms = 20_000;
    m.out_fade_end_ms = 24_000;
    m.high_pass = Some(Sweep { start_ms: 16_000, end_ms: 20_000, from_hz: 40.0, to_hz: 300.0 });
    m.low_pass = Some(low_pass(20_000, 24_000, 800.0));
    m.noise = Some(NoiseSweep { window: Window { start_ms: 16_000, end_ms: 20_000 }, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
    m.fader_ride = Some(FaderRide { window: Window { start_ms: 17_000, end_ms: 19_500 }, db: -9.0, outgoing: false, approach: None });
    let play = |m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis| {
        let mut answer = m.clone();
        bridge::open_verse(&mut answer, a, b, a.duration_ms);
        answer
    };
    let answer = play(&m, &a, &b);
    assert_eq!(hits_at(&answer, b.vocal_start_ms), hits_at(&m, b.vocal_start_ms));
    assert_eq!(answer.in_fade_end_ms, 8_100);
    assert_eq!(answer.bass_swap, m.bass_swap);
    assert!(answer.noise.is_none() && answer.out_eq.is_some());
    assert_eq!(answer.out_fade_end_ms, 20_000);
    check_skip(&answer, &a, &b, a.duration_ms);
    // A vocal figure can repeat through what the timed lyrics call
    // an instrumental intro. Don't run the riser over its last pass.
    let motif = TrackAnalysis { vocal_start_ms: 18_000, drop_ms: 18_000, ..b.clone() };
    let build = TransitionPlan { out_fade_start_ms: 20_500, ..m.clone() };
    let verse = play(&build, &a, &motif);
    assert!(verse.noise.is_none() && verse.out_eq.is_some());
    assert!(verse.in_fade_end_ms <= build.in_delay_ms + Edge::LEVEL_MS);
    assert_eq!(verse.out_fade_end_ms, build.out_fade_end_ms);
    assert!(verse.fader_ride.unwrap().db > build.fader_ride.unwrap().db);
    let layered = TransitionPlan { out_eq: answer.out_eq, ..build };
    assert!(play(&layered, &a, &motif).sounds_same(&layered));
    // A wordless refrain starts again on that same downbeat.
    // The instrumental pickup can cover a breath just before it.
    let mut hum = a.clone();
    hum.vocals.push(crate::types::VocalSpan { start_ms: 205_000, end_ms: 208_000 });
    let riff = TrackAnalysis {
        intro_bars: vec![BarProfile { start_ms: 120, low_db: -24.0, level_db: -8.0, ..Default::default() }],
        ..b.clone()
    };
    hum.tail.as_mut().unwrap().parts[3 * n + 211..3 * n + 235].fill(20);
    assert!(play(&m, &hum, &riff).sounds_same(&m), "the hum never takes a breath");
    hum.tail.as_mut().unwrap().parts[3 * n + 217..3 * n + 219].fill(180);
    let early = play(&m, &hum, &riff);
    assert_eq!(early.in_start_ms, 120);
    assert_eq!(hits_at(&early, riff.vocal_start_ms), hits_at(&m, riff.vocal_start_ms));
    assert!(early.out_fade_end_ms < m.in_delay_ms && early.in_fade_end_ms < early.out_fade_end_ms);
    check_skip(&early, &hum, &riff, a.duration_ms);
    hum.silence_end_ms += 1_000;
    assert!(play(&m, &hum, &riff).sounds_same(&m), "too much music after the breath");
    m.out_start_ms -= 14_000;
    let long = play(&m, &a, &b);
    assert_eq!(long.in_fade_end_ms, 8_100);
    assert_eq!(long.out_fade_end_ms, m.out_fade_end_ms);
    check_skip(&long, &a, &b, a.duration_ms);
    a.tail.as_mut().unwrap().parts[..2 * n].fill(16);
    let drums = play(&m, &a, &b);
    assert!(drums.out_eq.unwrap().mid.unwrap().db < long.out_eq.unwrap().mid.unwrap().db);
    assert_eq!(drums.bass_swap, long.bass_swap);
    a.vocal_end_ms = 211_000;
    assert!(play(&m, &a, &b).sounds_same(&m), "the lead is still singing");
    a.vocal_end_ms = 0;
    a.tail.as_mut().unwrap().parts[3 * n + 150..3 * n + 160].fill(22);
    assert!(play(&m, &a, &b).sounds_same(&m), "the hum carries on past the timed words");
    a.tail.as_mut().unwrap().parts[3 * n..].fill(180);
    b.head.as_mut().unwrap().parts[3 * n..].fill(180);
    assert!(play(&m, &a, &b).sounds_same(&m), "timings alone cannot establish the opening");
}

#[test]
fn a_double_time_fill_clears_the_slower_first_line_without_shortening_the_song() {
    use crate::types::{FaderRide, NoiseSweep, Window};
    let a = track(180.0);
    let mut b = TrackAnalysis {
        vocal_start_ms: 10_000, vocal_end_ms: 180_000, drop_ms: 11_000,
        head: Some(Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() }), ..track(90.0)
    };
    let mut m = blank(TransitionKind::BeatMatched, 216_000, 0, 22_000, "a riser into it".into());
    m.bass_swap = Some(BassSwap { at_ms: 8_000, len_ms: 400, cut_hz: BASS_CUT_HZ });
    m.out_fade_start_ms = 16_000;
    m.high_pass = Some(Sweep { start_ms: 7_000, end_ms: 11_000, from_hz: 40.0, to_hz: 300.0 });
    m.low_pass = Some(low_pass(11_000, 22_000, 800.0));
    m.noise = Some(NoiseSweep { window: Window { start_ms: 7_000, end_ms: 11_000 }, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
    m.fader_ride = Some(FaderRide { window: Window { start_ms: 7_500, end_ms: 8_400 }, db: 4.0, outgoing: false, approach: None });
    let mut mixed = m.clone();
    bridge::clear_riser(&mut mixed, &a, &b, a.duration_ms, DJ_DRIFT_LIMIT);
    assert!(mixed.noise.is_none() && mixed.reverb.is_some());
    assert!(mixed.out_eq.unwrap().high.unwrap().window.end_ms <= b.vocal_start_ms);
    assert_eq!(mixed.bass_swap, m.bass_swap);
    assert_eq!(mixed.duration_ms, m.duration_ms);
    check_skip(&mixed, &a, &b, a.duration_ms);
    b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(20);
    let mut full = m.clone();
    bridge::clear_riser(&mut full, &a, &b, a.duration_ms, DJ_DRIFT_LIMIT);
    assert!(full.sounds_same(&m), "the opening already has its own drummer");
}

#[test]
fn let_a_spoken_tag_land_before_the_verse() {
    use crate::types::{Beat, VocalSpan};
    let n = Edge::LEVELS;
    let mut a = track(120.0);
    a.tail = Some(Edge { parts: vec![24; 4 * n], ..Edge::default() });
    let mut b = TrackAnalysis {
        vocal_start_ms: 6_100, vocal_end_ms: 190_000,
        vocals: vec![VocalSpan { start_ms: 6_100, end_ms: 8_100 }, VocalSpan { start_ms: 11_100, end_ms: 190_000 }],
        intro_beats: vec![Beat { at_ms: 100, downbeat: true, sure: true }],
        head: Some(Edge { parts: vec![180; 4 * n], ..Edge::default() }),
        ..track(130.0)
    };
    b.head.as_mut().unwrap().parts[2 * n..3 * n].fill(32);
    b.head.as_mut().unwrap().parts[3 * n + 30..][..9].fill(24);
    let mut wash = blank(TransitionKind::ReverbWash, 228_000, 8_100, 8_000, String::new());
    wash.in_fade_end_ms = 3_000;
    wash.bass_swap = Some(BassSwap { at_ms: 3_000, len_ms: 500, cut_hz: BASS_CUT_HZ });
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, b, &dj()), b);
    let m = play(&a, &b).unwrap();
    assert_eq!(hits_at(&m, b.vocal_start_ms), 231_500);
    assert_eq!(m.in_start_ms, b.silence_start_ms);
    assert!(m.in_fade_end_ms < b.vocal_start_ms - m.in_start_ms);
    check_skip(&m, &a, &b, a.duration_ms);
    b.head.as_mut().unwrap().parts[2 * n..3 * n].fill(180);
    assert!(play(&a, &b).is_none(), "silence cannot carry the intro");
    b.head.as_mut().unwrap().parts[2 * n..3 * n].fill(32);
    // The last two beats of the outgoing song before the call.
    let hit = n - ((a.duration_ms - hits_at(&m, b.vocal_start_ms)) / Edge::LEVEL_MS) as usize;
    let last = hit - 6..hit;
    a.tail.as_mut().unwrap().parts[last.clone()].fill(180);
    assert!(play(&a, &b).is_none(), "the last guitar chord needs room");
    a.tail.as_mut().unwrap().parts[last].fill(24);
    a.tail.as_mut().unwrap().parts[n..2 * n].fill(180);
    assert!(play(&a, &b).is_none(), "a drum fill without bass leaves the pickup exposed");
    a.tail.as_mut().unwrap().parts[n..2 * n].fill(24);
    a.stop_ms = 231_500;
    assert!(play(&a, &b).is_none(), "a hard stop would strand the tag without its groove");
    a.stop_ms = 0;
    a.vocal_end_ms = 231_500;
    assert!(play(&a, &b).is_none(), "the old singer still has the floor");
    a.vocal_end_ms = 0;
    b.head.as_mut().unwrap().parts[..n].fill(24);
    assert!(play(&a, &b).is_none(), "do not run two kits at different speeds");
}

#[test]
fn a_fading_hook_can_leave_two_beats_for_the_next_singer() {
    use crate::types::{Beat, VocalSpan};
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![22; n], parts: vec![180; 4 * n], ..Edge::default() };
    tail.levels[275..].fill(70);
    tail.parts[..n].fill(20);
    let mut a = TrackAnalysis {
        exit_ms: 230_000, tail: Some(tail), vocal_end_ms: 229_800,
        vocals: vec![VocalSpan { start_ms: 226_000, end_ms: 229_800 }],
        outro_beats: (0..=2).map(|i| Beat { at_ms: 230_000 + i * 500, sure: true, downbeat: i == 0 }).collect(),
        outro_bars: vec![
            BarProfile { start_ms: 228_000, repeat4: Some(0.9), ..Default::default() },
            BarProfile { start_ms: 230_000, ..Default::default() },
        ], ..track(120.0)
    };
    let mut b = TrackAnalysis {
        vocal_start_ms: 900, vocal_end_ms: 220_000, drop_ms: 18_000,
        head: Some(Edge { parts: vec![180; 4 * n], ..Edge::default() }),
        intro_beats: vec![Beat { at_ms: 2_000, downbeat: true, sure: true }],
        intro_bars: vec![BarProfile { start_ms: 2_000, level_db: -7.0, low_db: -14.0, voice: 0.9, ..Default::default() }],
        ..track(120.0)
    };
    let s = dj();
    let mut wash = blank(TransitionKind::ReverbWash, 231_500, 300, 6_000, String::new());
    wash.in_delay_ms = 2_000;
    wash.in_fade_end_ms = 3_600;
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, b, &s), b);
    let answer = play(&a, &b).unwrap();
    let drums = answer.out_loop.unwrap();
    assert_eq!((answer.out_start_ms + drums.at_ms, drums.ms), (230_000, 1_000));
    assert!(answer.in_fade_end_ms < answer.in_delay_ms + b.vocal_start_ms);
    check_skip(&answer, &a, &b, a.duration_ms);
    b.head.as_mut().unwrap().parts[..n].fill(24);
    assert!(play(&a, &b).is_none(), "the next drummer is already playing");
    b.head.as_mut().unwrap().parts[..n].fill(180);
    a.tail.as_mut().unwrap().parts[3 * n + 254] = 18;
    assert!(play(&a, &b).is_none(), "a stray syllable would repeat on every pass");
}

#[test]
fn a_count_in_survives_the_last_instrumental_fill() {
    use crate::types::{Beat, VocalSpan};
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![20; n], parts: vec![180; 4 * n], ..Edge::default() };
    tail.levels[276..].fill(60);
    let mut a = TrackAnalysis {
        exit_ms: 232_000, tail: Some(tail),
        vocals: vec![VocalSpan { start_ms: 225_000, end_ms: 229_000 }],
        outro_beats: vec![Beat { at_ms: 230_000, downbeat: true, sure: true }], ..track(120.0)
    };
    let b = TrackAnalysis {
        vocal_start_ms: 800, vocal_end_ms: 190_000, drop_ms: 6_200,
        intro_beats: vec![Beat { at_ms: 200, downbeat: true, sure: true }], ..track(80.0)
    };
    let s = dj();
    let wash = blank(TransitionKind::ReverbWash, a.exit_ms, b.drop_ms, 5_000, String::new());
    let play = |a: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, &b, &s), &b);
    let answer = play(&a).unwrap();
    assert_eq!(answer.in_start_ms, 0);
    assert_eq!(hits_at(&answer, 200), 230_000);
    assert!(answer.out_fade_end_ms < answer.in_delay_ms + b.vocal_start_ms);
    check_skip(&answer, &a, &b, a.duration_ms);
    a.vocals.push(VocalSpan { start_ms: 230_100, end_ms: 234_000 });
    assert!(play(&a).is_none(), "the singer returns over the fill");
}

#[test]
fn a_final_chant_echoes_only_into_an_empty_pickup() {
    use crate::types::Beat;
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![22; n], parts: vec![180; 4 * n], ..Edge::default() };
    tail.levels[275..].fill(70);
    tail.parts[3 * n + 250] = 18;
    let mut a = TrackAnalysis {
        exit_ms: 230_000, tail: Some(tail), vocal_end_ms: 230_000,
        outro_beats: vec![Beat { at_ms: 230_000, sure: true, downbeat: true }], ..track(120.0)
    };
    let mut b = TrackAnalysis {
        vocal_start_ms: 4_000, vocal_end_ms: 170_000,
        intro_beats: vec![Beat { at_ms: 1_200, downbeat: true, sure: true }], ..track(150.0)
    };
    let s = dj();
    let mut wash = blank(TransitionKind::ReverbWash, a.exit_ms, 0, 9_000, String::new());
    wash.in_delay_ms = 2_000;
    wash.out_fade_end_ms = 8_000;
    wash.high_pass = Some(Sweep { start_ms: 2_000, end_ms: 8_000, from_hz: 20.0, to_hz: 300.0 });
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, b, &s), b);
    let answer = play(&a, &b).unwrap();
    let echo = answer.echo.unwrap();
    assert_eq!(echo.delay_ms, 400);
    assert!(echo.send.unwrap().end_ms < answer.in_delay_ms);
    assert!(answer.out_fade_end_ms < answer.in_delay_ms + 1_200);
    check_skip(&answer, &a, &b, a.duration_ms);
    b.vocal_start_ms = 1_200;
    assert!(play(&a, &b).is_none());
    b.vocal_start_ms = 4_000;
    a.tail.as_mut().unwrap().parts[3 * n + 252] = 18;
    assert!(play(&a, &b).is_none(), "a longer line is still in progress");
    // Measured, the pickup is as empty as it is marked, until a wordless call comes in with it.
    a.tail.as_mut().unwrap().parts[3 * n + 252] = 180;
    (a.lufs, b.lufs) = (-11.0, -11.0);
    b.head = Some(Edge { levels: vec![22; n], parts: vec![180; 4 * n], ..Edge::default() });
    assert_eq!(play(&a, &b), Some(answer), "nobody sings over the repeats");
    b.head.as_mut().unwrap().parts[3 * n..3 * n + 3].fill(24);
    assert!(play(&a, &b).is_none(), "the loudest repeat covers the call");
}

/// The accent sent across two tempos is a hit or a whole word of the old song.
#[test]
fn distant_tempos_do_not_repeat_half_a_word() {
    for (drums, back) in [(80, None), (35, Some(4.1))] {
        let (a, b) = distant_drop(180.0, drums);
        let play = |a: &TrackAnalysis| moves::across_tempos(a, &b, FOUR_MINUTES, &dj()).unwrap();
        let p = play(&a);
        let send = p.echo.unwrap().send.unwrap();
        if let Some(beats) = back { assert_eq!(send.start_ms, p.takeover_ms.unwrap() - (beats * 500.0) as i64); }
        // From `lead` blocks before the send opens.
        let sung = |lead: i64, blocks: usize| {
            let mut a = a.clone();
            let from = (p.out_start_ms + send.start_ms - 180_000) / Edge::LEVEL_MS - lead;
            a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + from as usize..][..blocks].fill(24);
            play(&a)
        };
        let long = sung(4, 12);
        assert_eq!((long.out_start_ms, long.in_start_ms, long.takeover_ms), (p.out_start_ms, p.in_start_ms, p.takeover_ms), "the same meeting");
        assert!(long.echo.is_none(), "a line cut at both ends: {long:?}");
        let ends = sung(4, 5).echo.unwrap().send.unwrap();
        assert!(ends.start_ms > send.start_ms && ends.end_ms == send.end_ms, "the end of a word: {ends:?}");
        let early = sung(8, 5);
        assert_eq!(early, p, "over before the send opens");
    }
}

#[test]
fn a_quiet_pickup_can_reach_the_last_strike_but_a_voice_cannot() {
    use crate::types::{Beat, Reverb, Window};
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![18; n], parts: vec![180; 4 * n], ..Edge::default() };
    tail.parts[..n].fill(22);
    let a = TrackAnalysis {
        stop_ms: 238_200, vocal_end_ms: 237_400, tail: Some(tail),
        outro_beats: (0..4).map(|i| Beat { at_ms: 237_000 + i * 400, sure: true, downbeat: i == 0 }).collect(),
        ..track(150.0)
    };
    let mut head = Edge { levels: vec![54; n], parts: vec![180; 4 * n], ..Edge::default() };
    head.parts[20] = 18;
    let mut b = TrackAnalysis {
        head: Some(head), vocal_start_ms: 9_000, vocal_end_ms: 180_000,
        intro_beats: vec![Beat { at_ms: 4_140, sure: true, downbeat: true }], ..track(120.0)
    };
    let mut wash = blank(TransitionKind::ReverbWash, 237_000, 4_120, 6_000, String::new());
    wash.in_delay_ms = 1_580;
    wash.reverb = Some(Reverb {
        send: Window { start_ms: 0, end_ms: 1_600 }, wet_db: 0.0, decay_s: 9.0, low_cut_hz: 250.0,
        freeze_ms: 0, phrase_db: None, landing_db: None, fill_break: false,
    });
    let play = |b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(&a, b, &dj()), b);
    let reply = play(&b).unwrap();
    assert_eq!(hits_at(&reply, 4_140), a.stop_ms);
    assert!(reply.out_start_ms + reply.out_fade_start_ms >= a.vocal_end_ms);
    assert!(reply.in_fade_end_ms < reply.in_delay_ms + 4_140);
    check_skip(&reply, &a, &b, a.duration_ms);
    b.head.as_mut().unwrap().parts[3 * n + 4] = 18;
    assert!(play(&b).is_none(), "a pickup missing from the lyrics");
}

fn last_kit() -> (TransitionPlan, TrackAnalysis, TrackAnalysis) {
    use crate::types::Beat;
    let n = Edge::LEVELS;
    let strike = |at_ms| Beat { at_ms, downbeat: true, sure: true };
    let mut tail = Edge { levels: vec![20; n], parts: vec![160; 4 * n], ..Edge::default() };
    tail.parts[..281].fill(22);
    tail.levels[286..].fill(64);
    let a = TrackAnalysis { outro_beats: vec![strike(236_000)], tail: Some(tail), ..track(120.0) };
    let mut head = Edge { levels: vec![22; n], parts: vec![160; 4 * n], ..Edge::default() };
    head.parts[..n].fill(22);
    let b = TrackAnalysis {
        vocal_start_ms: 20_000, vocal_end_ms: 180_000, intro_beats: vec![strike(4_000)], head: Some(head), ..track(120.0)
    };
    let mut m = blank(TransitionKind::ReverbWash, 235_000, 3_950, 5_000, String::new());
    m.in_delay_ms = 1_950;
    m.in_fade_end_ms = 2_000;
    m.high_pass = Some(Sweep { start_ms: 2_000, end_ms: 3_000, from_hz: 20.0, to_hz: 300.0 });
    m.bass_swap = Some(BassSwap { at_ms: 1_750, len_ms: 250, cut_hz: 180.0 });
    (m, a, b)
}

#[test]
fn bring_the_first_line_over_the_groove_before_two_quiet_bars() {
    let (mut old, mut a, mut b) = last_kit();
    a.outro_bars = bars(212_120., 2_000., 12, &|i| if (4..6).contains(&i) { held_back(i) } else { band(i) });
    b.silence_start_ms = 0;
    b.vocal_start_ms = 7_000;
    b.intro_end_ms = 8_000;
    b.intro_beats[0].at_ms = b.intro_end_ms;
    b.drop_ms = 18_000;
    let hit = (b.intro_end_ms / Edge::LEVEL_MS) as usize;
    let first = (b.vocal_start_ms / Edge::LEVEL_MS) as usize;
    let head = b.head.as_mut().unwrap();
    head.parts[..Edge::LEVELS].fill(160);
    head.parts[3 * Edge::LEVELS + first..].fill(22);
    old.in_start_ms = b.drop_ms;
    old.out_start_ms = 232_000;
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&old, &unmatched(a, b, &dj()), b);
    let m = play(&a, &b).expect("the old cue missed the entire first line");
    assert_eq!(hits_at(&m, b.intro_end_ms), a.outro_bars[4].start_ms);
    assert_eq!(m.in_start_ms, 0);
    assert!(m.in_fade_end_ms < b.vocal_start_ms);
    assert_eq!(swap_at(&m), b.intro_end_ms);
    check_skip(&m, &a, &b, a.duration_ms);
    a.vocal_end_ms = 221_000;
    assert!(play(&a, &b).is_none(), "keep the final line");
    a.vocal_end_ms = 0;
    b.head.as_mut().unwrap().parts[..hit].fill(22);
    assert!(play(&a, &b).is_none(), "two kits at different speeds");
    b.head.as_mut().unwrap().parts[..hit].fill(160);
    b.head.as_mut().unwrap().parts[3 * Edge::LEVELS..].fill(160);
    assert!(play(&a, &b).is_none(), "no voice to carry the break");
    b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + first..].fill(22);
    a.outro_bars[5] = BarProfile { start_ms: 222_120, ..band(5) };
    assert!(play(&a, &b).is_none(), "only a short dip");
}

#[test]
fn answer_the_sustained_last_note_instead_of_losing_the_refrain() {
    let (_, mut a, mut b) = last_kit();
    let n = Edge::LEVELS;
    a.outro_beats[0].at_ms = 230_000;
    a.exit_ms = 230_010;
    a.vocal_end_ms = 234_500;
    let tail = a.tail.as_mut().unwrap();
    tail.parts[250..n].fill(160);
    tail.parts[3 * n + 220..3 * n + 253].fill(20);
    tail.levels[255..].fill(50);
    b.intro_end_ms = 6_000;
    let mut old = blank(TransitionKind::BeatMatched, 216_000, 0, 20_000, String::new());
    old.out_unsung_from_ms = Some(218_000);
    let play = |m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis| moves::after_last_note(m, a, b, FOUR_MINUTES, &dj());
    let reply = play(&old, &a, &b).unwrap();
    let land = hits_at(&reply, b.intro_end_ms);
    assert!(reply.out_unsung_from_ms.is_none() && land > a.exit_ms);
    assert!(reply.out_start_ms + reply.out_fade_start_ms > a.exit_ms);
    assert_eq!(land, reply.out_start_ms + swap_at(&reply));
    check_skip(&reply, &a, &b, a.duration_ms);

    a.tail.as_mut().unwrap().parts[3 * n + 268..3 * n + 272].fill(28);
    let later = play(&old, &a, &b).unwrap();
    assert!(hits_at(&later, b.intro_end_ms) >= 235_100, "leave the quiet answer clear of the incoming band");
    let entry = swap_at(&later);
    let mid = later.in_eq.unwrap().mid.unwrap();
    assert!(mid.db < 0.0 && mid.window.start_ms < entry && mid.window.end_ms > entry);

    b.intro_bars = bars(100.0, 1_400.0, 9, &|i| if i < 8 { held_back(i) } else { band(i) });
    let drop = play(&old, &a, &b).unwrap();
    assert_eq!(drop.in_start_ms, b.intro_bars[2].start_ms);
    assert_eq!(drop.in_start_ms + swap_at(&drop), b.intro_bars[8].start_ms);
    assert!(drop.fader_ride.unwrap().db < 0.0);
    assert!(drop.reverb.is_none(), "a full drum track already carries the gap");
    let mut soft = b.clone();
    let head = soft.head.as_mut().unwrap();
    head.parts[..n].fill(160);
    head.parts[2 * n..3 * n].fill(34);
    let rise = play(&old, &a, &soft).unwrap();
    assert_eq!(hits_at(&rise, b.intro_bars[8].start_ms), hits_at(&drop, b.intro_bars[8].start_ms));
    assert!(rise.in_fade_end_ms < drop.in_fade_end_ms);
    let lift = rise.fader_ride.unwrap();
    assert!(lift.db > 0.0 && lift.window.end_ms < swap_at(&rise));
    let room = rise.reverb.unwrap();
    assert!(rise.out_start_ms + room.send.end_ms < 233_600, "don't echo the returning voice");

    // The riff swells over the last three blocks of the reply.
    let mut swell = soft.clone();
    let reply_end = (b.intro_bars[8].start_ms - 500) as usize / Edge::LEVEL_MS as usize;
    let end = 2 * n + reply_end;
    swell.head.as_mut().unwrap().parts[end - 3..end].fill(16);
    let ducked = play(&old, &a, &swell).unwrap();
    let ride = ducked.fader_ride.unwrap();
    assert!(ride.db < 0.0 && ride.approach.is_some());
    assert!(ride.window.start_ms < swap_at(&ducked) && ride.window.end_ms > swap_at(&ducked));
    assert_eq!(hits_at(&ducked, b.intro_bars[8].start_ms), hits_at(&rise, b.intro_bars[8].start_ms));
    soft.head.as_mut().unwrap().parts[3 * n..].fill(22);
    assert!(play(&old, &a, &soft).is_none_or(|m| m.reverb.is_none()), "the next singer would cover the reply");
    b.intro_bars.clear();
    let short = Room { max_len: 3_000, ..FOUR_MINUTES };
    assert!(moves::after_last_note(&old, &a, &b, short, &dj()).is_none());
    old.out_unsung_from_ms = None;
    assert!(play(&old, &a, &b).is_none(), "the original handoff keeps the refrain");
    b.vocal_start_ms = 3_500;
    b.head.as_mut().unwrap().parts[3 * n + 17..].fill(18);
    old.in_start_ms = 8_000;
    let lifted = play(&old, &a, &b).unwrap();
    assert!(lifted.in_start_ms + lifted.in_fade_end_ms < b.vocal_start_ms);
    assert!(hits_at(&lifted, b.vocal_start_ms) >= 235_100);
    a.tail.as_mut().unwrap().parts[258..265].fill(18);
    assert!(play(&old, &a, &b).is_none(), "the old kit keeps playing");
}

fn ringing_chord() -> (TrackAnalysis, TrackAnalysis) {
    let n = Edge::LEVELS;
    let (_, mut a, mut b) = last_kit();
    a.outro_beats[0].at_ms = 219_000;
    a.stop_ms = a.silence_end_ms;
    a.vocal_end_ms = 224_000;
    let tail = a.tail.as_mut().unwrap();
    tail.mids = vec![24; n];
    tail.levels.fill(22);
    tail.parts[200..].fill(160);
    tail.parts[3 * n + 195..3 * n + 220].fill(20);
    b.vocal_start_ms = 18_000;
    let head = b.head.as_mut().unwrap();
    head.levels[..90].fill(34);
    head.parts[..n].fill(160);
    head.parts[3 * n + 90..].fill(22);
    (a, b)
}

#[test]
fn release_a_ringing_chord_under_the_new_pickup() {
    let (mut a, mut b) = ringing_chord();
    let play = |a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings| plan(Some(a), Some(b), a.duration_ms, b.duration_ms, s);
    let m = play(&a, &b, &dj());
    assert_eq!(m.kind, TransitionKind::FilterRide);
    assert!(m.reverb.is_none() && m.low_pass.is_some());
    assert!(m.out_start_ms + m.in_fade_end_ms <= a.vocal_end_ms);
    assert!(m.out_start_ms + m.out_fade_end_ms >= a.vocal_end_ms);
    assert!(hits_at(&m, b.vocal_start_ms) > a.vocal_end_ms);
    assert!(m.fader_ride.is_some_and(|r| r.db > 0.0 && !r.outgoing));
    check_skip(&m, &a, &b, a.duration_ms);
    let short = play(&a, &b, &AutoMixSettings { max_transition_s: 6.0, ..dj() });
    assert!(short.duration_ms <= 6_000);
    assert!(play(&a, &b, &AutoMixSettings { filter_effects: false, ..dj() }).low_pass.is_none());
    b.head.as_mut().unwrap().levels.fill(16);
    assert!(play(&a, &b, &dj()).fader_ride.is_none(), "the pickup is already loud");
    let ring = |a: &TrackAnalysis| moves::after_ring(a, &b, unmatched(a, &b, &dj()).room, &dj());
    assert!(ring(&a).is_some());
    let n = Edge::LEVELS;
    for part in [ear::DRUMS, ear::BASS, ear::VOICE] {
        let sound = part * n + 230..part * n + 260;
        a.tail.as_mut().unwrap().parts[sound.clone()].fill(22);
        assert!(ring(&a).is_none(), "the ending still has part {part}");
        a.tail.as_mut().unwrap().parts[sound].fill(160);
    }
    a.outro_beats[0].at_ms = 230_000;
    assert!(ring(&a).is_none(), "the song still has a beat");
}

#[test]
fn a_ringing_chord_should_not_hand_off_to_a_rest_before_the_drop() {
    let (a, mut b) = ringing_chord();
    b.drop_ms = 12_000;
    let head = b.head.as_mut().unwrap();
    head.levels.fill(22);
    head.parts[..Edge::LEVELS].fill(22);
    let ring = |b: &TrackAnalysis| moves::after_ring(&a, b, unmatched(&a, b, &dj()).room, &dj());
    assert_eq!(ring(&b).unwrap().in_start_ms, b.silence_start_ms);
    // The first bar sounds full, but the next bars drop out.
    b.head.as_mut().unwrap().levels[21..56].fill(84);
    let q = ring(&b).unwrap();
    assert_eq!(q.in_start_ms, 10_000);
    assert_eq!(hits_at(&q, b.drop_ms), a.vocal_end_ms);
    b.vocal_start_ms = 9_000;
    assert_eq!(ring(&b).unwrap().in_start_ms, b.silence_start_ms, "keep a sung pickup before the drop");
    b.vocal_start_ms = 0;
    b.head.as_mut().unwrap().parts[3 * Edge::LEVELS..].fill(160);
    b.drop_ms = 24_000;
    assert_eq!(ring(&b).unwrap().in_start_ms, b.silence_start_ms, "keep the original cue for a distant drop");
}

#[test]
fn a_sung_pickup_opens_before_the_ringing_chord_lets_go() {
    let (a, mut b) = ringing_chord();
    b.vocal_start_ms = 390;
    b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 2..].fill(20);
    let m = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &dj());
    assert_eq!(m.kind, TransitionKind::FilterRide);
    assert_eq!(m.out_start_ms + m.in_delay_ms, a.vocal_end_ms - 500);
    assert!(m.out_start_ms + m.in_fade_end_ms <= hits_at(&m, b.vocal_start_ms));
    check_skip(&m, &a, &b, a.duration_ms);
}

fn sustained_note() -> (TrackAnalysis, TrackAnalysis) {
    let n = Edge::LEVELS;
    let (_, mut a, b) = last_kit();
    (a.mixramp_end_ms, a.exit_ms, a.vocal_end_ms) = (226_000, 236_000, 207_000);
    a.tail.as_mut().unwrap().parts[3 * n + 180..3 * n + 280].fill(22);
    (a, b)
}

#[test]
fn let_a_singer_answer_a_held_note_on_the_following_beat() {
    let n = Edge::LEVELS;
    let (mut a, mut b) = sustained_note();
    b.intro_bars = bars(0.0, 2_000.0, 8, &|_| BarProfile { pulse: 0.0, ..band(0) });
    b.vocal_start_ms = 550;
    b.head.as_mut().unwrap().parts[3 * n + 2..3 * n + 8].fill(20);
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::reverb_wash(&unmatched(a, b, &dj())).unwrap().plan;
    let answer = play(&a, &b);
    assert_eq!(hits_at(&answer, b.vocal_start_ms), a.exit_ms + 500);
    assert!(answer.out_start_ms + answer.out_fade_end_ms > a.exit_ms);
    assert!(answer.in_fade_end_ms <= a.exit_ms + 500 - answer.out_start_ms);
    check_skip(&answer, &a, &b, a.duration_ms);
    a.outro_beats[0].sure = false;
    assert!(hits_at(&play(&a, &b), b.vocal_start_ms) < a.exit_ms);
    a.outro_beats[0].sure = true;
    a.tail.as_mut().unwrap().parts[3 * n + 284..3 * n + 288].fill(22);
    assert!(hits_at(&play(&a, &b), b.vocal_start_ms) < a.exit_ms);
}

#[test]
fn let_a_sustained_note_meet_the_opening_swell_after_the_timed_lyrics_end() {
    let n = Edge::LEVELS;
    let (mut a, mut b) = sustained_note();
    let head = b.head.as_mut().unwrap();
    head.levels[..82].fill(52);
    head.levels[82..].fill(14);
    head.parts[..n].fill(160);
    b.vocal_start_ms = 35_000;
    let play = |a: &TrackAnalysis, b: &TrackAnalysis, max_len| {
        let settings = dj();
        let mut pair = unmatched(a, b, &settings);
        pair.room.max_len = max_len;
        moves::rise(&pair).unwrap().plan
    };
    let swell = play(&a, &b, 40_000);
    assert_eq!(hits_at(&swell, 16_400), a.exit_ms);
    assert!(swell.out_start_ms + swell.out_fade_end_ms > a.exit_ms);
    check_skip(&swell, &a, &b, a.duration_ms);
    let short = play(&a, &b, 12_000);
    assert!(short.duration_ms <= 12_000);
    b.head.as_mut().unwrap().parts[3 * n + 50..3 * n + 60].fill(20);
    assert_eq!(play(&a, &b, 40_000), short, "a voice in the opening");
    b.head.as_mut().unwrap().parts[3 * n..].fill(160);
    a.tail.as_mut().unwrap().parts[3 * n..].fill(160);
    assert_eq!(play(&a, &b, 40_000), short, "no held note");
}

#[test]
fn answer_the_last_real_drum_and_give_a_shout_one_beat() {
    let n = Edge::LEVELS;
    let (m, mut a, mut b) = last_kit();
    let reply = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&m, &unmatched(a, b, &dj()), b);
    let drum = reply(&a, &b).unwrap();
    assert_eq!(hits_at(&drum, 4_000), 236_000);
    check_skip(&drum, &a, &b, a.duration_ms);
    a.tail.as_mut().unwrap().parts[3 * n + 280..3 * n + 283].fill(22);
    assert_eq!(hits_at(&reply(&a, &b).unwrap(), 4_000), 236_000, "a kick alone fits under the last word");
    b.head.as_mut().unwrap().parts[2 * n..3 * n].fill(22);
    let after = reply(&a, &b).unwrap();
    assert_eq!(hits_at(&after, 4_000), 236_500);
    a.tail.as_mut().unwrap().parts[285..290].fill(22);
    assert!(reply(&a, &b).is_none(), "the kit comes back");
}

#[test]
fn keep_the_short_vocal_call_attached_to_the_drop() {
    let n = Edge::LEVELS;
    let (mut m, mut a, mut b) = last_kit();
    a.outro_beats.clear();
    (b.drop_ms, b.vocal_start_ms) = (4_000, 3_100);
    b.head.as_mut().unwrap().parts[3 * n + 15..3 * n + 20].fill(22);
    m.out_fade_start_ms = 2_000;
    m.out_fade_end_ms = 3_000;
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&m, &unmatched(a, b, &dj()), b);
    let before = play(&a, &b).expect("carry the call over the instrumental");
    assert_eq!(hits_at(&before, b.drop_ms), hits_at(&m, b.drop_ms));
    assert!(before.in_start_ms + before.in_fade_end_ms - before.in_delay_ms <= b.vocal_start_ms);
    check_skip(&before, &a, &b, a.duration_ms);

    a.tail.as_mut().unwrap().parts[3 * n + 280..3 * n + 285].fill(22);
    let after = play(&a, &b).expect("let the last singer finish before the call");
    assert!(hits_at(&after, b.vocal_start_ms) >= hits_at(&m, b.drop_ms));
    assert_eq!(hits_at(&after, b.drop_ms) - hits_at(&m, b.drop_ms), 1_000);
    check_skip(&after, &a, &b, a.duration_ms);

    b.head.as_mut().unwrap().parts[n + 14..n + 19].fill(22);
    assert!(play(&a, &b).is_none(), "two bass lines would overlap");
    b.head.as_mut().unwrap().parts[n + 14..n + 19].fill(160);
    b.head.as_mut().unwrap().parts[3 * n..].fill(160);
    assert!(play(&a, &b).is_none(), "no measured call at the cue");
}

#[test]
fn a_light_drum_fill_can_introduce_a_call_under_a_held_note() {
    let n = Edge::LEVELS;
    let (mut m, mut a, mut b) = last_kit();
    a.bpm = 80.0;
    a.tail.as_mut().unwrap().parts[3 * n + 280..3 * n + 288].fill(22);
    (b.drop_ms, b.vocal_start_ms) = (6_000, 5_000);
    b.intro_beats[0].at_ms = b.drop_ms;
    b.head.as_mut().unwrap().parts[3 * n + 25..3 * n + 30].fill(22);
    m.in_start_ms = 5_950;
    let reply = |b: &TrackAnalysis| moves::answer_ending(&m, &unmatched(&a, b, &dj()), b);
    let fill = reply(&b).unwrap();
    assert_eq!(hits_at(&fill, b.drop_ms), 239_000);
    assert!(fill.in_fade_end_ms < b.vocal_start_ms - fill.in_start_ms);
    check_skip(&fill, &a, &b, a.duration_ms);
    b.head.as_mut().unwrap().parts[n + 15..n + 25].fill(22);
    assert!(reply(&b).is_none(), "two bass lines would overlap");
}

#[test]
fn the_last_two_instrumental_bars_can_land_the_drop_on_the_guitar_hit() {
    use crate::types::Beat;
    let (mut m, a, mut b) = last_kit();
    m.out_start_ms -= 1_000;
    m.in_start_ms = 0;
    b.drop_ms = 12_000;
    b.intro_end_ms = b.drop_ms;
    b.intro_beats = [8_000, 12_000].map(|at_ms| Beat { at_ms, downbeat: true, sure: true }).to_vec();
    let reply = |b: &TrackAnalysis| moves::answer_ending(&m, &unmatched(&a, b, &dj()), b);
    let riff = reply(&b).unwrap();
    assert_eq!((riff.in_start_ms, hits_at(&riff, b.drop_ms)), (8_000, 236_000));
    check_skip(&riff, &a, &b, a.duration_ms);
    b.vocal_start_ms = 6_000;
    assert!(reply(&b).is_none(), "do not skip the opening line");
}

#[test]
fn let_a_slower_groove_answer_the_last_measured_fill() {
    use crate::types::{Beat, Reverb, Window};
    let n = Edge::LEVELS;
    let hit = |at_ms| Beat { at_ms, downbeat: true, sure: true };
    let mut tail = Edge { levels: vec![20; n], parts: vec![150; 4 * n], ..Edge::default() };
    tail.parts[..n].fill(22);
    let mut a = TrackAnalysis {
        exit_ms: 236_000, outro_beats: vec![hit(234_400), hit(236_012)], tail: Some(tail), ..track(150.0)
    };
    let mut head = Edge { levels: vec![52; n], parts: vec![150; 4 * n], ..Edge::default() };
    head.parts[20] = 18;
    let mut b = TrackAnalysis {
        intro_beats: vec![hit(4_080)], vocal_start_ms: 19_000, vocal_end_ms: 180_000, head: Some(head), ..track(116.0)
    };
    let mut m = blank(TransitionKind::ReverbWash, 232_800, 4_060, 7_100, String::new());
    m.in_delay_ms = 1_580;
    m.in_fade_end_ms = 1_600;
    m.reverb = Some(Reverb {
        send: Window { start_ms: 400, end_ms: 1_600 }, decay_s: 2.4, wet_db: -2.0, low_cut_hz: 350.0,
        freeze_ms: 2_070, fill_break: false, phrase_db: None, landing_db: None,
    });
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&m, &unmatched(a, b, &dj()), b);
    let fill = play(&a, &b).unwrap();
    assert_eq!(hits_at(&fill, 4_080), 236_012);
    assert_eq!(fill.in_start_ms, b.silence_start_ms);
    assert_eq!(fill.reverb.unwrap().freeze_ms, 0);
    check_skip(&fill, &a, &b, a.duration_ms);
    // Four real bars of the new kit can arrive on the final
    // downbeat. The old song slows down during the pickup.
    let mut drums = TrackAnalysis { intro_bpm: 125.0, bpm: 125.0, ..b.clone() };
    drums.head.as_mut().unwrap().parts[20..60].fill(22);
    drums.intro_beats.push(hit(11_760));
    let ride = play(&a, &drums).unwrap();
    let at = swap_at(&ride) as f64;
    assert!(ride.in_delay_ms > 0 && ride.out_glide.is_some());
    assert!((ride.out_start_ms as f64 + ride.out_heard_ms(at) - 236_012.0).abs() <= 1.0);
    assert!((ride.in_start_ms as f64 + ride.in_song_ms(at) - 11_760.0).abs() <= 1.0);
    assert!(ride.tempo_ramp_ms > 0 && ride.held_back.unwrap().at_ms > ride.in_delay_ms);
    check_skip(&ride, &a, &drums, a.duration_ms);
    for settings in [
        AutoMixSettings { keep_pitch: false, ..dj() },
        AutoMixSettings { bass_swap: false, ..dj() },
        AutoMixSettings { max_tempo_change_pct: 4.0, ..dj() },
    ] {
        let plain = moves::answer_ending(&m, &unmatched(&a, &drums, &settings), &drums).unwrap();
        assert!(plain.out_glide.is_none());
        assert_eq!(hits_at(&plain, 4_080), 236_012);
    }
    drums.intro_grid_to_ms = 9_000;
    assert!(play(&a, &drums).unwrap().out_glide.is_none(), "the recording drifts before the fourth bar");
    drums.intro_grid_to_ms = 0;
    drums.intro_beats[1].sure = false;
    assert!(play(&a, &drums).unwrap().out_glide.is_none());

    a.outro_beats[1].sure = false;
    assert!(play(&a, &b).is_none());
    a.outro_beats[1].sure = true;
    b.head.as_mut().unwrap().parts[..20].fill(16);
    assert!(play(&a, &b).is_none(), "two tempos in the pickup");
}

#[test]
fn only_a_running_drum_fill_carries_the_first_spoken_word() {
    use crate::types::{Beat, Reverb};
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![18; n], parts: vec![180; 4 * n], ..Edge::default() };
    tail.parts[..2 * n].fill(28);
    let mut a = TrackAnalysis { stop_ms: 237_600, vocal_end_ms: 231_000, tail: Some(tail), ..track(150.0) };
    let mut head = Edge { levels: vec![18; n], parts: vec![180; 4 * n], ..Edge::default() };
    head.parts[3 * n + 9..].fill(24);
    let b = TrackAnalysis {
        head: Some(head), vocal_start_ms: 1_800, vocal_end_ms: 140_000,
        intro_beats: vec![Beat { at_ms: 110, sure: true, downbeat: true }], ..track(100.0)
    };
    let mut m = blank(TransitionKind::ReverbWash, 234_000, 100, 7_000, String::new());
    m.out_fade_start_ms = 1_400;
    m.out_fade_end_ms = 1_700;
    m.in_fade_end_ms = 1_200;
    m.bass_swap = Some(BassSwap { at_ms: 1_500, len_ms: 100, cut_hz: BASS_CUT_HZ });
    m.reverb = Some(Reverb {
        send: crate::types::Window { start_ms: 0, end_ms: 1_700 }, decay_s: 9.0, wet_db: 0.0, low_cut_hz: 250.0,
        freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
    });
    let play = |a: &TrackAnalysis| moves::answer_ending(&m, &unmatched(a, &b, &dj()), &b);
    let fill = play(&a).unwrap();
    assert_eq!(hits_at(&fill, b.vocal_start_ms), fill.out_start_ms + fill.in_fade_end_ms);
    assert!(fill.out_fade_end_ms > fill.in_fade_end_ms + 600);
    assert!(fill.reverb.unwrap().decay_s < 3.0 && fill.fader_ride.unwrap().db < 0.0);
    check_skip(&fill, &a, &b, a.duration_ms);
    let mut later = m.clone();
    later.out_fade_end_ms += 1_000;
    let riff = TrackAnalysis { vocal_start_ms: 2_800, ..b.clone() };
    assert!(moves::answer_ending(&later, &unmatched(&a, &riff, &dj()), &riff).is_none(), "a riff longer than a bar");
    a.tail.as_mut().unwrap().parts[n..2 * n].fill(180);
    assert!(play(&a).is_none(), "a lone crash has no groove beneath it");
}

#[test]
fn a_spoken_pickup_already_cued_mid_line_can_wait_for_the_drop() {
    use crate::types::{Beat, VocalSpan};
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![28; n], parts: vec![180; 4 * n], ..Edge::default() };
    tail.parts[3 * n + 254..3 * n + 263].fill(28);
    let line = VocalSpan { start_ms: 220_000, end_ms: 234_000 };
    let a = TrackAnalysis { exit_ms: 224_000, vocal_end_ms: line.end_ms, vocals: vec![line], tail: Some(tail), ..track(86.0) };
    let mut head = Edge { levels: vec![18; n], parts: vec![180; 4 * n], ..Edge::default() };
    head.parts[3 * n..3 * n + 38].fill(26);
    head.parts[3 * n + 44..].fill(22);
    let mut b = TrackAnalysis {
        head: Some(head), vocal_start_ms: 220, vocal_end_ms: 120_000, drop_ms: 8_000,
        vocals: vec![VocalSpan { start_ms: 220, end_ms: 21_000 }],
        intro_beats: vec![Beat { at_ms: 8_000, sure: true, downbeat: true }], ..track(120.0)
    };
    let mut m = blank(TransitionKind::ReverbWash, 228_000, 4_000, 12_000, String::new());
    m.out_fade_start_ms = 4_000;
    let play = |b: &TrackAnalysis| moves::answer_ending(&m, &unmatched(&a, b, &dj()), b);
    let answer = play(&b).unwrap();
    assert_eq!(hits_at(&answer, b.drop_ms), a.vocal_end_ms - 250);
    assert_eq!(answer.in_start_ms + answer.in_fade_end_ms - answer.in_delay_ms, b.drop_ms);
    check_skip(&answer, &a, &b, a.duration_ms);
    b.head.as_mut().unwrap().parts[3 * n + 40] = 18;
    assert!(play(&b).is_none(), "a sung drop would skip straight into a word");
}

#[test]
fn the_last_bar_can_carry_an_opening_chant_if_the_beats_hold() {
    use crate::types::{Beat, HeldBack, Part};
    let n = Edge::LEVELS;
    let mut tail = Edge { parts: vec![180; 4 * n], ..Edge::default() };
    tail.parts[..n].fill(22);
    let a = TrackAnalysis {
        vocal_end_ms: 233_200, tail: Some(tail),
        outro_beats: (0..20).map(|i| Beat { at_ms: 226_000 + i * 500, downbeat: i % 4 == 0, sure: true }).collect(),
        ..track(120.0)
    };
    let mut head = Edge { parts: vec![180; 4 * n], ..Edge::default() };
    head.parts[..n].fill(22);
    head.parts[3 * n + 5..].fill(20);
    let mut b = TrackAnalysis {
        head: Some(head), vocal_start_ms: 1_010, vocal_end_ms: 170_000,
        intro_beats: (0..20).map(|i| Beat { at_ms: 140 + i * 490, downbeat: i % 4 == 0, sure: true }).collect(),
        ..track(60_000.0 / 490.0)
    };
    let mut mix = blank(TransitionKind::BeatMatched, 223_000, 140, 16_000, String::new());
    mix.held_back = Some(HeldBack { part: Part::Voice, from_ms: 200, at_ms: 6_000, db: -60.0 });
    mix.tempo_ratio = 0.98;
    let play = |b: &TrackAnalysis| moves::trade_bar(&mix, &unmatched(&a, b, &dj()), b);
    let p = play(&b).unwrap();
    assert!(p.held_back.is_none() && p.out_unsung_from_ms.is_none());
    for (i, beat) in b.intro_beats[..4].iter().enumerate() {
        let at = p.out_start_ms + p.wall_of_in_song(beat.at_ms as f64).round() as i64;
        assert_eq!(at, 234_000 + i as i64 * 500);
    }
    check_skip(&p, &a, &b, a.duration_ms);
    b.intro_beats[1].at_ms += 45;
    assert!(play(&b).is_none(), "a late clap would double the beat");
}

#[test]
fn the_first_kick_answers_the_last_accent_before_a_quiet_coda() {
    use crate::types::{Beat, VocalSpan};
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![18; n], parts: vec![180; 4 * n], ..Edge::default() };
    tail.parts[..260].fill(22);
    tail.levels[260..].fill(40);
    let mut a = TrackAnalysis {
        exit_ms: 232_000, stop_ms: 238_200, vocal_end_ms: 235_000, tail: Some(tail),
        outro_beats: vec![Beat { at_ms: 232_500, sure: true, downbeat: false }], ..track(120.0)
    };
    let mut head = Edge { levels: vec![30; n], parts: vec![180; 4 * n], ..Edge::default() };
    head.parts[31..n].fill(24);
    let mut b = TrackAnalysis {
        head: Some(head), vocal_start_ms: 14_000, vocal_end_ms: 180_000, drop_ms: 6_100,
        intro_beats: vec![Beat { at_ms: 6_100, sure: true, downbeat: true }], ..track(96.0)
    };
    let mut wash = blank(TransitionKind::ReverbWash, 229_000, 100, 9_000, String::new());
    wash.in_fade_end_ms = 4_500;
    wash.out_fade_start_ms = 6_000;
    wash.high_pass = Some(Sweep { start_ms: 6_000, end_ms: 9_000, from_hz: 20.0, to_hz: 300.0 });
    wash.bass_swap = Some(BassSwap { at_ms: 5_875, len_ms: 125, cut_hz: 180.0 });
    let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, b, &dj()), b);
    let joined = play(&a, &b).unwrap();
    assert_eq!(hits_at(&joined, b.drop_ms), 232_500);
    assert_eq!(joined.in_start_ms, wash.in_start_ms);
    assert_eq!(joined.bass_swap, wash.bass_swap);
    check_skip(&joined, &a, &b, a.duration_ms);
    assert!(joined.fader_ride.is_none());
    a.tail.as_mut().unwrap().parts[3 * n + 250..3 * n + 260].fill(22);
    b.head.as_mut().unwrap().parts[2 * n..3 * n].fill(24);
    let ride = play(&a, &b).unwrap().fader_ride.unwrap();
    assert!(ride.db < 0.0 && !ride.outgoing);
    assert_eq!(ride.window.end_ms, wash.out_fade_start_ms);
    a.vocals.push(VocalSpan { start_ms: 231_000, end_ms: 235_000 });
    assert!(play(&a, &b).is_none());
    a.vocals.clear();
    a.tail.as_mut().unwrap().parts[3 * n + 275] = 18;
    assert!(play(&a, &b).is_none(), "a voice returns after the break");
    a.tail.as_mut().unwrap().parts[3 * n + 275] = 180;
    b.head.as_mut().unwrap().parts[..24].fill(18);
    assert!(play(&a, &b).is_none(), "the two drummers would overlap");
}

#[test]
fn a_drum_reply_needs_every_shared_attack_and_no_competing_band() {
    use crate::types::Beat;
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![18; n], parts: vec![180; 4 * n], ..Edge::default() };
    tail.levels[275..].fill(70);
    tail.parts[..n].fill(26);
    let a = TrackAnalysis {
        exit_ms: 230_000, tail: Some(tail),
        outro_beats: (0..=6).map(|i| Beat { at_ms: 227_000 + i * 500, sure: true, downbeat: i % 4 == 0 }).collect(),
        ..track(120.0)
    };
    let mut head = Edge { levels: vec![24; n], parts: vec![180; 4 * n], ..Edge::default() };
    head.parts[..n].fill(24);
    let mut b = TrackAnalysis {
        head: Some(head), vocal_start_ms: 10_000, vocal_end_ms: 170_000,
        intro_beats: (0..=4).map(|i| Beat { at_ms: 300 + i * 750, sure: true, downbeat: i % 4 == 0 }).collect(),
        ..track(80.0)
    };
    let mut wash = blank(TransitionKind::ReverbWash, a.exit_ms, 280, 6_000, String::new());
    wash.in_delay_ms = 1_230;
    wash.high_pass = Some(Sweep { start_ms: 2_000, end_ms: 6_000, from_hz: 20.0, to_hz: 300.0 });
    let play = |b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(&a, b, &dj()), b);
    let reply = play(&b).unwrap();
    for i in 0..=2 {
        assert_eq!(hits_at(&reply, b.intro_beats[2 * i].at_ms), a.outro_beats[3 * i].at_ms);
    }
    check_skip(&reply, &a, &b, a.duration_ms);
    b.intro_beats[2].sure = false;
    assert!(play(&b).is_none());
    b.intro_beats[2].sure = true;
    b.head.as_mut().unwrap().parts[2 * n..3 * n].fill(22);
    assert!(play(&b).is_none());
}

#[test]
fn the_first_answer_follows_the_shout_before_its_drum_tail_fades() {
    use crate::types::Beat;
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![20; n], parts: vec![180; 4 * n], ..Edge::default() };
    tail.levels[285..].fill(65);
    tail.parts[3 * n + 275] = 18;
    let mut a = TrackAnalysis {
        vocal_end_ms: 235_300, tail: Some(tail),
        outro_beats: vec![Beat { at_ms: 235_000, sure: true, downbeat: true }], ..track(120.0)
    };
    let mut head = Edge { levels: vec![22; n], parts: vec![180; 4 * n], ..Edge::default() };
    head.parts[3 * n + 5..3 * n + 8].fill(20);
    let b = TrackAnalysis {
        head: Some(head), vocal_start_ms: 7_000, vocal_end_ms: 190_000,
        intro_beats: vec![Beat { at_ms: 400, sure: true, downbeat: true }], ..track(100.0)
    };
    let mut wash = blank(TransitionKind::ReverbWash, 234_000, 380, 6_000, String::new());
    wash.in_delay_ms = 1_980;
    wash.high_pass = Some(Sweep { start_ms: 2_000, end_ms: 6_000, from_hz: 20.0, to_hz: 300.0 });
    let play = |a: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, &b, &dj()), &b);
    let reply = play(&a).unwrap();
    assert_eq!(hits_at(&reply, 400), 235_500);
    check_skip(&reply, &a, &b, a.duration_ms);
    a.tail.as_mut().unwrap().parts[3 * n + 280] = 18;
    assert!(play(&a).is_none(), "the singer comes back");
}

#[test]
fn the_pickup_over_a_fading_chorus_keeps_its_kick_on_the_downbeat() {
    use crate::types::Beat;
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![20; n], parts: vec![180; 4 * n], ..Edge::default() };
    tail.levels[n - 25..].fill(64);
    tail.parts[..n].fill(28);
    tail.parts[2 * n..3 * n].fill(24);
    let mut a = TrackAnalysis {
        exit_ms: 230_100, vocal_end_ms: 234_000, tail: Some(tail),
        outro_beats: vec![Beat { at_ms: 230_120, downbeat: true, sure: true }],
        ..track(120.0)
    };
    let mut head = Edge { levels: vec![20; n], parts: vec![180; 4 * n], ..Edge::default() };
    head.parts[50..n].fill(26);
    head.parts[2 * n..3 * n].fill(24);
    head.parts[3 * n + 43..].fill(24);
    let mut b = TrackAnalysis {
        vocal_start_ms: 8_620, vocal_end_ms: 200_000, head: Some(head),
        intro_beats: vec![Beat { at_ms: 10_120, downbeat: true, sure: true }],
        intro_bars: vec![BarProfile { start_ms: 10_120, ..band(0) }], ..track(120.0)
    };
    let mix = |a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings| {
        moves::over_fade(&unmatched(a, b, s), b, &ear::Ear::of(a, b).unwrap())
    };
    let s = dj();
    let p = mix(&a, &b, &s).unwrap();
    let swap = p.bass_swap.unwrap();
    assert_eq!(hits_at(&p, 10_120), 230_120);
    assert_eq!(p.out_start_ms + swap.at_ms + swap.len_ms, 230_120);
    assert!(p.in_start_ms + p.in_fade_end_ms < b.vocal_start_ms);
    assert!(p.out_unsung_from_ms.is_none() && p.held_back.is_none());
    check_skip(&p, &a, &b, a.duration_ms);
    assert!(mix(&a, &b, &AutoMixSettings { bass_swap: false, ..s.clone() }).is_none());
    b.intro_beats[0].sure = false;
    assert!(mix(&a, &b, &s).is_none());
    b.intro_beats[0].sure = true;
    a.tail.as_mut().unwrap().parts[4 * n - 50] = 24;
    assert!(mix(&a, &b, &s).is_none(), "don't cover a returning lead");
}

#[test]
fn a_kick_and_vocal_enter_together_after_the_last_shout() {
    use crate::types::Beat;
    let n = Edge::LEVELS;
    let mut tail = Edge { parts: vec![180; 4 * n], ..Edge::default() };
    tail.parts[3 * n + 245..3 * n + 250].fill(24);
    let mut a = TrackAnalysis {
        exit_ms: 230_000, tail: Some(tail),
        outro_beats: vec![
            Beat { at_ms: 230_000, sure: true, downbeat: true },
            Beat { at_ms: 232_000, sure: true, downbeat: true },
            Beat { at_ms: 232_500, sure: true, downbeat: false },
        ], ..track(120.0)
    };
    let mut b = TrackAnalysis {
        vocal_start_ms: 100, vocal_end_ms: 210_000,
        intro_beats: vec![Beat { at_ms: 300, sure: true, downbeat: true }],
        intro_bars: vec![BarProfile { start_ms: 300, low_db: -1.0, pulse: 1.0, voice: 0.9, ..Default::default() }],
        head: Some(Edge { parts: vec![24; 4 * n], ..Edge::default() }), ..track(122.0)
    };
    let s = dj();
    let mut m = blank(TransitionKind::BeatMatched, 224_000, 200, 12_000, String::new());
    m.tempo_ratio = 120.0 / 122.0;
    m.in_fade_start_ms = 2_000;
    let answer = |a: &TrackAnalysis, b: &TrackAnalysis, m: &TransitionPlan| moves::answer_on_kick(m, &unmatched(a, b, &s), b);
    let playing = answer(&a, &b, &m).unwrap();
    assert_eq!(playing.in_start_ms, 0);
    assert!(hits_at(&playing, 300).abs_diff(232_000) < 10);
    assert_eq!(playing.tempo_ratio, m.tempo_ratio);
    assert!(playing.in_fade_end_ms <= playing.in_delay_ms + 300);
    check_skip(&playing, &a, &b, a.duration_ms);
    a.outro_beats.truncate(1);
    let ringing = answer(&a, &b, &m).unwrap();
    assert_eq!(hits_at(&ringing, 300), 231_000);
    assert_eq!(ringing.tempo_ratio, 1.0);
    m.in_fade_start_ms = 0;
    assert!(answer(&a, &b, &m).is_none());
    m.in_fade_start_ms = 2_000;
    b.intro_bars[0].pulse = 0.0;
    assert!(answer(&a, &b, &m).is_none());
    b.intro_bars[0].pulse = 1.0;
    a.tail.as_mut().unwrap().parts[3 * n + 255] = 24;
    assert!(answer(&a, &b, &m).is_none(), "the singer comes back");
}

#[test]
fn the_opening_riff_answers_a_chord_only_when_the_next_line_is_buried() {
    use crate::types::Beat;
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![20; n], parts: vec![180; 4 * n], ..Edge::default() };
    tail.levels[275..].fill(72);
    tail.parts[..261].fill(24);
    tail.parts[2 * n..2 * n + 275].fill(20);
    let mut a = TrackAnalysis {
        exit_ms: 232_000, outro_beats: vec![Beat { at_ms: 232_000, sure: true, downbeat: true }],
        tail: Some(tail), ..track(120.0)
    };
    let mut head = Edge { levels: vec![24; n], parts: vec![180; 4 * n], ..Edge::default() };
    head.parts[2 * n..2 * n + 8].fill(30);
    head.parts[3 * n + 8..3 * n + 16].fill(34);
    let b = TrackAnalysis {
        vocal_start_ms: 1_600, vocal_end_ms: 120_000, head: Some(head),
        intro_beats: vec![Beat { at_ms: 200, sure: true, downbeat: true }], ..track(120.0)
    };
    let s = dj();
    let mut m = blank(TransitionKind::BeatMatched, 220_000, 0, 16_000, String::new());
    (m.in_fade_end_ms, m.out_fade_start_ms) = (400, 12_000);
    let answer = |a: &TrackAnalysis, m: &TransitionPlan| moves::answer_chord(m, &unmatched(a, &b, &s), &b);
    let p = answer(&a, &m).unwrap();
    assert_eq!(hits_at(&p, 200), 232_500);
    assert!(p.out_start_ms + p.out_heard_until_ms() as i64 <= hits_at(&p, b.vocal_start_ms));
    check_skip(&p, &a, &b, a.duration_ms);
    m.out_gain_db = -12.0;
    assert!(answer(&a, &m).is_none(), "the faders already protect the voice");
    m.out_gain_db = 0.0;
    a.tail.as_mut().unwrap().parts[3 * n + 260..3 * n + 263].fill(24);
    assert_eq!(hits_at(&answer(&a, &m).unwrap(), 200), 233_000, "wait another beat for the chant");
    a.tail.as_mut().unwrap().parts[265] = 24;
    assert!(answer(&a, &m).is_none(), "the drummer returns");
}

#[test]
fn a_riff_answers_a_recorded_fade_on_its_first_stroke() {
    use crate::types::Beat;
    let mut a = profiled(track(100.0), |i| BarProfile {
        level_db: -4.0 * i.saturating_sub(27) as f32, ..band(i)
    });
    let mut levels = vec![18; Edge::LEVELS];
    for (i, db) in levels[Edge::LEVELS - 60..].iter_mut().enumerate() {
        *db += i as u8;
    }
    let mut parts = vec![180; 4 * Edge::LEVELS];
    parts[..Edge::LEVELS - 32].fill(28);
    parts[2 * Edge::LEVELS..3 * Edge::LEVELS].copy_from_slice(&levels);
    a.tail = Some(Edge { levels, parts, ..Edge::default() });
    a.exit_ms = 228_120;
    a.outro_beats = (0..16).map(|i| Beat { at_ms: 228_120 + i * 600, downbeat: i % 4 == 0, sure: true }).collect();
    let mut parts = vec![180; 4 * Edge::LEVELS];
    parts[36..Edge::LEVELS].fill(28);
    let mut levels = vec![18; Edge::LEVELS];
    levels[..36].fill(28);
    parts[2 * Edge::LEVELS..3 * Edge::LEVELS].copy_from_slice(&levels);
    let b = profiled(loose(TrackAnalysis {
        head: Some(Edge { parts, levels, ..Edge::default() }),
        intro_beats: vec![Beat { at_ms: 120, downbeat: true, sure: true }],
        intro_end_ms: 8_120, drop_ms: 8_120, ..track(120.0)
    }), |i| if i < 4 { BarProfile { level_db: -5.0, ..held_back(i) } } else { band(i) });
    let mix = |a: &TrackAnalysis| plan(Some(a), Some(&b), 240_000, 240_000, &dj_apart());
    let p = mix(&a);
    let stroke = hits_at(&p, 120);
    assert_eq!(stroke, a.exit_ms, "{p:?}");
    assert!(p.in_start_ms < 120 && p.out_start_ms + p.in_fade_end_ms <= stroke);
    assert!(p.out_start_ms + p.out_fade_start_ms >= stroke + 2_400);
    assert!(p.out_start_ms + p.out_fade_end_ms <= stroke + 6_000 && p.reverb.is_none());
    assert_eq!(p.tempo_ratio, 1.0);
    check_skip(&p, &a, &b, a.duration_ms);
    let short = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 4.0, ..dj_apart() });
    assert!(short.duration_ms <= 4_000);
    a.outro_bars.last_mut().unwrap().level_db = 0.0;
    assert_ne!(hits_at(&mix(&a), 120), stroke, "the band comes back");
}

#[test]
fn a_bare_cue_opens_before_the_attack_without_moving_it() {
    let a = profiled(track(95.0), band);
    let head = Some(Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() });
    let drop = 8_120;
    let b = profiled(TrackAnalysis { head, drop_ms: drop, intro_end_ms: drop, ..track(120.0) }, |i| if i < 4 { held_back(i) } else { band(i) });
    let s = AutoMixSettings { bass_swap: false, ..dj() };
    let p = moves::segues(&unmatched(&a, &b, &s)).into_iter().map(|m| m.plan).find(|p| (p.in_start_ms - drop).abs() < 60).unwrap();
    assert!(p.in_fade_start_ms < p.in_fade_end_ms && p.bass_swap.is_none(), "{p:?}");
    assert_eq!(hits_at(&p, drop), p.out_start_ms + p.in_fade_end_ms);
    assert!(on_downbeat(&a, hits_at(&p, drop) as f64));
}

#[test]
fn a_guitar_pickup_fills_the_dip_without_moving_either_downbeat() {
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![18; n], parts: vec![160; 4 * n], ..Edge::default() };
    tail.parts[2 * n..3 * n].fill(18);
    tail.levels[n - 55..].fill(32);
    tail.parts[3 * n - 55..3 * n].fill(32);
    let a = profiled(TrackAnalysis { tail: Some(tail), ..track(120.0) }, band);
    let mut head = Edge { levels: vec![18; n], parts: vec![160; 4 * n], ..Edge::default() };
    head.levels[100..].fill(26);
    head.parts[2 * n..2 * n + 100].fill(18);
    head.parts[2 * n + 100..3 * n].fill(30);
    head.parts[100..n].fill(28);
    let hit = 20_120;
    let mut b = profiled(TrackAnalysis { head: Some(head), intro_end_ms: hit, drop_ms: hit, ..track(120.0) },
        |i| if i < 10 { held_back(i) } else { band(i) });
    let mix = |b: &TrackAnalysis| {
        let ear = ear::Ear::of(&a, b).unwrap();
        clean_switch(&unmatched(&a, b, &dj()), Some(&ear), |x| {
            let p = x.plan;
            let lands = hits_at(p, hit);
            lands == 230_120 && lands == p.out_start_ms + p.out_fade_start_ms && p.in_start_ms >= hit - 2_000
        }).unwrap().plan
    };
    let opening = mix(&b);
    assert!(opening.in_fade_end_ms - opening.in_delay_ms >= 1_000, "{opening:?}");
    assert_eq!(hits_at(&opening, hit), 230_120);
    // The stems alone can suggest an audible pickup when the
    // measured stereo recording has very little left.
    b.head.as_mut().unwrap().levels[..100].fill(70);
    assert_eq!(mix(&b).in_start_ms, hit - DECLICK_MS as i64, "a quiet pickup cannot carry the fade");
}

#[test]
fn a_solo_pickup_belongs_with_the_first_drum_hit() {
    let a = profiled(track(95.0), band);
    let (word, hit) = (7_000, 8_120);
    let n = Edge::LEVELS;
    let mut head = Edge { levels: vec![26; n], bass_percent: vec![10; n], parts: vec![180; 4 * n], ..Edge::default() };
    head.parts[3 * n + 35..].fill(28);
    head.parts[41..n].fill(26);
    let mut b = profiled(TrackAnalysis {
        head: Some(head), vocal_start_ms: word, vocal_end_ms: 180_000, drop_ms: hit, intro_end_ms: hit, ..track(120.)
    }, |i| if i < 4 { held_back(i) } else { band(i) });
    let offers = |b: &TrackAnalysis| {
        let moves = moves::segues(&unmatched(&a, b, &dj()));
        let from = |t: i64| moves.iter().any(|m| (m.plan.in_start_ms - t).abs() <= 60);
        (from(word - Edge::LEVEL_MS), from(hit))
    };
    assert_eq!(offers(&b), (true, false), "don't drop the singer's pickup to enter on the kick");
    b.head.as_mut().unwrap().bass_percent[35] = 80;
    assert_eq!(offers(&b), (false, true), "a bass groove can already support the entrance");
    let head = b.head.as_mut().unwrap();
    head.bass_percent[35] = 10;
    head.parts[..41].fill(26);
    assert_eq!(offers(&b), (false, true), "don't lay a different beat across the old one");
}

#[test]
fn a_hit_in_the_middle_of_a_line_loses_to_the_same_hit_after_a_rest() {
    let a = profiled(track(95.), band);
    let n = Edge::LEVELS;
    let drop = 8_120;
    let head = Edge { levels: vec![22; n], parts: vec![32; 4 * n], ..Edge::default() };
    let mut b = profiled(TrackAnalysis {
        head: Some(head), vocal_start_ms: 3_000, vocal_end_ms: 165_000, drop_ms: drop, intro_end_ms: drop, ..track(120.)
    }, |i| if i < 4 { held_back(i) } else { band(i) });
    let hit = |b: &TrackAnalysis| moves::segues(&unmatched(&a, b, &dj())).into_iter()
        .filter(|m| (m.plan.in_start_ms - drop).abs() <= 60).map(|m| m.worth)
        .max_by(f64::total_cmp).expect("keep the hit available");
    let mid_line = hit(&b);
    b.head.as_mut().unwrap().parts[3 * n + 34..3 * n + 40].fill(180);
    assert!(hit(&b) > mid_line);
}

#[test]
fn a_quiet_voice_after_a_rest_can_answer_the_last_beat_without_a_drop() {
    let a = profiled(track(95.0), band);
    let n = Edge::LEVELS;
    let mut head = Edge { levels: vec![28; n], parts: vec![180; 4 * n], ..Edge::default() };
    head.levels[45..50].fill(86);
    head.levels[50..55].fill(52);
    head.parts[3 * n + 50..3 * n + 55].fill(52);
    let mut b = profiled(TrackAnalysis {
        head: Some(head), vocal_start_ms: 10_000, vocal_end_ms: 180_000, ..track(120.)
    }, held_back);
    let pickup = |b: &TrackAnalysis| moves::segues(&unmatched(&a, b, &dj())).into_iter()
        .find(|m| (m.plan.in_start_ms - 9_800).abs() <= 60).map(|m| m.plan);
    let p = pickup(&b).expect("a breath before an exposed first line");
    assert!(p.out_start_ms + p.in_fade_end_ms <= hits_at(&p, b.vocal_start_ms));
    b.head.as_mut().unwrap().levels[45..50].fill(28);
    assert!(pickup(&b).is_none(), "keep the accompaniment running into the word");
    let head = b.head.as_mut().unwrap();
    head.levels[45..50].fill(86);
    head.parts[2 * n + 50..2 * n + 55].fill(44);
    assert!(pickup(&b).is_none(), "a voice behind the band is not the attack");
}

#[test]
fn an_unaccompanied_first_word_answers_the_stop_between_beats() {
    let a = profiled(TrackAnalysis { stop_ms: 237_400, ..track(120.0) }, band);
    let mut head = Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    head.parts[3 * Edge::LEVELS..].fill(28);
    let mut b = profiled(TrackAnalysis { head: Some(head), vocal_start_ms: 100, vocal_end_ms: 180_000, ..track(90.0) }, band);
    let s = dj();
    let answers = |b: &TrackAnalysis| moves::segues(&unmatched(&a, b, &s));
    let choices = answers(&b);
    assert_eq!(choices.len(), 1);
    let p = &choices[0].plan;
    assert_eq!(hits_at(p, b.vocal_start_ms), a.stop_ms);
    assert_eq!(p.out_start_ms + p.in_fade_end_ms, a.stop_ms);
    assert!(p.in_fade_start_ms < p.in_fade_end_ms && p.reverb.is_some());
    // The quiet bar after the drum fill was measured 2 ms early.
    let mut fill = a.clone();
    let last = fill.outro_bars.last_mut().unwrap();
    last.start_ms = fill.stop_ms - 2;
    last.level_db = -22.0;
    assert_eq!(hits_at(&switched(&fill, &b), b.vocal_start_ms), fill.stop_ms);
    b.head.as_mut().unwrap().parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(24);
    assert!(!moves::starts_solo(&b), "a loud band already carries the entrance");
    assert!(answers(&b).len() > 1, "allow the other beats again");
}

fn quiet_first_line() -> TrackAnalysis {
    let mut head = Edge { levels: vec![20; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    head.levels[..9].fill(58);
    head.parts[3 * Edge::LEVELS..3 * Edge::LEVELS + 9].fill(58);
    profiled(TrackAnalysis { head: Some(head), vocal_start_ms: 100, vocal_end_ms: 150_000, ..track(95.) }, band)
}

#[test]
fn a_quiet_first_line_gets_the_room_and_gives_it_back_to_the_band() {
    let a = profiled(TrackAnalysis { stop_ms: 237_400, ..track(120.) }, band);
    let mut b = quiet_first_line();
    assert!(!moves::starts_solo(&b));
    b.vocals.push(crate::types::VocalSpan { start_ms: 100, end_ms: 1_800 });
    assert!(moves::starts_solo(&b));
    let p = switched(&a, &b);
    let Some(crate::types::Opening::Lead { window, .. }) = p.opening else { panic!("{p:?}") };
    assert_eq!(hits_at(&p, 100), a.stop_ms);
    assert_eq!(p.out_start_ms + window.end_ms, hits_at(&p, 1_800));
    assert!(p.out_fade_end_ms <= window.start_ms + 200, "clear the old drums");
    let gains = super::super::mixer::deck_gains(&p);
    assert!(gains(window.start_ms as f64 + 500.).1 > 2.0);
    assert_eq!(gains(window.end_ms as f64).1, 1.0, "no boost on the attack");
}

#[test]
fn a_solo_answer_waits_for_the_last_chord_of_a_quiet_riff() {
    let mut tail = Edge { levels: vec![20; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    tail.parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(24);
    tail.levels[251..].fill(46);
    tail.parts[2 * Edge::LEVELS + 251..3 * Edge::LEVELS].fill(50);
    let mut a = profiled(TrackAnalysis { tail: Some(tail), exit_ms: 230_120, ..track(120.) },
        |i| BarProfile { pulse: 0.25, ..band(i) });
    for bar in a.outro_bars.iter_mut().filter(|bar| bar.start_ms >= 230_120) { bar.level_db = -13.0; }
    let mut b = quiet_first_line();
    let head = b.head.as_mut().unwrap();
    head.levels[..9].fill(34);
    head.parts[3 * Edge::LEVELS..3 * Edge::LEVELS + 9].fill(34);
    assert!(moves::starts_solo(&b));
    let answer = switched(&a, &b);
    assert_eq!(hits_at(&answer, b.vocal_start_ms), a.exit_ms);
    assert!(answer.out_start_ms + answer.out_fade_end_ms > a.exit_ms);
}

#[test]
fn the_band_can_take_over_after_a_short_first_line_over_the_old_bass() {
    let tail = Edge { levels: vec![18; Edge::LEVELS], bass_percent: vec![85; Edge::LEVELS], ..Edge::default() };
    let mut a = profiled(TrackAnalysis { tail: Some(tail), ..track(120.) }, band);
    let mut b = quiet_first_line();
    b.vocals.push(crate::types::VocalSpan { start_ms: 100, end_ms: 1_800 });
    let pickup = |a: &TrackAnalysis| moves::segues(&unmatched(a, &b, &dj())).into_iter().map(|m| m.plan)
        .find(|p| p.in_start_ms == 100 && p.opening.is_some() && p.in_delay_ms < 500);
    let p = pickup(&a).expect("sing the first words over the bass");
    let swap = p.bass_swap.unwrap();
    assert_eq!(hits_at(&p, 1_800), p.out_start_ms + swap.at_ms + swap.len_ms);
    for low in [30, u8::MAX] {
        a.tail.as_mut().unwrap().bass_percent.fill(low);
        assert!(pickup(&a).is_none());
    }
    a.tail.as_mut().unwrap().bass_percent.fill(85);
    a.vocal_end_ms = a.duration_ms;
    assert!(pickup(&a).is_none(), "never over another singer");
}

#[test]
fn clearing_the_last_drum_for_a_quiet_word_leaves_a_short_tail() {
    let mut tail = Edge { levels: vec![20; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    // A final hit at 234.12 s is loud for one beat but leaves the rest of the bar free.
    tail.parts[..Edge::LEVELS - 28].fill(20);
    let a = profiled(TrackAnalysis { tail: Some(tail), ..track(120.) }, band);
    let mut b = quiet_first_line();
    b.vocals.push(crate::types::VocalSpan { start_ms: 100, end_ms: 1_800 });
    let p = moves::segues(&unmatched(&a, &b, &dj())).into_iter().map(|m| m.plan)
        .find(|m| m.opening.is_some() && hits_at(m, 100) == 234_120).expect("a quiet answer on the last hit");
    let word = hits_at(&p, b.vocal_start_ms) - p.out_start_ms;
    assert!(p.out_fade_end_ms <= word + 125);
    let r = p.reverb.expect("leave the room under the word");
    assert_eq!(r.send.end_ms, word);
    assert!(r.decay_s <= 4.0 && r.wet_db < 0.0);
}

#[test]
fn a_word_before_a_breath_can_open_over_the_last_two_fading_beats() {
    let tail = Edge { levels: vec![40; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    let mut a = profiled(TrackAnalysis { tail: Some(tail), stop_ms: 237_400, lufs: -12.0, ..track(120.) }, band);
    let mut b = quiet_first_line();
    b.silence_start_ms = 0;
    b.lufs = a.lufs;
    b.vocals.push(crate::types::VocalSpan { start_ms: 100, end_ms: 2_400 });
    let levels = &mut b.head.as_mut().unwrap().levels;
    levels[..5].copy_from_slice(&[39, 95, 144, 142, 57]);
    levels[5..35].fill(44);
    let p = switched(&a, &b);
    let Some(crate::types::Opening::Lead { window, from_db, .. }) = p.opening else { panic!("{p:?}") };
    assert_eq!(hits_at(&p, 0), a.stop_ms - 1_000);
    assert_eq!(p.in_delay_ms, window.start_ms);
    assert!(p.in_fade_end_ms <= window.start_ms + 20 && from_db <= 6.0);
    let gains = super::super::mixer::deck_gains(&p);
    assert!(gains(window.start_ms as f64 + 1_000.).1 > 1.5);
    assert_eq!(gains(window.end_ms as f64 + 100.).1, 1.0);
    a.tail.as_mut().unwrap().levels.fill(20);
    assert_eq!(hits_at(&switched(&a, &b), 0), a.stop_ms, "keep clear of a loud finish");
}

#[test]
fn the_new_hit_arrives_before_a_sustained_chord_dies_away() {
    let mut tail = Edge { levels: vec![18; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], bass_percent: vec![4; Edge::LEVELS], ..Edge::default() };
    tail.parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(24);
    tail.levels[281..].fill(180);
    let mut a = profiled(TrackAnalysis { tail: Some(tail), exit_ms: 236_120, ..track(120.0) }, band);
    let b = profiled(track(95.0), band);
    let s = dj();
    let chord = |a: &TrackAnalysis| moves::segues(&unmatched(a, &b, &s)).into_iter().map(|m| m.plan)
        .find(|p| p.reverb.is_some() && p.fader_ride.is_some_and(|r| r.db < 0.0));
    let p = chord(&a).expect("a full bar of sustained music");
    assert_eq!(hits_at(&p, b.beat_offset_ms as i64), a.exit_ms - 500);
    assert!(p.out_start_ms + p.out_fade_end_ms > a.exit_ms);
    a.tail.as_mut().unwrap().bass_percent[278] = 50;
    assert!(chord(&a).is_none(), "a bass pulse rules out holding the chord over the hit");
}

#[test]
fn a_new_beat_can_replace_the_backing_under_an_unaccompanied_last_bar() {
    let mut tail = Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    tail.parts[3 * Edge::LEVELS + 210..3 * Edge::LEVELS + 238].fill(26);
    let mut a = sung_bars(TrackAnalysis {
        vocal_start_ms: 20_000, vocal_end_ms: 227_600, outro_start_ms: 230_120, tail: Some(tail), ..track(120.0)
    });
    let mut head = Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    head.parts[..Edge::LEVELS].fill(24);
    head.parts[3 * Edge::LEVELS + 15..].fill(24);
    let mut b = profiled(TrackAnalysis { vocal_start_ms: 3_000, vocal_end_ms: 90_000, head: Some(head), ..track(120.0) }, band);
    let s = dj();
    let lay = |a: &TrackAnalysis, b: &TrackAnalysis| moves::last_bar(&unmatched(a, b, &s), b);
    let m = lay(&a, &b).expect("a full bar of clean drums");
    assert_eq!((m.out_start_ms, m.out_fade_end_ms), (226_120, 2_000));
    assert!(m.out_start_ms + m.out_fade_start_ms >= a.vocal_end_ms);
    assert!(hits_at(&m, b.vocal_start_ms) > m.out_start_ms + m.out_fade_end_ms);
    b.vocals.push(crate::types::VocalSpan { start_ms: 1_000, end_ms: 2_000 });
    assert!(lay(&a, &b).is_none(), "a timed pickup takes priority");
    b.vocals.clear();
    a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(26);
    assert!(lay(&a, &b).is_none(), "the old drummer is still playing");
}

#[test]
fn a_measured_syllable_can_outlast_the_lyrics_and_a_hook_can_precede_them() {
    use crate::types::Beat;
    let mut tail = Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    tail.parts[3 * Edge::LEVELS + 235..3 * Edge::LEVELS + 272].fill(28);
    let a = sung_bars(TrackAnalysis {
        vocal_start_ms: 20_000, vocal_end_ms: 233_900, exit_ms: 234_120,
        outro_beats: vec![Beat { at_ms: 234_120, downbeat: true, sure: true }],
        tail: Some(tail), ..track(120.0)
    });
    let mut head = Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    head.parts[3 * Edge::LEVELS + 20..].fill(26);
    let b = profiled(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 200_000, head: Some(head), ..track(90.0) }, band);
    let s = dj();
    let p = moves::segues(&unmatched(&a, &b, &s)).into_iter().map(|m| m.plan)
        .find(|m| hits_at(m, 4_100) == 234_620).expect("the next beat after the measured end at 234400");
    assert!(p.out_start_ms + p.out_fade_start_ms >= 234_400);
    assert!(p.in_fade_end_ms + p.out_start_ms < hits_at(&p, 4_100));
    check_skip(&p, &a, &b, 240_000);
}

#[test]
fn a_pickup_can_answer_a_last_line_before_a_late_ad_lib() {
    let mut tail = Edge { levels: vec![18; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    tail.levels[250..].fill(32);
    let voice = &mut tail.parts[3 * Edge::LEVELS..];
    voice[250..270].fill(28);
    voice[288..292].fill(32);
    let mut a = sung_bars(TrackAnalysis {
        vocal_start_ms: 10_000, vocal_end_ms: 234_000, exit_ms: 231_000, tail: Some(tail), ..track(120.)
    });
    let b = profiled(TrackAnalysis { vocal_start_ms: 1_800, vocal_end_ms: 210_000, ..track(95.) }, band);
    let answers = |a: &TrackAnalysis| moves::segues(&unmatched(a, &b, &dj())).into_iter().map(|m| m.plan)
        .any(|m| m.in_start_ms < b.vocal_start_ms && m.bass_swap.is_some_and(|s| m.out_start_ms + s.at_ms + s.len_ms == a.vocal_end_ms));
    assert!(answers(&a));
    a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + 270..].fill(28);
    assert!(!answers(&a), "no breath for the pickup");
}

#[test]
fn two_exposed_lines_can_meet_across_a_pause_in_the_intro() {
    let mut tail = Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    tail.parts[3 * Edge::LEVELS + 245..3 * Edge::LEVELS + 270].fill(28);
    let a = sung_bars(TrackAnalysis {
        vocal_start_ms: 10_000, vocal_end_ms: 234_000, exit_ms: 231_000, tail: Some(tail), ..track(120.0)
    });
    let mut head = Edge { levels: vec![26; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    head.levels[45..50].fill(108);
    head.parts[3 * Edge::LEVELS + 50..].fill(28);
    let mut b = profiled(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 200_000, head: Some(head), ..track(90.0) }, band);
    let s = dj();
    let answer = |b: &TrackAnalysis| moves::segues(&unmatched(&a, b, &s)).into_iter().map(|m| m.plan)
        .find(|m| hits_at(m, b.vocal_start_ms) == a.vocal_end_ms);
    let m = answer(&b).expect("the last line is finished and the new singer starts alone");
    assert!(m.in_fade_end_ms + m.out_start_ms < a.vocal_end_ms);
    assert!(m.out_fade_start_ms + m.out_start_ms >= a.vocal_end_ms);
    b.head.as_mut().unwrap().levels.fill(26);
    assert!(answer(&b).is_none(), "no cut through a continuing riff");
}

#[test]
fn a_repeated_call_at_the_end_of_the_grid_can_be_answered_but_a_verse_stays() {
    use crate::types::{Beat, VocalSpan};
    let mut mids = vec![40; Edge::LEVELS];
    for i in [210, 230] { mids[i..i + 5].fill(24); }
    let tail = Some(Edge { mids, bass_percent: vec![3; Edge::LEVELS], ..Edge::default() });
    let mut a = TrackAnalysis {
        exit_ms: 222_000, vocal_end_ms: 238_000, tail,
        outro_beats: vec![Beat { at_ms: 222_000, sure: true, downbeat: true }],
        vocals: vec![VocalSpan { start_ms: 221_600, end_ms: 238_000 }], ..track(120.0)
    };
    let mut parts = vec![180; 4 * Edge::LEVELS];
    parts[3 * Edge::LEVELS + 40..].fill(26);
    let b = TrackAnalysis {
        vocal_start_ms: 8_000, vocal_end_ms: 200_000, head: Some(Edge { parts, ..Edge::default() }), ..track(120.0)
    };
    let s = dj();
    let mut m = blank(TransitionKind::BeatMatched, 214_000, 0, 24_000, String::new());
    (m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (4_000, 22_000, 24_000);
    let answer = |a: &TrackAnalysis| moves::spoken_outro(&m, &unmatched(a, &b, &s), &b);
    let p = answer(&a).unwrap();
    assert_eq!(hits_at(&p, b.vocal_start_ms), p.out_start_ms + p.out_fade_start_ms);
    assert!(p.reverb.is_some() && p.out_fade_end_ms < 10_000);
    a.tail.as_mut().unwrap().mids[230..250].fill(55);
    assert!(answer(&a).is_none(), "a long lyric line alone is not a repeat");
}

/// The first verse of a song is played, even where its beat starts only after it: a DJ skips a line of it at most.
/// To know when each word is sung changes nothing about that.
#[test]
fn a_dj_plays_the_first_verse_of_a_song_whose_beat_starts_after_it() {
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 236_000, ..track(128.0) });
    let beat_at = (120.0 + 12.0 * 240_000.0 / 95.0f64).round() as i64;
    let mut b = profiled(TrackAnalysis { drop_ms: beat_at, vocal_start_ms: 2_000, vocal_end_ms: 200_000, ..track(95.0) }, |i| {
        if i < 12 { BarProfile { level_db: -12.0, low_db: -22.0, pulse: 0.2, voice: 1.0, ..band(i) } } else { BarProfile { voice: 1.0, ..band(i) } }
    });
    let level = |i: usize| if i < Edge::LEVELS && (i as i64) * Edge::LEVEL_MS < beat_at { 120 } else { 28 };
    b.head = Some(Edge { parts: (0..4 * Edge::LEVELS).map(level).collect(), ..Edge::default() });
    let starts = |b: &TrackAnalysis| {
        let p = plan(Some(&a), Some(b), 240_000, 240_000, &dj());
        assert!(p.in_start_ms <= 6_000, "{} at {}", p.reason, p.in_start_ms);
        p.in_start_ms
    };
    let unknown = starts(&b);
    b.vocals = (0..40).map(|i| crate::types::VocalSpan { start_ms: 2_000 + 5_000 * i, end_ms: 5_000 + 5_000 * i }).collect();
    assert_eq!(starts(&b), unknown);
}

/// A shorter longest mix holds for every move.
#[test]
fn a_dj_keeps_to_the_longest_mix_asked_for() {
    let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 225_000, ..track(128.0) };
    for seconds in 8..=18 {
        let s = AutoMixSettings { max_transition_s: seconds as f32, ..dj_apart() };
        let p = plan(Some(&a), Some(&track(170.0)), 240_000, 240_000, &s);
        assert!(p.duration_ms <= seconds * 1000, "{seconds} s: {p:?}");
    }
}

/// An outgoing song dying away, its last bar louder again: a melt works on music still playing, leaving before
/// the quiet bars, not over them with only that last bar to start from.
#[test]
fn a_melt_leaves_before_a_quiet_ending() {
    let tail = |i: usize| match i {
        26..=30 => BarProfile { level_db: -15.0, ..band(i) },
        31 => BarProfile { level_db: -10.0, ..band(i) },
        _ => band(i),
    };
    let a = TrackAnalysis { mixramp_end_ms: 0, ..profiled(track(128.0), tail) };
    let b = profiled(loose(TrackAnalysis { key: camelot(6, false), ..track(170.0) }), held_back);
    // After a glow, or it would glow.
    let s = AutoMixSettings { max_transition_s: 40.0, previous: Some(TransitionKind::ReverbWash), ..Default::default() };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
    assert_eq!(p.kind, TransitionKind::FilterRide, "{}", p.reason);
    let (from, to) = (p.out_start_ms as f64, (p.out_start_ms + p.out_fade_end_ms) as f64);
    let under: Vec<f32> = a.outro_bars.iter().filter(|b| (b.start_ms as f64) < to && b.start_ms as f64 + 1875.0 > from).map(|b| b.level_db).collect();
    assert!(under.iter().sum::<f32>() / under.len() as f32 >= -12.0, "over {under:?}: {}", p.reason);
}

/// The short blend across a tempo gap, after a melt: the next pair glows out instead, both songs crossing at equal power
/// over two beats around an outgoing downbeat after its last line, the reverb ringing on, what is heard of the song
/// within it.
#[test]
fn short_blend_glows_out_for_variety() {
    let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 225_000, ..track(128.0) };
    let s = AutoMixSettings { previous: Some(TransitionKind::FilterRide), ..Default::default() };
    let p = plan(Some(&a), Some(&track(170.0)), 240_000, 240_000, &s);
    assert!(p.kind == TransitionKind::ReverbWash && p.reason.contains("afterglow"), "{}", p.reason);
    let exit = p.out_start_ms + (p.out_fade_start_ms + p.out_fade_end_ms) / 2;
    assert!(on_downbeat(&a, exit as f64) && exit >= 225_000, "{p:?}");
    assert_eq!((p.in_fade_start_ms, p.in_fade_end_ms), (p.out_fade_start_ms, p.out_fade_end_ms), "one crossing");
    assert!(p.reverb.is_some() && p.out_start_ms as f64 + p.out_held_ms() <= 240_000.0, "{p:?}");
    check_skip(&p, &a, &track(170.0), 240_000);
}

/// Beats at 120 BPM from 120 ms, a bar on every fourth until beat `slip`, and `by` beats later after it.
fn slipping(slip: i64, by: i64, beats: std::ops::Range<i64>) -> Vec<crate::types::Beat> {
    beats.map(|k| crate::types::Beat { at_ms: 120 + 500 * k, downbeat: (k - if k < slip { 0 } else { by }).rem_euclid(4) == 0, sure: true }).collect()
}

/// A song that drops two beats after its first bars: bars are counted from where they start around each place, and
/// from the whole end's count where the stored starts are few or split.
#[test]
fn bars_are_counted_where_they_start_nearby() {
    let song = TrackAnalysis { intro_beats: slipping(20, 2, 0..100), ..track(120.0) };
    let bars = Bars::entering(&song, 500.0);
    let at = |k: i64| 120.0 + 500.0 * k as f64;
    assert_eq!((bars.from(at(0)), bars.before(at(5)), bars.near(at(3))), (at(0), at(4), at(4)));
    assert_eq!((bars.from(at(40)), bars.before(at(45)), bars.near(at(41))), (at(42), at(42), at(42)));
    assert_eq!((bars.back(at(46), 0), bars.back(at(46), 1), bars.back(at(46), 10)), (at(46), at(42), at(8)), "each bar back where it starts");
    let few = TrackAnalysis { intro_beats: slipping(0, 2, 40..47), ..track(120.0) };
    assert_eq!(Bars::entering(&few, 500.0).from(at(40)), at(40), "two starts do not move the count");
    let split = TrackAnalysis { intro_beats: (0..100).map(|k| crate::types::Beat { at_ms: 120 + 500 * k, downbeat: k % 2 == 0, sure: true }).collect(), ..track(120.0) };
    assert_eq!(Bars::entering(&split, 500.0).from(at(40)), at(40), "starts on every other beat do not choose");
    let between = TrackAnalysis { intro_beats: slipping(0, 2, 0..100).into_iter().map(|b| crate::types::Beat { at_ms: b.at_ms + 200, ..b }).collect(), ..track(120.0) };
    assert_eq!(Bars::entering(&between, 500.0).from(at(40)), at(40), "starts between the beats say nothing");
}

/// The music fills out two beats after a bar starts: the mix lands on the bar, not on the cue, once the bars there
/// are known.
#[test]
fn an_intro_ending_off_the_bar_lands_on_it() {
    let a = TrackAnalysis { outro_beats: slipping(0, 0, 320..477), ..track(120.0) };
    for beats in [-1, 0, 1, 2] {
        let b = TrackAnalysis { intro_beats: slipping(0, 0, 0..120), intro_end_ms: 120 + 500 * (32 + beats), ..track(120.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched(), "{beats}: {}", p.reason);
        let bar = p.wall_of_in_song((120 + 500 * 32 - p.in_start_ms) as f64);
        let k = (p.out_start_ms as f64 + p.out_song_ms(bar) - 120.0) / 2_000.0;
        assert!((k - k.round()).abs() < 0.02, "{beats} beats off: an incoming bar at {k:.2} outgoing bars, {}", p.reason);
    }
}

/// The bars of the two songs meet though the incoming one drops two beats before the mix lands, or the outgoing one
/// does before it leaves.
#[test]
fn a_dropped_beat_does_not_put_the_bars_apart() {
    let steady = |outro: bool| if outro { slipping(0, 0, 320..477) } else { slipping(0, 0, 0..120) };
    for (name, out, inc) in [("incoming", steady(true), slipping(20, 2, 0..120)), ("outgoing", slipping(400, 2, 320..477), steady(false))] {
        let a = TrackAnalysis { outro_beats: out, ..track(120.0) };
        let b = TrackAnalysis { intro_beats: inc, ..track(120.0) };
        for s in [dj(), AutoMixSettings::default()] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert!(p.kind.beat_matched(), "{name}: {}", p.reason);
            let end = p.duration_ms as f64;
            let starts = |beats: &[crate::types::Beat], wall: &dyn Fn(i64) -> f64| -> Vec<f64> {
                beats.iter().filter(|x| x.downbeat).map(|x| wall(x.at_ms)).filter(|t| (end - 10_000.0..=end + 100.0).contains(t)).collect()
            };
            let left = starts(&a.outro_beats, &|t| p.wall_of_out_song((t - p.out_start_ms) as f64));
            let came = starts(&b.intro_beats, &|t| p.wall_of_in_song((t - p.in_start_ms) as f64));
            // Over the last bars of the mix, where both are on the far side of the dropped beats.
            let both: Vec<f64> = came.into_iter().filter(|t| (left[0] - 30.0..=left[left.len() - 1] + 30.0).contains(t)).collect();
            // After a looped opening fewer are left.
            assert!(both.len() >= if p.in_loop.is_some() { 1 } else { 2 }, "{name}: bars on both sides, {left:?} {both:?}");
            assert!(both.iter().all(|t| left.iter().any(|x| (x - t).abs() <= 30.0)), "{name}: {left:?} against {both:?}, {}", p.reason);
        }
    }
}

#[test]
fn a_downbeat_just_before_the_file_plays_from_the_first_sample() {
    let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 225_000, ..track(128.0) };
    let b = TrackAnalysis { silence_start_ms: 0, intro_beat_offset_ms: 60_000.0 / 170.0 - 11.0, intro_downbeat_phase: 3, ..track(170.0) };
    let s = AutoMixSettings { previous: Some(TransitionKind::FilterRide), ..Default::default() };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
    assert_eq!(p.kind, TransitionKind::ReverbWash, "{}", p.reason);
    assert_eq!(p.in_start_ms, 0);
}

/// Two bands that both drive, too far apart in tempo to lock: neither style sets one drummer against the other for longer
/// than a hand-over takes, and the short blend does not melt one into the other.
#[test]
fn two_grooves_are_not_played_together() {
    let a = profiled(track(128.0), band);
    let b = profiled(loose(TrackAnalysis { key: camelot(6, false), ..track(170.0) }), band);
    for s in [dj_apart(), AutoMixSettings { max_transition_s: 8.0, ..dj_apart() }, AutoMixSettings::default()] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert!(!p.reason.contains("melt") && moves::grooves_together(&p, &a, &b) <= GROOVES_FREE_S, "{p:?}");
    }
}

#[test]
fn a_held_opening_releases_before_the_first_word() {
    let a = profiled(track(128.0), band);
    for first in [0, 2_000, 7_000, 12_000, 18_000] {
        let b = profiled(loose(TrackAnalysis {
            vocal_start_ms: first, vocal_end_ms: 225_000, ..track(170.0)
        }), band);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        if let Some(d) = p.held_back {
            assert!(p.in_start_ms as f64 + p.in_song_ms(d.at_ms as f64) <= first as f64, "first at {first}: {p:?}");
        }
    }
}

/// What counts as two grooves together: both songs in a bar with a beat, near each other in level. Not a beatless
/// side, not one far under the other, and nothing of a locked mix.
#[test]
fn grooves_together_are_two_beats_near_in_level() {
    let (a, b) = (profiled(track(128.0), band), profiled(track(170.0), band));
    // Both at full for ten seconds, then the outgoing one gone.
    let mut p = blank(TransitionKind::MixRampFade, a.outro_bars[8].start_ms, b.intro_bars[0].start_ms, 10_000, String::new());
    (p.in_fade_start_ms, p.in_fade_end_ms) = (0, 0);
    (p.out_fade_start_ms, p.out_fade_end_ms) = (10_000, 10_000);
    assert!((moves::grooves_together(&p, &a, &b) - 10.0).abs() <= 0.2, "{}", moves::grooves_together(&p, &a, &b));
    let beatless = profiled(track(170.0), |i| BarProfile { pulse: 0.2, ..band(i) });
    assert_eq!(moves::grooves_together(&p, &a, &beatless), 0.0);
    let under = profiled(track(170.0), |i| BarProfile { level_db: -12.0, ..band(i) });
    assert_eq!(moves::grooves_together(&p, &a, &under), 0.0);
    p.kind = TransitionKind::BeatMatched;
    assert_eq!(moves::grooves_together(&p, &a, &b), 0.0);
}

/// An ending played out under the next song is left on low: under a full band it is not heard as a second groove;
/// against an opening held back as far it is, and it is left out.
#[test]
fn an_ending_is_not_played_out_against_an_opening_as_quiet() {
    let a = profiled(track(128.0), band);
    let tail = |b: Option<&TrackAnalysis>| {
        let room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 40_000, slows: None, loose: false, line: None, over: None };
        let mut p = blank(TransitionKind::MixRampFade, 224_000, 120, 4_000, String::new());
        play_out(&mut p, &a, b, room, &dj());
        p.out_tail.is_some()
    };
    assert!(tail(None));
    assert!(tail(Some(&profiled(track(170.0), band))));
    assert!(!tail(Some(&profiled(track(170.0), held_back))));
}

/// A live recording's opening talk to the crowd (voice, no band, the voice stopping as the band comes in) is not
/// mixed over: the next song comes in where its band does, its singing taken from where it sings after that. An
/// opening sung over no band, singing on as the band comes in, is part of the song.
#[test]
fn a_spoken_opening_is_left_out() {
    let opening = |voice_after: f32| move |i: usize| match i {
        0..=4 => BarProfile { level_db: -10.0, low_db: -30.0, pulse: 0.6, voice: 0.5, ..Default::default() },
        5..=12 => BarProfile { voice: voice_after, ..band(i) },
        _ => BarProfile { voice: 0.8, ..band(i) },
    };
    let a = profiled(track(128.0), band);
    let b = |voice_after: f32| profiled(TrackAnalysis { vocal_start_ms: 300, vocal_end_ms: 200_000, ..track(128.0) }, opening(voice_after));
    let spoken = b(0.0);
    let (band_at, sung_at) = (spoken.intro_bars[5].start_ms, spoken.intro_bars[13].start_ms);
    let p = plan(Some(&a), Some(&spoken), 240_000, 240_000, &dj());
    assert!(p.in_start_ms >= band_at - 1, "in at {}, the band from {band_at}: {p:?}", p.in_start_ms);
    assert_eq!(at_start(&spoken).0.vocal_start_ms, sung_at);
    let sung = b(0.6);
    assert_eq!(at_start(&sung).0.silence_start_ms, sung.silence_start_ms, "a sung opening stays");
}

#[test]
fn a_quiet_synth_intro_reaches_the_kick_as_the_filters_open() {
    let edge = |db| Edge { levels: vec![db; Edge::LEVELS], ..Edge::default() };
    let a = TrackAnalysis { tail: Some(edge(20)), ..track(172.0) };
    let mut b = TrackAnalysis { head: Some(edge(22)), ..track(125.0) };
    b.head.as_mut().unwrap().levels[..37].fill(48);
    let s = AutoMixSettings { style: MixStyle::ShortBlend, max_transition_s: 12.0, ..Default::default() };
    let mix = |b: &TrackAnalysis| plan(Some(&a), Some(b), 240_000, 240_000, &s);
    let p = mix(&b);
    assert_eq!(p.kind, TransitionKind::FilterRide, "{}", p.reason);
    assert!(p.in_delay_ms == 0 && p.duration_ms <= 12_000);
    assert!((p.in_start_ms + p.in_fade_end_ms - 7400).abs() <= Edge::LEVEL_MS);
    assert_eq!(p.in_high_pass.unwrap().end_ms, p.in_fade_end_ms);
    // A voice can itself be the attack, just inside the measured block: the last song is heard up to it, not less
    // and less over the quiet intro.
    let sung = mix(&TrackAnalysis { vocal_start_ms: 7430, vocal_end_ms: 90_000, ..b });
    let word = sung.in_delay_ms + 7430 - sung.in_start_ms;
    assert!((sung.out_fade_end_ms - word).abs() <= Edge::LEVEL_MS && sung.out_fade_start_ms > word - 2000, "the word at {word}: {sung:?}");
}

/// A song that fades out on the record, singing on: the next one is up by the time it has sunk, whatever it sings.
/// Before, the last word was waited for far down in the fade.
#[test]
fn words_deep_in_a_fade_out_do_not_hold_up_the_next_song() {
    // Full until 225 s, then 2.5 dB a second down, a phrase in it louder now and then.
    let mut tail = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
    for (i, l) in tail.levels[225..].iter_mut().enumerate() {
        *l = 22 + i as u8 - if i % 20 > 14 { 7 } else { 0 };
    }
    let a = TrackAnalysis {
        tail: Some(tail), lufs: -11.0, silence_end_ms: 238_500, mixramp_end_ms: 234_000, vocal_start_ms: 10_000, vocal_end_ms: 237_000, ..track(120.0)
    };
    let b = TrackAnalysis { head: Some(Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() }), lufs: -11.0, ..track(90.0) };
    let sunk = bridge::sinks_at(&a, bridge::SUNK_DB).unwrap();
    assert!((229_000..=231_500).contains(&sunk), "{sunk}");
    for s in [dj(), AutoMixSettings::default()] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        let sag = bridge::sag(&p, &a, &b).unwrap();
        assert!(sag < 6.0, "{sag:.1} dB s under both songs: {p:?}");
    }
    // Down and staying there is a coda, not a fade, and a last chord is no fade either.
    let quiet = |from: usize, level: u8| {
        let mut tail = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
        tail.levels[from..].fill(level);
        TrackAnalysis { tail: Some(tail), ..a.clone() }
    };
    assert_eq!(bridge::sinks_at(&quiet(225, 60), bridge::SUNK_DB), None);
    assert_eq!(bridge::sinks_at(&quiet(288, 90), bridge::SUNK_DB), None);
}

/// An ending that dies away before the next song is up is left some bars sooner, where the song still plays.
#[test]
fn a_dying_ending_is_left_before_it_sinks() {
    let mut tail = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
    tail.levels[255..].fill(58);
    let a = TrackAnalysis { tail: Some(tail), lufs: -11.0, ..track(120.0) };
    let b = TrackAnalysis { head: Some(Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() }), lufs: -11.0, ..track(90.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    let sag = bridge::sag(&p, &a, &b).unwrap();
    assert!(sag < 4.0, "{sag:.1} dB s under both songs: {p:?}");
    // A DJ has the next one hit within a breath of it.
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    let died = 180_000 + 255 * Edge::LEVEL_MS;
    assert!(p.out_start_ms + p.in_delay_ms <= died + 1_500, "{p:?}");
}

#[test]
fn a_quiet_pickup_runs_under_the_last_line_without_moving_either_word() {
    let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
    let a = sung_bars(TrackAnalysis {
        vocal_start_ms: 20_000, vocal_end_ms: 233_900, stop_ms: 234_000,
        tail: Some(edge(30)), ..track(120.0)
    });
    let mut b = profiled(loose(TrackAnalysis {
        vocal_start_ms: 6200, vocal_end_ms: 230_000, head: Some(edge(42)), ..track(165.0)
    }), |i| if i < 4 { BarProfile { level_db: -18.0, ..band(i) } } else { band(i) });
    b.head.as_mut().unwrap().levels[..31].fill(72);
    {
        let s = AutoMixSettings::default();
        let mix = |b| plan(Some(&a), Some(b), 240_000, 240_000, &s);
        let p = mix(&b);
        let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
        assert!((234_200..=235_200).contains(&first), "first word at {first}: {p:?}");
        assert!(p.out_start_ms + p.out_fade_start_ms >= a.vocal_end_ms);
        assert_eq!(p.in_start_ms, b.silence_start_ms);
        assert!(p.duration_ms <= (s.max_transition_s * 1000.0) as i64);
        // A word in the pickup still gets the stage to itself.
        let early = mix(&TrackAnalysis { vocal_start_ms: 400, ..b.clone() });
        assert!(early.out_start_ms + early.in_delay_ms + 400 - early.in_start_ms >= a.vocal_end_ms);
    }
    // On a slow last word, pitch tracking can stop at the attack.
    // The soft pickup can overlap it, the next singer cannot.
    let held = sung_bars(TrackAnalysis {
        vocal_start_ms: 20_000, vocal_end_ms: 231_300, stop_ms: 234_000,
        tail: Some(edge(30)), ..track(66.0)
    });
    let p = plan(Some(&held), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
    assert!(p.out_start_ms + p.out_fade_start_ms >= held.stop_ms && first > held.stop_ms, "{p:?}");
}

/// An incoming song fading in from near silence: a handover starts that quiet head under the outgoing song, as far
/// ahead as it brings the song in, so its music is heard at the exit (or from the mix's start), nothing skipped.
#[test]
fn a_quiet_head_starts_under_the_outgoing_song() {
    // Singing soon after its head, the outgoing song almost to its exit, so no ride keeps the voices apart; its first
    // bar hits, so a quick handover does.
    let quiet = |t: TrackAnalysis| profiled(TrackAnalysis { silence_start_ms: 1_000, mixramp_start_ms: 4_000, vocal_start_ms: 1_200, vocal_end_ms: 200_000, ..t }, band);
    let lined = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 233_000, ..track(128.0) };
    let (sung, _) = sung_until(1.5);
    let s = dj_unmatched();
    type Made = fn(&Pair) -> Option<Move>;
    let handover = |a: &TrackAnalysis, b: &TrackAnalysis, made: Made| {
        let mut p = made(&unmatched(a, b, &s)).expect("the opening hits").plan;
        moves::pre_roll(&mut p, b);
        p
    };
    let cases: [(_, _, Made); 2] = [(lined, quiet(track(170.0)), moves::echo_out), (sung, quiet(track(95.0)), moves::filter_out)];
    for (a, b, made) in cases {
        let p = handover(&a, &b, made);
        let heard_at_exit = p.in_start_ms + (p.out_fade_start_ms - p.in_delay_ms);
        assert!(p.in_start_ms <= 1_000 && (p.in_delay_ms == 0 || heard_at_exit >= b.mixramp_start_ms), "{p:?}");
        assert!(p.in_fade_start_ms <= p.in_delay_ms && p.in_fade_end_ms > p.in_fade_start_ms, "{p:?}");
    }
    // A filter-out: the incoming song bursts in as the outgoing one starts thinning, which plays its last two
    // bars out under it, filtered away.
    let p = handover(&sung_until(1.5).0, &quiet(track(95.0)), moves::filter_out);
    let hp = p.high_pass.expect(&p.reason);
    let bar = 4.0 * 60_000.0 / 128.0;
    assert!(p.in_delay_ms == 0 && p.out_fade_start_ms == 0 && hp.start_ms == 0 && hp.end_ms == p.out_fade_end_ms && (p.out_fade_end_ms as f64 - 2.0 * bar).abs() <= 1.0, "{p:?}");
}

/// An incoming song whose first bars are all but silent (under the audible level against the song): a
/// handover brings it in where it is heard, those bars skipped like silence, not over them.
#[test]
fn moves_skip_an_inaudible_opening() {
    let opening = |i: usize| if i < 4 { BarProfile { level_db: -40.0, low_db: -70.0, pulse: 0.0, ..band(i) } } else { band(i) };
    let b = profiled(loose(TrackAnalysis { key: camelot(6, false), ..track(170.0) }), opening);
    let heard = b.intro_bars[4].start_ms;
    let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 225_000, ..track(128.0) };
    for previous in [None, Some(TransitionKind::FilterRide)] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { previous, ..dj_apart() });
        let up = p.in_start_ms + p.in_song_ms(p.in_fade_end_ms as f64).round() as i64;
        assert!((up - heard).abs() <= 1 && (0..=20).contains(&(up - p.in_start_ms)), "full gain at {up}, heard from {heard}: {p:?}");
    }
}

/// Confident keys a tritone apart: a beat-matched mix moves the incoming song a semitone into a key next to the
/// outgoing one's, so it is not cut short as a clash, and glides it back after; not without a pitch-keeping stretch,
/// and not for keys that already blend.
#[test]
fn clashing_keys_are_matched_by_a_key_shift() {
    let a = profiled(TrackAnalysis { key: camelot(0, false), key_confidence: 0.9, ..track(128.0) }, band);
    let b = profiled(TrackAnalysis { key: camelot(6, false), key_confidence: 0.9, ..track(128.0) }, band);
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched(), "{}", p.reason);
    let k = p.in_key.expect(&p.reason);
    let to = crate::automix::structure::transposed_key(b.key, k.semitones as i32);
    assert!(k.semitones.abs() == 1.0 && key_distance(a.key, to).is_some_and(|d| d <= 1), "{k:?}");
    assert!(k.ramp_ms > 0 && !p.reason.contains("keys far apart"), "{p:?}");
    let vari = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { keep_pitch: false, ..dj() });
    assert_eq!(vari.in_key, None, "{}", vari.reason);
    let near = profiled(TrackAnalysis { key: camelot(7, false), key_confidence: 0.9, ..track(128.0) }, band);
    assert_eq!(plan(Some(&a), Some(&near), 240_000, 240_000, &dj()).in_key, None);
}

/// Two bands tuned apart are brought together, on top of a change of key; not where one has no
/// tuning, nor by a hair, nor in a gentle mix.
#[test]
fn two_bands_tuned_apart_are_brought_together() {
    let tuned = |pitch: usize, tuning: f32| profiled(TrackAnalysis { key: camelot(pitch, false), key_confidence: 0.9, head: Some(Edge { tuning, ..Edge::default() }), tail: Some(Edge { tuning, ..Edge::default() }), ..track(128.0) }, band);
    let by = |a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings| plan(Some(a), Some(b), 240_000, 240_000, s).in_key.map(|k| (f64::from(k.semitones) * 100.0).round() as i32);
    assert_eq!(by(&tuned(0, 0.25), &tuned(0, -0.1), &dj()), Some(35));
    assert_eq!(by(&tuned(0, 0.4), &tuned(0, -0.4), &dj()), Some(80), "in one key, each by its own tuning");
    let keyed = by(&tuned(0, 0.01), &tuned(6, 0.01), &dj()).expect("a change of key");
    assert_eq!(by(&tuned(0, 0.31), &tuned(6, 0.01), &dj()), Some(keyed + 30));
    assert_eq!(by(&tuned(0, 0.3), &tuned(0, 0.0), &dj()), None, "no tuning to go by");
    assert_eq!(by(&tuned(0, 0.3), &tuned(0, 0.25), &dj()), None);
    assert_eq!(by(&tuned(0, 0.25), &tuned(0, -0.1), &AutoMixSettings::default()), None);
    assert_eq!(by(&tuned(0, 0.25), &tuned(0, -0.1), &AutoMixSettings { keep_pitch: false, ..dj() }), None);
}

/// Where the outgoing song sings almost to its exit and the next one almost from its start, no ride keeps the two
/// voices apart: the outgoing song echoes out instead, but only onto an opening that hits:
/// on a downbeat after the last line its lows go and its last beat rings on in band-limited repeats while it
/// falls, and the incoming music starts on that downbeat (its start delayed to it, nothing of it skipped), rising as
/// it falls, the repeats held down under its voice. Onto a soft opening the quick move is heard as a cut: it fades.
#[test]
fn quick_exits_only_onto_a_hit() {
    let beat: f64 = 60_000.0 / 128.0;
    let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 233_000, ..track(128.0) };
    let drifting = TrackAnalysis { stability: 0.3, outro_stability: 0.3, ..a.clone() };
    let sings_soon = |t: TrackAnalysis| TrackAnalysis { vocal_start_ms: 150, vocal_end_ms: 200_000, ..t };
    let hits = |bpm: f64| profiled(sings_soon(track(bpm)), band);
    let soft = profiled(sings_soon(track(170.0)), |i| BarProfile { level_db: -12.0, pulse: 0.2, ..band(i) });
    for (a, b, grid) in [(a.clone(), hits(170.0), true), (drifting, hits(128.0), false)] {
        let p = moves::echo_out(&unmatched(&a, &b, &dj_unmatched())).expect("the opening hits").plan;
        check_skip(&p, &a, &b, 240_000);
        let echo = p.echo.expect(&p.reason);
        let exit = p.out_start_ms as f64 + p.out_fade_start_ms as f64;
        assert!(on_downbeat(&a, exit) && exit - beat >= a.vocal_end_ms as f64, "{p:?}");
        assert_eq!((echo.delay_ms, p.in_delay_ms), (beat.round() as i64, p.out_fade_start_ms), "{p:?}");
        assert_eq!(p.in_start_ms, 120, "B from its first downbeat: {p:?}");
        let fall = (p.out_fade_end_ms - p.out_fade_start_ms) as f64;
        assert!(if grid { (fall - beat).abs() < 1.0 } else { (fall - 4.0 * beat).abs() < 1.0 }, "{p:?}");
        assert_eq!((p.in_fade_start_ms, p.in_fade_end_ms), (p.out_fade_start_ms, p.out_fade_end_ms), "B rises as A falls: {p:?}");
        let (send, band, duck) = (echo.send.expect("a send window"), echo.band.expect("band-limited"), echo.duck.expect("ducked"));
        // Held down from half a beat before the incoming voice, which starts as it comes in.
        assert!(send.end_ms as f64 <= p.out_fade_end_ms as f64 + 1.0 && band.low_hz >= 150.0 && duck.at_ms as f64 >= p.in_delay_ms as f64 - 0.5 * beat - 1.0, "{echo:?}");
        assert!(p.high_pass.is_some_and(|h| h.from_hz < 100.0 && h.to_hz > 1_000.0), "{p:?}");
    }
    let p = plan(Some(&a), Some(&soft), 240_000, 240_000, &dj_unmatched());
    assert!(!matches!(p.kind, TransitionKind::EchoOut | TransitionKind::FilterOut), "{}", p.reason);
}

#[test]
fn a_glide_to_a_quieter_pickup_keeps_the_only_line() {
    use crate::automix::mixer::{deck_gains, outgoing_fader};
    let n = Edge::LEVELS;
    let a = TrackAnalysis {
        duration_ms: 240_000, lufs: -11.0, vocal_start_ms: 232_500, vocal_end_ms: 233_400,
        tail: Some(Edge { levels: vec![22; n], ..Default::default() }), ..Default::default()
    };
    let mut b = TrackAnalysis {
        duration_ms: 240_000, lufs: -18.0, head: Some(Edge { levels: vec![36; n], parts: vec![180; 4 * n], ..Default::default() }),
        ..Default::default()
    };
    let s = AutoMixSettings { match_loudness: true, ..dj() };
    let mut p = blank(TransitionKind::ReverbWash, 230_000, 0, 5_500, String::new());
    p.fade_curve = FadeCurve::SineSquared;
    p.in_delay_ms = 1_480;
    p.in_fade_start_ms = p.in_delay_ms;
    p.in_fade_end_ms = 1_500;
    p.out_fade_start_ms = 1_500;
    p.in_gain_db = loudness_gap(&a, &b);
    let before = p.clone();
    assert!(outgoing_fader(&p)(3_400.0) >= 0.5 && deck_gains(&p)(3_400.0).0 < 0.5);
    hold_switch_line(&mut p, &a, &b, &s);
    assert!(deck_gains(&p)(3_400.0).0 >= 0.5);
    assert_eq!(p, TransitionPlan { out_fade_start_ms: 3_400, in_gain_db: 6.0, ..before.clone() });
    b.head.as_mut().unwrap().parts[ear::VOICE * n + 4..].fill(32);
    let mut clash = before.clone();
    hold_switch_line(&mut clash, &a, &b, &s);
    assert_eq!(clash, before);
}

#[test]
fn a_restored_stop_yields_the_mids_only_where_both_leads_meet() {
    use crate::types::{Reverb, Window};
    let n = Edge::LEVELS;
    let edge = Edge { levels: vec![24; n], parts: vec![24; 4 * n], ..Default::default() };
    let a = TrackAnalysis {
        duration_ms: 200_400, silence_end_ms: 200_400, stop_ms: 200_350, lufs: -15.0,
        tail: Some(edge.clone()), ..Default::default()
    };
    let mut b = TrackAnalysis {
        duration_ms: 180_000, lufs: -12.0, vocal_start_ms: 2_500, vocal_end_ms: 19_000, head: Some(edge), ..Default::default()
    };
    let mut p = blank(TransitionKind::ReverbWash, 196_000, 0, 8_000, String::new());
    p.in_gain_db = loudness_gap(&a, &b);
    p.in_fade_end_ms = 2_500;
    p.out_fade_start_ms = 3_800;
    p.out_fade_end_ms = 4_000;
    p.bass_swap = Some(BassSwap { at_ms: 3_900 - DECLICK_MS as i64, len_ms: 100, cut_hz: BASS_CUT_HZ });
    p.reverb = Some(Reverb {
        send: Window { start_ms: 2_000, end_ms: 4_000 }, decay_s: 4.0, wet_db: 0.0, low_cut_hz: 250.0,
        freeze_ms: 0, phrase_db: None, landing_db: None, fill_break: false,
    });
    let play = |b: &TrackAnalysis, s: &AutoMixSettings| {
        let mut wash = p.clone();
        finish_wash(&mut wash, &a, b, 200_000, s);
        assert_eq!(wash.out_start_ms + wash.out_fade_end_ms, a.duration_ms);
        wash
    };
    let mut wash = play(&b, &dj());
    let mid = wash.out_eq.take().unwrap().mid.unwrap();
    assert_eq!((mid.window.start_ms, mid.window.end_ms, mid.db), (2_500, 3_800, MIDS_DOWN_DB));
    assert_eq!(play(&b, &AutoMixSettings { filter_effects: false, ..dj() }), wash);
    b.head.as_mut().unwrap().parts.fill(180);
    assert_eq!(play(&b, &dj()), wash);
}

#[test]
fn only_a_short_wash_at_a_truncated_stop_moves_as_a_whole() {
    let a = TrackAnalysis {
        duration_ms: 200_339, silence_end_ms: 200_339, stop_ms: 200_300, mixramp_end_ms: 200_200, lufs: -11.0,
        bpm: 120.0, outro_bpm: 120.0, vocal_start_ms: 20_000, vocal_end_ms: 180_000,
        tail: Some(Edge { levels: vec![22; Edge::LEVELS], ..Default::default() }), ..Default::default()
    };
    let s = dj();
    let original = search::planned(Some(&a), Some(&a), 200_000, 200_000, &s, Search::Playback, None).plan;
    assert_eq!((original.kind, original.out_start_ms + original.out_fade_end_ms), (TransitionKind::ReverbWash, 200_000));
    let mut told = Offers::default();
    let p = plan_telling(Some(&a), Some(&a), 200_000, 200_000, &s, Some(&mut told));
    assert_eq!(p, TransitionPlan { out_start_ms: original.out_start_ms + 339, ..original.clone() });
    let chosen: Vec<_> = told.list.iter().filter(|o| o.chosen).map(|o| o.out_start_ms).collect();
    assert_eq!(chosen, [p.out_start_ms]);

    let stays = |change: fn(&mut TrackAnalysis, &mut TransitionPlan)| {
        let (mut row, mut mix) = (a.clone(), original.clone());
        change(&mut row, &mut mix);
        let before = mix.clone();
        finish_wash(&mut mix, &row, &a, 200_000, &s);
        assert_eq!(mix, before);
    };
    stays(|a, _| a.stop_ms = 199_900);
    stays(|a, _| a.stop_ms = 0);
    stays(|a, _| a.silence_end_ms = 200_200);
    stays(|a, _| a.exit_ms = 198_000);
    stays(|a, _| a.tail = None);
    stays(|a, _| a.tail.as_mut().unwrap().levels[Edge::LEVELS - 2] = 180);
    stays(|a, _| a.outro_beats.push(crate::types::Beat { at_ms: 199_980, downbeat: true, sure: true }));
    stays(|a, _| a.last_drop_ms = 199_900);
    stays(|a, _| a.vocal_end_ms = 200_300);
    stays(|a, _| (a.duration_ms, a.silence_end_ms, a.stop_ms) = (200_500, 200_500, 200_500));
    stays(|_, p| p.out_start_ms -= 1);
    stays(|_, p| p.tempo_ratio = 1.01);
    stays(|_, p| p.kind = TransitionKind::BeatMatched);
    for stated in [0, 199_000, 200_100, 200_339, 201_000] {
        let chosen = plan(Some(&a), Some(&a), stated, 200_000, &s);
        assert_eq!(chosen, search::planned(Some(&a), Some(&a), stated, 200_000, &s, Search::Playback, None).plan);
    }
}

/// A song whose music runs to its last second: a reverb wash still plays out inside it, leaving early enough for its
/// tail, not past the end where the mix would be squeezed to fit.
#[test]
fn a_wash_fits_a_song_played_to_its_end() {
    let far = loose(TrackAnalysis { key: camelot(6, false), ..track(170.0) });
    let a = profiled(TrackAnalysis { silence_end_ms: 240_000, mixramp_end_ms: 240_000, ..track(128.0) }, band);
    let calm = profiled(far, |_| BarProfile { level_db: -10.0, low_db: -20.0, pulse: 0.6, voice: 0.0, ..Default::default() });
    let p = plan(Some(&a), Some(&calm), 240_000, 240_000, &after(TransitionKind::FilterRide));
    assert_eq!(p.kind, TransitionKind::ReverbWash, "{}", p.reason);
    check_skip(&p, &a, &calm, 240_000);
}

/// A loud song far off in tempo washes out in a reverb into a calmer one, and the DJ never stops it like a record.
#[test]
fn a_wash_where_it_fits() {
    let far = loose(TrackAnalysis { key: camelot(6, false), ..track(170.0) });
    let (a, hit) = (profiled(track(128.0), band), profiled(far.clone(), band));
    let p = plan(Some(&a), Some(&hit), 240_000, 240_000, &after(TransitionKind::FilterRide));
    assert!(p.brake.is_none() && p.kind != TransitionKind::Brake, "{}", p.reason);
    let calm = profiled(far, |_| BarProfile { level_db: -10.0, low_db: -20.0, pulse: 0.6, voice: 0.0, ..Default::default() });
    let p = plan(Some(&a), Some(&calm), 240_000, 240_000, &after(TransitionKind::FilterRide));
    assert_eq!(p.kind, TransitionKind::ReverbWash, "{}", p.reason);
    assert!(p.reverb.is_some_and(|r| r.send.end_ms <= p.out_fade_end_ms && r.low_cut_hz >= 150.0) || p.out_fade_end_ms - p.in_delay_ms >= 2_500, "the old song goes on over it: {p:?}");
}

/// An opening a little off the tempo of the rest of its song still loops: the loop takes the length of the outgoing
/// bars, every round of it on the beat, and the song goes on from it on the beat.
#[test]
fn a_looped_opening_is_fitted_to_the_bars_over_it() {
    use crate::types::Beat;
    let b_at = |k: i64| 120.0 + if k < 16 { k as f64 * 497.0 } else { 16.0 * 497.0 + (k - 16) as f64 * 500.0 };
    let beats = |n: std::ops::Range<i64>, at: &dyn Fn(i64) -> f64| n.map(|k| Beat { at_ms: at(k).round() as i64, downbeat: k % 4 == 0, sure: true }).collect::<Vec<_>>();
    let a = TrackAnalysis { outro_beats: beats(356..476, &|k| 120.0 + 500.0 * k as f64), ..track(120.0) };
    let alike = profiled(track(120.0), |i| BarProfile { repeat1: Some(0.95), repeat4: Some(0.95), repeat8: Some(0.95), ..band(i) });
    let b = TrackAnalysis { intro_beats: beats(0..120, &b_at), drop_ms: b_at(16) as i64, drop_runup_tonal_db: -6.0, ..alike };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    let l = p.in_loop.expect(&p.reason);
    assert!((l.ms % 1_000).min(1_000 - l.ms % 1_000) <= 2, "whole outgoing bars: {l:?}");
    let over = (l.ms * (l.repeats as i64 + 1)) as f64;
    let mut heard = 0;
    for x in &b.intro_beats {
        let song = (x.at_ms - p.in_start_ms) as f64;
        let at = p.wall_of_in_song(song);
        if song < -5.0 || at > p.duration_ms as f64 {
            continue;
        }
        let rounds = if at < l.ms as f64 - 100.0 { l.repeats as i64 + 1 } else { 1 };
        for at in (0..rounds).map(|r| at + (r * l.ms) as f64).filter(|at| rounds > 1 || *at >= over - 1.0) {
            let out = p.out_start_ms as f64 + p.out_song_ms(at);
            let off = a.outro_beats.iter().map(|y| (y.at_ms as f64 - out).abs()).fold(f64::MAX, f64::min);
            assert!(off <= 20.0, "a beat {off:.0} ms off at {at:.0} of {}: {}", p.duration_ms, p.reason);
            heard += 1;
        }
    }
    assert!(heard >= 30, "{heard} beats: {}", p.reason);
}

/// A synth opening with no beat to follow, then the drums: the beat counts back through it, so the opening plays under
/// the old song and the drums come in as that one goes. Beats heard in it off the count say it is at a tempo of its
/// own.
#[test]
fn drums_come_in_where_the_old_song_goes_after_an_opening_without_a_beat() {
    use crate::types::Beat;
    let beat = |k: i64| Beat { at_ms: 120 + 500 * k, downbeat: k % 4 == 0, sure: true };
    let a = TrackAnalysis { outro_beats: (356..476).map(beat).collect(), ..profiled(track(120.0), band) };
    // The drums from 12.12 s; the grid of the opening not trusted.
    let from = 24;
    let opening = |heard: Vec<Beat>| TrackAnalysis {
        intro_beats: heard.into_iter().chain((from..100).map(beat)).collect(), intro_end_ms: beat(from).at_ms, bpm_confidence: 0.2, intro_bpm_confidence: 0.2, stability: 0.1, intro_stability: 0.1,
        ..profiled(track(120.0), band)
    };
    for heard in [vec![], vec![beat(0), beat(2)]] {
        let b = opening(heard);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.reason.contains("in at the end of the intro"), "{}", p.reason);
        let drums = p.wall_of_in_song((beat(from).at_ms - p.in_start_ms) as f64);
        assert!((drums - swap_at(&p) as f64).abs() < 60.0, "the drums at {drums}, the bass at {}: {}", swap_at(&p), p.reason);
        assert!(p.in_start_ms < beat(from).at_ms - 8 * 500, "the opening is heard: {}", p.reason);
    }
    let off = opening(vec![Beat { at_ms: 370, ..beat(0) }, Beat { at_ms: 1_390, ..beat(2) }]);
    assert!(!counts_back(&off, beat(from).at_ms, 500.0) && counts_back(&opening(vec![beat(1)]), beat(from).at_ms, 500.0));
}

/// Neither key is sure, but the notes are: a long mix only where they do not rub.
#[test]
fn notes_that_rub_keep_a_mix_short_whatever_the_keys() {
    // C major, and the same twelve notes a tritone up.
    let c = [1.0f32, 0.1, 0.6, 0.1, 0.8, 0.5, 0.1, 0.9, 0.1, 0.6, 0.1, 0.4];
    let up = |by: usize| (0..12).map(|i| c[(i + 12 - by) % 12]).collect::<Vec<f32>>();
    let edge = |harmony: Vec<f32>| Some(crate::types::Edge { harmony, ..Default::default() });
    let unsure = |head: Vec<f32>| TrackAnalysis { key_confidence: 0.2, head: edge(head), tail: edge(up(0)), ..profiled(track(120.0), band) };
    let a = unsure(up(0));
    assert_eq!((camelot_dist(&a, &unsure(up(0))), camelot_dist(&a, &unsure(up(7))), camelot_dist(&a, &unsure(up(6)))), (None, None, Some(KEY_FAR)));
    assert_eq!(camelot_dist(&a, &unsure(vec![0.29; 12])), None, "drums rub with nothing");
    let long = plan(Some(&a), Some(&unsure(up(0))), 240_000, 240_000, &dj());
    let short = plan(Some(&a), Some(&unsure(up(6))), 240_000, 240_000, &AutoMixSettings { keep_pitch: false, ..dj() });
    assert!(short.reason.contains(KEYS_FAR) && short.duration_ms < long.duration_ms, "{} against {}", short.reason, long.reason);
    // Moved together, they need not be.
    let moved = plan(Some(&a), Some(&unsure(up(6))), 240_000, 240_000, &dj());
    assert!(moved.in_key.is_some_and(|k| k.semitones.abs() == 1.0) && moved.duration_ms == long.duration_ms, "{}", moved.reason);
}

/// A guitar opening whose singer comes in on a pickup to the landing: nobody sings over the old singer yet, and it
/// plays whole.
#[test]
fn an_opening_played_not_sung_keeps_its_body() {
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 236_000, ..track(120.0) });
    let sings = 120 + 8 * 2_000 - 900;
    let b = sung_bars(TrackAnalysis { vocal_start_ms: sings, vocal_end_ms: 200_000, intro_end_ms: 120 + 8 * 2_000, ..track(120.0) });
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && p.vocal_duck.is_none(), "{:?}: {}", p.vocal_duck, p.reason);
}

#[test]
fn a_short_mix_changes_tempo_inside_the_overlap() {
    let a = profiled(track(128.0), band);
    let b = profiled(track(120.0), band);
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 8.0, ..dj() });
    assert!(p.kind.beat_matched() && p.out_glide.is_none() && p.bend.is_some(), "{p:?}");
    assert_eq!((p.in_delay_ms, p.tempo_ramp_ms), (0, 0));
    assert_eq!(p.in_ratio_at(p.duration_ms as f64), 1.0);
    assert!(p.duration_ms <= 8_000);
    let bend = p.bend.unwrap();
    let bars = (p.out_song_ms(bend.end_ms as f64) - p.out_song_ms(bend.start_ms as f64)) / bar_ms(&a);
    assert!((p.tempo_ratio - 1.0) * 100.0 / bars <= moves::RAMP_PCT_PER_BAR);
    let near = profiled(track(125.0), band);
    let p = plan(Some(&a), Some(&near), 240_000, 240_000, &dj());
    assert!(p.out_glide.is_none() && p.bend.is_some(), "{}", p.reason);
}

/// A long opening nothing marks but the voice at its end: a DJ has the voice come in as the old song goes.
#[test]
fn a_dj_lands_on_the_first_sung_line() {
    let a = profiled(track(120.0), band);
    let sings = 120 + 16 * 2_000;
    let b = TrackAnalysis { vocal_start_ms: sings, vocal_end_ms: 200_000, intro_end_ms: 0, ..profiled(track(120.0), band) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && p.reason.contains("in where it starts to sing"), "{}", p.reason);
    let voice = p.wall_of_in_song((sings - p.in_start_ms) as f64);
    assert!((voice - swap_at(&p) as f64).abs() < 50.0, "the bass is handed over at {} as the voice comes at {voice}", swap_at(&p));
    assert!(p.duration_ms >= 30_000, "the opening under the ending: {}", p.reason);
}

/// A two-bar opening, half sung as far as the detector can tell, then a singer, under a song that sings to its end: they
/// mix all the same, and one of the two is heard at a time.
#[test]
fn a_song_sung_from_its_start_goes_under_one_sung_to_its_end() {
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 235_800, ..track(120.0) });
    let mut b = sung_bars(TrackAnalysis { vocal_start_ms: 120, vocal_end_ms: 200_000, intro_end_ms: 4_120, ..track(120.0) });
    b.intro_bars[..2].iter_mut().for_each(|x| x.voice = 0.4);
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched(), "{}", p.reason);
    assert!((p.vocal_duck.is_some() || p.held_back.is_some()) && moves::lead_overlap(&p, &a, &b) <= 2.0, "{}", p.reason);
    // With the words' times known, none is sung over another.
    let words = |from: i64, to: i64| vec![crate::types::VocalSpan { start_ms: from, end_ms: to }];
    let (a, b) = (TrackAnalysis { vocals: words(10_000, 235_800), ..a }, TrackAnalysis { vocals: words(120, 200_000), ..b });
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(moves::lead_overlap(&p, &a, &b) < 0.5, "{}", p.reason);
}

/// A band that drifts (its beats pushed and pulled up to 60 ms around one tempo) into a steady song: one ratio
/// would leave the beats apart, so the incoming tempo follows them beat by beat, every beat of the mix within 20 ms
/// of its partner, in both styles; a beat missed from one list is filled in, and the pairing holds.
#[test]
fn a_drifting_band_is_followed_beat_by_beat() {
    use crate::types::Beat;
    let beat = 60_000.0 / 120.0;
    let grid = |from: f64, to: f64, drift: f64| -> Vec<Beat> {
        let (k0, k1) = (((from - 120.0) / beat).ceil() as i64, ((to - 120.0) / beat).floor() as i64);
        (k0..=k1).map(|k| Beat { at_ms: (120.0 + k as f64 * beat + drift * (std::f64::consts::TAU * k as f64 / 60.0).sin()).round() as i64, downbeat: k % 4 == 0, sure: true }).collect()
    };
    let a = TrackAnalysis { outro_beats: grid(178_000.0, 238_000.0, 60.0), ..track(120.0) };
    let b = TrackAnalysis { intro_beats: grid(100.0, 60_000.0, 0.0), ..track(120.0) };
    let fixed = AutoMixSettings { max_tempo_change_pct: 0.0, ..dj() };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &fixed);
    assert!(p.in_rates.iter().chain(&p.out_rates).all(|r| r.speed == 1.0), "{}", p.reason);
    for s in [dj(), AutoMixSettings { max_transition_s: 40.0, ..Default::default() }] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!(!p.in_rates.is_empty() && p.reason.contains("locked beat by beat"), "{:?}: {}", s.style, p.reason);
        let mut paired = 0;
        for x in &a.outro_beats {
            let at = (x.at_ms - p.out_start_ms) as f64;
            if !(0.0..=p.duration_ms as f64).contains(&at) {
                continue;
            }
            // Its partner: the incoming beat the outgoing one is heard against.
            let partner = b.intro_beats.iter().map(|y| (p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64) - at).abs()).fold(f64::MAX, f64::min);
            assert!(partner <= 20.0, "{:?}: the beat at {} ms is {partner:.1} ms from its partner", s.style, x.at_ms);
            paired += 1;
        }
        assert!(paired >= 8, "{paired} beats in the mix");
        check_skip(&p, &a, &b, 240_000);
    }
    let dropped: Vec<Beat> = b.intro_beats.iter().enumerate().filter(|(i, _)| i % 7 != 3).map(|(_, x)| *x).collect();
    let p = plan(Some(&a), Some(&TrackAnalysis { intro_beats: dropped, ..b.clone() }), 240_000, 240_000, &dj());
    assert!(p.reason.contains("locked beat by beat"), "{}", p.reason);
}

/// The moment a place of either song is heard, against the place heard at that moment: at one speed, through a ramp, a
/// bend, a glide, speeds of its own, and after a wait.
#[test]
fn places_and_moments_agree() {
    use crate::types::{Bend, Glide, Rate, Window};
    let whole = TransitionPlan { tempo_ratio: 1.07, ..blank(TransitionKind::BeatMatched, 0, 0, 20_000, String::new()) };
    let knots = |v: &[(f64, f64)]| v.iter().map(|&(at_ms, speed)| Rate { at_ms, speed }).collect::<Vec<_>>();
    let plans = [
        whole.clone(),
        TransitionPlan { tempo_ramp_ms: 4_000, in_delay_ms: 700, ..whole.clone() },
        TransitionPlan { bend: Some(Bend { start_ms: 8_000, end_ms: 12_000 }), ..whole.clone() },
        TransitionPlan { bend: Some(Bend { start_ms: 8_000, end_ms: 8_000 }), ..whole.clone() },
        TransitionPlan { out_glide: Some(Glide { window: Window { start_ms: 2_000, end_ms: 9_000 }, to: 0.93 }), ..whole.clone() },
        TransitionPlan { in_rates: knots(&[(0.0, 1.1), (5_000.0, 1.1), (5_000.0, 0.9), (9_000.0, 0.97)]), out_rates: knots(&[(1_000.0, 1.0), (6_000.0, 1.04)]), in_delay_ms: 450, ..whole },
    ];
    for p in &plans {
        for ms in (0..30_000).step_by(37).map(f64::from) {
            let at = p.wall_of_in_song(p.in_song_ms(ms));
            assert!((p.in_song_ms(at) - p.in_song_ms(ms)).abs() < 1e-6 && (at - ms).abs() < 1e-6 || ms <= p.in_delay_ms as f64 && at == 0.0, "{at} not {ms}: {p:?}");
            let at = p.wall_of_out_song(p.out_song_ms(ms));
            assert!((at - ms).abs() < 1e-6, "{at} not {ms}: {p:?}");
        }
    }
}

/// Beats from `from` to `to` ms at 120 BPM, each pushed `drift(k)` ms; a bar every four from 120 ms.
fn beats_at(from: f64, to: f64, drift: impl Fn(i64) -> f64) -> Vec<crate::types::Beat> {
    beats_by(from, to, &drift)
}

fn beats_by(from: f64, to: f64, drift: &dyn Fn(i64) -> f64) -> Vec<crate::types::Beat> {
    let beat = 500.0;
    let (k0, k1) = (((from - 120.0) / beat).ceil() as i64, ((to - 120.0) / beat).floor() as i64);
    (k0..=k1).map(|k| crate::types::Beat { at_ms: (120.0 + k as f64 * beat + drift(k)).round() as i64, downbeat: k % 4 == 0, sure: true }).collect()
}

#[test]
fn dj_can_resolve_the_last_chord_on_the_incoming_tonic() {
    let n = Edge::LEVELS;
    let mut parts = vec![28; 4 * n];
    parts[ear::VOICE * n..].fill(120);
    let edge = Edge { levels: vec![20; n], bass_percent: vec![30; n], mids: vec![26; n], highs: vec![32; n], parts, ..Default::default() };
    let mut a = profiled(track(120.0), |_| BarProfile { chord: 32, pulse: 1.0, ..Default::default() });
    let mut b = profiled(track(120.0), |_| BarProfile { chord: 1, pulse: 1.0, ..Default::default() });
    a.tail = Some(edge.clone());
    a.outro_beats = beats_at(180_000., 238_000., |_| 0.);
    b.head = Some(edge);
    b.intro_beats = beats_at(0., 60_000., |_| 0.);
    let play = |b: &TrackAnalysis| plan(Some(&a), Some(b), a.duration_ms, b.duration_ms, &dj());
    let p = play(&b);
    assert!(p.reason.contains("dominant resolves"), "{p:?}");
    assert!(story::resolution(&p, &a, &b) > 0.0);
    for bar in &mut b.intro_bars { bar.chord = 0; }
    assert!(!play(&b).reason.contains("dominant resolves"));
}

#[test]
fn drift_corrections_observe_the_tempo_limit() {
    let b = TrackAnalysis { intro_beats: beats_at(0., 60_000., |_| 0.), ..track(120.) };
    // The first pair uses varispeed. The second meets halfway with
    // pitch preserved. Both still need to follow the live drummer.
    for (bpm, keep_pitch) in [(122., false), (124., true)] {
        let beat = 60_000. / bpm;
        let mut a = track(bpm);
        a.outro_beats = (300..500).map(|k| crate::types::Beat {
            at_ms: (120. + k as f64 * beat + 30. * (std::f64::consts::TAU * k as f64 / 60.).sin()).round() as i64,
            downbeat: k % 4 == 0, sure: true,
        }).filter(|x| (178_000..=238_000).contains(&x.at_ms)).collect();
        let s = AutoMixSettings { max_tempo_change_pct: if keep_pitch { 2. } else { 10. }, keep_pitch, ..dj() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert!(p.kind.beat_matched() && !p.in_rates.is_empty(), "{}", p.reason);
        assert_eq!(p.out_glide.is_some(), keep_pitch, "{}", p.reason);
        assert!(p.in_rates.iter().chain(&p.out_rates).all(|r| (0.98..=1.02).contains(&r.speed)), "{}", p.reason);
    }
}

#[test]
fn a_short_grid_must_also_hold_where_the_two_songs_keep_playing() {
    let a = TrackAnalysis { outro_beats: beats_at(210_000., 240_000., |_| 0.), ..track(120.) };
    let b = TrackAnalysis { intro_beats: beats_at(0., 30_000., |i| if i >= 24 { 150. } else { 0. }), ..track(120.) };
    let run = TrackAnalysis { outro_beats: a.outro_beats[..24].to_vec(), ..track(120.) };
    let mut mix = blank(TransitionKind::BeatMatched, 210_000, 0, 30_000, String::new());
    (mix.in_fade_end_ms, mix.out_fade_start_ms) = (1000, 24_000);
    assert!(outside_grid_cost(&mix, (&run, &b), (&a, &b), DJ_DRIFT_LIMIT) > 0.);
    assert_eq!(outside_grid_cost(&mix, (&a, &b), (&a, &b), DJ_DRIFT_LIMIT), 0., "count the same disagreement once");
    mix.out_fade_start_ms = 9_000;
    mix.out_fade_end_ms = 12_000;
    assert_eq!(outside_grid_cost(&mix, (&run, &b), (&a, &b), DJ_DRIFT_LIMIT), 0., "the drums are gone by then");
}

#[test]
fn a_loose_beat_rules_out_extra_acceleration_only_where_the_drums_play() {
    let drums = || Edge { parts: vec![20; Edge::LEVELS * 4], ..Edge::default() };
    let mut a = TrackAnalysis { outro_beats: beats_at(210_000., 240_000., |_| 0.), tail: Some(drums()), ..track(120.) };
    a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS..].fill(160);
    let mut b = TrackAnalysis {
        intro_beats: beats_at(0., 30_000., |i| if i >= 24 { 150. } else { 0. }),
        head: Some(drums()), ..track(120.)
    };
    let mut mix = blank(TransitionKind::BeatMatched, 210_000, 0, 30_000, String::new());
    (mix.in_fade_end_ms, mix.out_fade_start_ms) = (1000, 24_000);
    assert!(!room_to_accelerate(mix.clone(), &a, &b, DJ_DRIFT_LIMIT));
    b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(160);
    assert!(room_to_accelerate(mix, &a, &b, DJ_DRIFT_LIMIT));
}

/// The incoming song's beats run 0.7 % slower than its grid and few of them fall on attacks: a mix on it is held to
/// all its beats, not let through unchecked, which drifted a real mix 100 ms apart.
#[test]
fn few_attacks_still_hold_the_lock() {
    let a = TrackAnalysis { outro_beats: beats_at(178_000.0, 238_000.0, |_| 0.0), ..track(120.0) };
    let slow: Vec<crate::types::Beat> = beats_at(100.0, 60_000.0, |k| 3.5 * k as f64).into_iter().enumerate().map(|(i, x)| crate::types::Beat { sure: i % 8 == 0, ..x }).collect();
    let b = TrackAnalysis { intro_beats: slow, ..track(120.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    if p.kind.beat_matched() {
        // Every incoming beat heard while the outgoing song's beats run.
        let last = p.wall_of_out_song((a.outro_beats[a.outro_beats.len() - 1].at_ms - p.out_start_ms) as f64);
        let worst = b.intro_beats.iter().filter_map(|y| {
            let at = p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64);
            (p.in_heard_ms() as f64..p.duration_ms.min(last as i64) as f64).contains(&at).then(|| a.outro_beats.iter().map(|x| (p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64) - at).abs()).fold(f64::MAX, f64::min))
        }).fold(0.0, f64::max);
        assert!(worst <= 25.0, "beats {worst:.0} ms apart: {}", p.reason);
    }
}

/// A soft ending that falls 45 ms behind its grid and stays there: each beat alone is near enough for one with no
/// attack, but the mix must not drag behind the next song from end to end.
#[test]
fn soft_beats_do_not_all_drag_behind() {
    let late = beats_at(178_000.0, 238_000.0, |k| 45.0 * ((k - 400) as f64 / 8.0).clamp(0.0, 1.0));
    let soft = |x: crate::types::Beat| crate::types::Beat { sure: false, ..x };
    let a = TrackAnalysis { outro_beats: late.into_iter().map(soft).collect(), ..track(120.0) };
    let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
    for s in [dj(), AutoMixSettings { style: MixStyle::ShortBlend, max_transition_s: 12.0, max_tempo_change_pct: MixStyle::ShortBlend.tempo_pct(), ..dj() }] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        if !p.kind.beat_matched() {
            continue;
        }
        let from = p.in_loop.map_or(p.in_heard_ms(), |l| p.in_delay_ms + l.ms * (l.repeats as i64 + 1));
        let apart: Vec<f64> = a.outro_beats.iter().filter_map(|x| {
            let at = p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64);
            (from as f64..p.duration_ms as f64).contains(&at).then(|| b.intro_beats.iter().map(|y| (p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64) - at).abs()).fold(f64::MAX, f64::min))
        }).collect();
        let usual = apart.iter().sum::<f64>() / apart.len().max(1) as f64;
        assert!(usual <= 20.0, "beats usually {usual:.0} ms apart: {}", p.reason);
    }
}

/// The band stops at 218 s and closes quietly, each beat a little slower: those bars have no strong pulse, but the
/// grid from before the stop does not fit them.
#[test]
fn a_quiet_ending_that_slows_down_is_not_mixed_on_the_old_grid() {
    let mut beats = beats_at(178_000.0, 218_000.0, |_| 0.0);
    let mut at = 221_300.0;
    for k in 0..28 {
        beats.push(crate::types::Beat { at_ms: at as i64, downbeat: k % 4 == 0, sure: true });
        at += 560.0 + 4.0 * k as f64;
    }
    let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
    let mut a = profiled(TrackAnalysis { outro_beats: beats, ..track(120.0) }, band);
    for bar in a.outro_bars.iter_mut().filter(|x| x.start_ms >= 217_000) {
        (bar.level_db, bar.low_db, bar.pulse) = (-10.0, -20.0, 0.1);
    }
    for s in [dj(), AutoMixSettings { style: MixStyle::ShortBlend, max_transition_s: 12.0, max_tempo_change_pct: MixStyle::ShortBlend.tempo_pct(), ..dj() }] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        let heard_to = locked_to(&p);
        assert!(!p.kind.beat_matched() || heard_to <= 222_200.0, "beat-matched to {heard_to:.0}: {}", p.reason);
    }
}

/// Tempos too far apart to stretch one to the other are met halfway, the outgoing song gliding alone first: the mix
/// after the glide is held to the beats as well, not let through unchecked.
#[test]
fn a_glide_to_meet_is_held_to_the_beats() {
    let at = |from: f64, to: f64, beat: f64, sure: usize| -> Vec<crate::types::Beat> {
        (0..).map(|k| (k, from + k as f64 * beat)).take_while(|(_, t)| *t <= to).map(|(k, t)| crate::types::Beat { at_ms: t.round() as i64, downbeat: k % 4 == 0, sure: k % sure == 0 }).collect()
    };
    let a = TrackAnalysis { outro_beats: at(178_200.0, 238_000.0, 600.0, 1), ..track(100.0) };
    let b = TrackAnalysis { intro_beats: at(120.0, 60_000.0, 500.0 * 1.007, 8), ..track(120.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    if p.kind.beat_matched() {
        let last = p.wall_of_out_song((a.outro_beats[a.outro_beats.len() - 1].at_ms - p.out_start_ms) as f64);
        let worst = b.intro_beats.iter().filter_map(|y| {
            let at = p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64);
            (p.in_heard_ms() as f64..p.duration_ms.min(last as i64) as f64).contains(&at).then(|| a.outro_beats.iter().map(|x| (p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64) - at).abs()).fold(f64::MAX, f64::min))
        }).fold(0.0, f64::max);
        assert!(worst <= 25.0, "beats {worst:.0} ms apart: {}", p.reason);
    }
}

/// An opening with no beat for its first 22 s (one stray beat at its start), its beats after that half a beat off
/// its grid: a mix landing before them is held to them where the two songs' beats meet, not let through because
/// its landing had none to pair.
#[test]
fn a_late_beat_is_still_held() {
    let a = TrackAnalysis { outro_beats: beats_at(178_000.0, 238_000.0, |_| 0.0), ..track(120.0) };
    let mut late = beats_at(22_000.0, 60_000.0, |_| 250.0);
    late.insert(0, crate::types::Beat { at_ms: 140, downbeat: true, sure: false });
    let quiet = BarProfile { level_db: -20.0, low_db: -30.0, pulse: 0.1, voice: 0.0, ..Default::default() };
    let bars = |i: usize| if i < 11 { quiet } else { band(i) };
    let b = TrackAnalysis { intro_beats: late, ..profiled(track(120.0), bars) };
    let a = TrackAnalysis { outro_bars: profiled(track(120.0), band).outro_bars, ..a };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    if p.kind.beat_matched() {
        let last = p.wall_of_out_song((a.outro_beats[a.outro_beats.len() - 1].at_ms - p.out_start_ms) as f64);
        let worst = b.intro_beats.iter().skip(1).filter_map(|y| {
            let at = p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64);
            (p.in_heard_ms() as f64..p.duration_ms.min(last as i64) as f64).contains(&at).then(|| a.outro_beats.iter().map(|x| (p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64) - at).abs()).fold(f64::MAX, f64::min))
        }).fold(0.0, f64::max);
        assert!(worst <= 25.0, "beats {worst:.0} ms apart: {}", p.reason);
    }
}

/// A band pushing and pulling 35 ms around its tempo every six bars (its tempo swinging 1.8 % either way, faster than
/// one song may change speed to follow) into a steady song: both go onto one beat clock, each taking half the
/// swing, so every pair of beats meets within 20 ms and the incoming song swings well under the band's own swing.
#[test]
fn a_wobbling_band_and_the_next_song_share_one_clock() {
    let a = TrackAnalysis { outro_beats: beats_at(178_000.0, 238_000.0, |k| 35.0 * (std::f64::consts::TAU * k as f64 / 24.0).sin()), ..track(120.0) };
    let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.reason.contains("both on one beat clock") && !p.out_rates.is_empty(), "{}", p.reason);
    let mut paired = 0;
    for x in &a.outro_beats {
        let at = p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64);
        if !(0.0..=p.duration_ms as f64).contains(&at) {
            continue;
        }
        let partner = b.intro_beats.iter().map(|y| (p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64) - at).abs()).fold(f64::MAX, f64::min);
        assert!(partner <= 20.0, "the beat at {} ms is {partner:.1} ms from its partner", x.at_ms);
        paired += 1;
    }
    assert!(paired >= 16, "{paired} beats in the mix");
    let swing = p.in_rates.iter().filter(|r| r.at_ms <= p.duration_ms as f64).map(|r| (r.speed / p.tempo_ratio - 1.0).abs()).fold(0.0, f64::max);
    let band = 35.0 * std::f64::consts::TAU / 24.0 / 500.0;
    assert!(swing <= 0.7 * band, "the incoming song swings {:.2} %, the band {:.2} %", swing * 100.0, band * 100.0);
}

/// Beats that are all as far from the grid laid over them, or drift from it by less than a lock allows: the hits fall
/// together all the same.
#[test]
fn the_hits_of_both_songs_fall_together() {
    let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
    for late in [&|_: i64| 14.0f64, &|_| -14.0, &|k| 16.0 * (std::f64::consts::TAU * k as f64 / 90.0).sin()] as [&dyn Fn(i64) -> f64; 3] {
        let a = TrackAnalysis { outro_beats: beats_at(178_000.0, 238_000.0, late), ..track(120.0) };
        for s in [dj(), AutoMixSettings::default()] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert!(p.kind.beat_matched(), "{}", p.reason);
            let news: Vec<f64> = b.intro_beats.iter().map(|y| p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64)).collect();
            let apart: Vec<f64> = a.outro_beats.iter().map(|x| p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64))
                .filter(|t| (p.in_heard_ms() as f64 + 500.0..p.out_fade_end_ms as f64).contains(t))
                .map(|t| news.iter().map(|n| (n - t).abs()).fold(f64::MAX, f64::min))
                .collect();
            let mean = apart.iter().sum::<f64>() / apart.len() as f64;
            assert!(apart.len() >= 8 && mean < 6.0, "{mean:.1} ms apart: {apart:.0?} {p:?}");
        }
    }
}

/// An ending whose band drifts too far for one grid (its own refused) but slowly, beat to beat, is still mixed:
/// gridded by its beats and locked to them one by one; a sloppier one, its beats swinging back and forth within
/// bars, is not beat-matched.
#[test]
fn a_drifting_ending_is_mixed_on_its_beats() {
    let drifting = |amp: f64, cycle: f64| TrackAnalysis {
        outro_stability: 0.2,
        outro_beats: beats_at(178_000.0, 238_000.0, |k| amp * (std::f64::consts::TAU * k as f64 / cycle).sin()),
        ..track(120.0)
    };
    let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
    let p = plan(Some(&drifting(60.0, 60.0)), Some(&b), 240_000, 240_000, &dj());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!(p.reason.contains("locked beat by beat"), "{}", p.reason);
    let p = plan(Some(&drifting(120.0, 12.0)), Some(&b), 240_000, 240_000, &dj());
    assert_ne!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
}

/// A mix that has to let the outgoing song go before its music ends (here its grid stops 10 s early) plays its
/// ending out under the next song in DJ, at the tail's level and drawn down to nothing where it turns quiet, or
/// as far as the longest tail or mix allows. The short blend leaves it.
#[test]
fn the_ending_plays_out_under_the_next_song() {
    let bar = 4.0 * 60_000.0 / 128.0;
    let to = 228_000;
    let a = TrackAnalysis { outro_grid_from_ms: to - (24.0 * bar) as i64, outro_grid_to_ms: to, ..track(128.0) };
    let b = track(128.0);
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched(), "{}", p.reason);
    let tail = p.out_tail.expect(&p.reason);
    assert_eq!(tail.db, TAIL_DB, "{}", p.reason);
    let (locked, heard) = (locked_to(&p), p.out_start_ms as f64 + p.out_song_ms(tail.end_ms as f64));
    assert!(locked <= to as f64 + 250.0, "{p:?}");
    let longest = p.out_start_ms as f64 + dj().max_transition_s as f64 * 1000.0;
    let want = (a.mixramp_end_ms as f64).min(locked + TAIL_MAX_MS as f64).min(longest);
    assert!((heard - want).abs() <= 5.0, "heard to {heard:.0}, not {want:.0}: {p:?}");
    let smooth = AutoMixSettings { style: MixStyle::ShortBlend, max_transition_s: 12.0, max_tempo_change_pct: MixStyle::ShortBlend.tempo_pct(), ..dj() };
    assert_eq!(plan(Some(&a), Some(&b), 240_000, 240_000, &smooth).out_tail, None);
}

/// A beat-matched mix plays where both ends' beats were measured: an ending whose beats stop well before the song
/// does (as the model's window stops at a closing breakdown) is not beat-matched past them on a grid carried on
/// beyond them, which drifted 70 to 140 ms off on real songs; measured to its end, it is.
#[test]
fn beat_matched_mixes_stay_inside_the_measured_beats() {
    let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
    let measured = |to: f64| TrackAnalysis { outro_beats: beats_at(to - 60_000.0, to, |_| 0.0), stability: 0.8, outro_stability: 0.8, ..track(120.0) };
    let p = plan(Some(&measured(238_000.0)), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched(), "{}", p.reason);
    let short = measured(200_000.0);
    let p = plan(Some(&short), Some(&b), 240_000, 240_000, &dj());
    let heard_to = locked_to(&p);
    assert!(!p.kind.beat_matched() || heard_to <= 200_000.0 + 250.0, "beat-matched to {heard_to:.0} past beats measured to 200000: {}", p.reason);
    // A machine counts on.
    let p = plan(Some(&TrackAnalysis { stability: 0.95, outro_stability: 0.95, ..short }), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && locked_to(&p) > 220_000.0, "{}", p.reason);
    // Its tracker losing the beat in the last bar, beats coming early then anywhere: the mix stays within a beat of
    // the last steady one, not the bar a song's last beat may fall short of its end by.
    let lost = |k: i64| [0.0, -160.0, -290.0, 330.0, 670.0][(k - 472).clamp(0, 4) as usize];
    let p = plan(Some(&TrackAnalysis { outro_beats: beats_at(178_000.0, 238_000.0, lost), ..track(120.0) }), Some(&b), 240_000, 240_000, &dj());
    let heard_to = locked_to(&p);
    assert!(!p.kind.beat_matched() || heard_to <= 236_120.0 + 500.0, "beat-matched to {heard_to:.0} over beats lost from 236120: {}", p.reason);
}

/// An ending whose beats were measured until 220 s and which then fades out: a beat-matched mix carries the grid
/// on into the fade, as the band plays on in time, quieter; the same unmeasured bars at full level are not mixed
/// over.
#[test]
fn a_fade_out_keeps_its_grid() {
    let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
    let ending = |fades: bool| {
        let mut a = profiled(TrackAnalysis { outro_beats: beats_at(178_000.0, 220_000.0, |_| 0.0), outro_grid_from_ms: 178_000, outro_grid_to_ms: 220_000, stability: 0.8, outro_stability: 0.8, ..track(120.0) }, band);
        for x in a.outro_bars.iter_mut().filter(|x| fades && x.start_ms >= 220_000) {
            x.level_db = -2.0 * ((x.start_ms - 220_000) / 2_000 + 1) as f32;
        }
        a
    };
    let heard_to = |p: &TransitionPlan| p.out_start_ms as f64 + p.out_song_ms(p.duration_ms as f64);
    let p = plan(Some(&ending(true)), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && heard_to(&p) > 221_000.0, "into the fade: {}", p.reason);
    let p = plan(Some(&ending(false)), Some(&b), 240_000, 240_000, &dj());
    assert!(!p.kind.beat_matched() || locked_to(&p) <= 222_000.0, "over bars not measured: {}", p.reason);
}

#[test]
fn half_and_double_time_attacks_can_confirm_the_same_four_beat_bars() {
    for step in [250, 1_000] {
        let hits = (0..60_000 / step).map(|i| crate::types::Beat {
            at_ms: 120 + i * step, sure: true, downbeat: (i * step) % 2_000 == 0,
        }).collect::<Vec<_>>();
        let mut song = TrackAnalysis {
            intro_grid_source: crate::automix::beats::GRID_CHECKED,
            outro_grid_source: crate::automix::beats::GRID_CHECKED,
            intro_beats: hits.clone(), outro_beats: hits, ..track(120.)
        };
        assert_eq!(at_start(&song).1, Gridded::Measured);
        assert_eq!(at_end(&song).1, Gridded::Measured);
        for b in &mut song.intro_beats { b.at_ms += 250; }
        assert_eq!(at_start(&song).1, Gridded::Beats, "the bar lines disagree");
    }
}

/// The beat model counts an ending's beats three against two of the measured grid: its beats are mixed on, not the
/// grid; unsure of them, the end is not gridded at all. Counted twice as fast, either grid will do. Beats wandering
/// off one tempo count nothing.
#[test]
fn the_beat_models_level_wins() {
    let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
    let model = |bpm: f64, beats| TrackAnalysis { outro_bpm: bpm, outro_beats: beats, outro_grid_source: crate::automix::beats::GRID_CHECKED, ..track(120.0) };
    let steady = beats_at(178_000.0, 238_000.0, |_| 0.0);
    let (end, by, _) = at_end(&model(80.0, steady.clone()));
    assert!((end.bpm - 120.0).abs() < 0.5 && by == Gridded::Beats, "{} {by:?}", end.bpm);
    let p = plan(Some(&model(80.0, steady.clone())), Some(&b), 240_000, 240_000, &dj());
    assert_eq!((p.kind, p.tempo_ratio), (TransitionKind::BeatMatched, 1.0), "{}", p.reason);
    // Loose, and most hits without an attack: no curve holds.
    let loose: Vec<_> = steady.iter().enumerate().map(|(i, x)| crate::types::Beat { at_ms: x.at_ms + [0, 40, -40][i % 3], sure: i % 3 == 0, ..*x }).collect();
    assert!(!grid_ok(&at_end(&model(80.0, loose.clone())).0));
    let (end, by, _) = at_end(&model(240.0, loose));
    assert!((end.bpm - 240.0).abs() < 0.5 && by == Gridded::Measured && grid_ok(&end), "{} {by:?}", end.bpm);
    // An opening whose first beats run in a double-time burst before the beat settles (as Plug In Baby's remix
    // does) reads three against two over its first bars, but its beats wander off one tempo there: they count no
    // level, and its confident grid stays.
    let burst = [1_810.0, 2_010.0, 2_220.0, 2_420.0, 2_680.0, 2_880.0, 3_120.0, 3_310.0, 3_560.0, 3_770.0, 3_980.0, 4_160.0, 4_440.0, 4_640.0, 4_900.0];
    let burst: Vec<f64> = [60.0, 1_500.0].into_iter().chain(burst.map(|t| 1_500.0 + (t - 1_500.0) * 1.04)).collect();
    let settled = burst[burst.len() - 1];
    let opening: Vec<_> = burst.into_iter().chain((1..120).map(|k| settled + k as f64 * 441.4)).enumerate()
        .map(|(k, t)| crate::types::Beat { at_ms: t as i64, downbeat: k % 4 == 0, sure: true })
        .collect();
    let remix = TrackAnalysis { intro_beats: opening, intro_grid_source: crate::automix::beats::GRID_CHECKED, ..track(135.9) };
    let (start, by) = at_start(&remix);
    assert!((start.bpm - 135.9).abs() < 0.5 && by == Gridded::Measured && grid_ok(&start), "{} {by:?}", start.bpm);
}

/// An ending that slows over its last bars is left before it slows: two grooves locked together would part there.
#[test]
fn a_slowing_ending_is_left_before_it_slows() {
    let slowing = |k: i64| if k <= 460 { 0.0 } else { (1..=(k - 460)).map(|j| 500.0 * 0.015 * j as f64).sum::<f64>() };
    let mut beats = beats_at(178_000.0, 260_000.0, slowing);
    beats.retain(|x| x.at_ms <= 238_000);
    let slows = 120 + 460 * 500;
    let a = TrackAnalysis { outro_beats: beats, ..track(120.0) };
    let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
    for s in [dj(), AutoMixSettings::default()] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!(p.out_start_ms + p.duration_ms <= slows + 250, "{:?}: ends at {} after it slows at {slows}: {}", s.style, p.out_start_ms + p.duration_ms, p.reason);
    }
}

#[test]
fn a_dj_keeps_a_driving_beat_and_a_sparse_verse_together_only_briefly() {
    let a = profiled(track(128.0), band);
    for bpm in [90.0, 120.0, 128.0] {
        let b = profiled(TrackAnalysis { vocal_start_ms: 750, vocal_end_ms: 190_000, ..track(bpm) }, |i| {
            BarProfile { level_db: -6.0, low_db: -20.0, pulse: 0.1, voice: 1.0, ..band(i) }
        });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.duration_ms > 0 && p.out_fade_end_ms - p.in_heard_ms() <= 6_000, "{p:?}");
        assert!(p.in_start_ms < b.vocal_start_ms && p.out_glide.is_none() && p.tempo_ratio == 1.0, "{p:?}");
        check_skip(&p, &a, &b, 240_000);

        // A bare last line needs the same space when the drums come in.
        let sung = TrackAnalysis { vocal_end_ms: b.silence_end_ms, ..b };
        let p = plan(Some(&sung), Some(&a), 240_000, 240_000, &dj());
        assert!(p.duration_ms > 0 && p.out_fade_end_ms - p.in_heard_ms() <= 6_000, "{p:?}");
        assert_eq!(sung_cut_s(&p, &sung, MixStyle::Dj), 0.0, "{p:?}");
    }
}

#[test]
fn measured_drums_distinguish_a_bare_verse_from_a_singer_over_the_same_beat() {
    let a = TrackAnalysis { tail: listened(0..0), ..profiled(track(128.0), band) };
    let mut b = TrackAnalysis { head: listened(0..Edge::LEVELS), vocal_start_ms: 750, vocal_end_ms: 190_000, ..profiled(track(128.0), band) };
    let play = |b: &TrackAnalysis| plan(Some(&a), Some(b), 240_000, 240_000, &dj());
    let together = play(&b);
    assert!(together.kind.beat_matched() && together.duration_ms > 16_000, "{}", together.reason);
    b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(180);
    let p = play(&b);
    assert!(p.out_fade_end_ms - p.in_heard_ms() <= 6_000 && p.in_start_ms < b.vocal_start_ms, "{p:?}");
}

/// Where one end has no beat a blend runs long at any tempo, the beatless side carrying it, in both styles.
#[test]
fn beatless_ends_blend_at_any_tempo() {
    let pads = |i: usize| if i >= 24 { BarProfile { level_db: -8.0, low_db: -30.0, pulse: 0.1, voice: 0.0, ..Default::default() } } else { band(i) };
    let a = profiled(track(128.0), pads);
    let b = track(170.0);
    for style in [MixStyle::ShortBlend, MixStyle::Dj] {
        let s = AutoMixSettings { max_transition_s: style.longest_s() as f32, style, ..Default::default() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert!(style == MixStyle::Dj || p.kind == TransitionKind::BeatlessBlend, "{style:?}: {}", p.reason);
        assert!(p.out_start_ms + p.in_delay_ms >= a.outro_bars[24].start_ms - 60 && p.out_fade_end_ms - p.in_delay_ms >= 4_000 && p.tempo_ratio == 1.0, "over the pads: {p:?}");
        check_skip(&p, &a, &b, 240_000);
    }
}

/// A beatless opening (a free-time piano, say) under the outgoing song's last line sounds off its beat: no blend
/// lays it under a voice still singing past the first quarter.
#[test]
fn a_beatless_opening_waits_for_the_voice() {
    let piano = |i: usize| if i < 8 { BarProfile { level_db: -6.0, low_db: -20.0, pulse: 0.1, ..band(i) } } else { band(i) };
    let b = profiled(track(170.0), piano);
    let (sung, _) = sung_until(0.5);
    assert!(moves::beatless_blend(&unmatched(&sung, &b, &dj_apart())).is_none());
    let unsung = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 200_000, ..track(128.0) };
    assert!(moves::beatless_blend(&unmatched(&unsung, &b, &dj_apart())).is_some());
}

/// A DJ fade between kicks that are not beat-matched (out of a song sung to its end, which no handover leaves)
/// hands the bass over once, where the fades cross; the short blend's fades keep both, and their level.
#[test]
fn dj_fades_hand_the_bass_over_where_they_cross() {
    let a = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, ..track(128.0) };
    let b = TrackAnalysis { bpm_confidence: 0.2, intro_bpm_confidence: 0.2, ..track(97.0) };
    let mut p = shape_fade(one_grid(Some(&a), Some(&b), FOUR_MINUTES, &dj(), false, "").expect("one of them has a beat"), Some(&a), Some(&b), &dj(), false, dj().max_transition_s as i64 * 1000);
    finish_move(&mut p, Some(&a), Some(&b), FOUR_MINUTES, &dj());
    assert_eq!(p.kind, TransitionKind::MixRampFade, "{}", p.reason);
    let swap = p.bass_swap.expect(&p.reason);
    let cross = (p.in_fade_start_ms.max(p.out_fade_start_ms) + p.in_fade_end_ms.min(p.out_fade_end_ms)) / 2;
    assert!(swap.at_ms < cross && cross < swap.at_ms + swap.len_ms && swap.len_ms <= 1_000, "{p:?}");
    assert!(p.mid_dip.is_none() && p.low_pass.is_none(), "one voice, timbres alike: nothing dipped or swept: {p:?}");
    let smooth = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert!(smooth.kind == TransitionKind::MixRampFade && smooth.bass_swap.is_none(), "{}", smooth.reason);
}

#[test]
fn mixramp_overlaps_the_quiet_ends() {
    let s = AutoMixSettings { max_transition_s: 12.0, match_loudness: true, ..Default::default() };
    let a = TrackAnalysis { bpm: 0.0, outro_bpm: 0.0, silence_end_ms: 230_000, mixramp_end_ms: 226_000, lufs: -8.0, ..track(128.0) };
    let b = TrackAnalysis { bpm: 0.0, intro_bpm: 0.0, silence_start_ms: 1_000, mixramp_start_ms: 3_000, lufs: -14.0, ..track(128.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
    assert_eq!(p.kind, TransitionKind::MixRampFade);
    assert_eq!((p.out_start_ms, p.in_start_ms, p.duration_ms), (224_000, 1_000, 6_000));
    assert_eq!(p.in_fade_end_ms, 2_000, "the incoming fade follows its own ramp");
    assert!(p.low_pass.is_none(), "same key: no low-pass: {p:?}");
    assert_eq!(p.in_gain_db, 6.0, "incoming 6 dB quieter gets 6 dB");
    check_skip(&p, &a, &b, 240_000);

    // An abrupt end into a loud start still shares the last five seconds, the two crossing over all of it:
    // a loud start comes in at once only over a quiet tail.
    let a = TrackAnalysis { bpm: 0.0, outro_bpm: 0.0, silence_end_ms: 240_000, mixramp_end_ms: 240_000, ..track(128.0) };
    let b = TrackAnalysis { bpm: 0.0, intro_bpm: 0.0, silence_start_ms: 0, mixramp_start_ms: 0, ..track(128.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
    assert_eq!((p.duration_ms, p.in_fade_end_ms, p.out_start_ms), (MIN_MIXRAMP_MS, MIN_MIXRAMP_MS, 240_000 - MIN_MIXRAMP_MS));
    let quiet_tail = TrackAnalysis { mixramp_end_ms: 234_000, ..a.clone() };
    let p = plan(Some(&quiet_tail), Some(&b), 240_000, 240_000, &s);
    assert_eq!(p.in_fade_end_ms, MIN_FADE_MS, "over a quiet tail a loud start comes in at once");

    let p = plan(Some(&a), None, 240_000, 240_000, &s);
    assert_eq!(p.kind, TransitionKind::MixRampFade);
    assert_eq!(p.duration_ms, MIN_MIXRAMP_MS);
    assert_eq!(p.in_start_ms, 0);
}

#[test]
fn silence_not_mixed_over() {
    // 40 s of trailing silence and a 25 s silent lead-in are skipped whole.
    let a = TrackAnalysis { silence_end_ms: 200_000, mixramp_end_ms: 198_000, outro_start_ms: 170_000, ..track(128.0) };
    let b = TrackAnalysis {
        silence_start_ms: 25_000,
        mixramp_start_ms: 26_000,
        beat_offset_ms: 25_020.0 % (60_000.0 / 128.0),
        intro_beat_offset_ms: 25_020.0 % (60_000.0 / 128.0),
        intro_end_ms: 25_020 + 15_000,
        ..track(128.0)
    };
    for s in [AutoMixSettings::default(), AutoMixSettings { beat_match: false, ..Default::default() }] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        check_skip(&p, &a, &b, 240_000);
        let swap = if p.bass_swap.is_some() { swap_at(&p) } else { p.duration_ms / 2 };
        assert!(p.out_start_ms + swap <= 200_000 + 500, "{}: {p:?}", p.reason);
        assert!(p.in_start_ms >= 25_000 - 500, "{}: {p:?}", p.reason);
    }
}

#[test]
fn leaves_before_its_end() {
    // A six-bar coda: the swap lands where it begins.
    let bar: f64 = 4.0 * 60_000.0 / 128.0;
    let exit = (120.0 + bar * (((238_500.0 - 120.0) / bar).floor() - 6.0)) as i64;
    let a = TrackAnalysis { exit_ms: exit, ..track(128.0) };
    let b = track(128.0);
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!(((p.out_start_ms + swap_at(&p)) - exit).abs() <= 2, "{}: swap at {}", p.reason, p.out_start_ms + swap_at(&p));
    assert!(p.reason.contains("closing breakdown"), "{}", p.reason);
    assert!((lands(&p, b.intro_end_ms) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
    check_skip(&p, &a, &b, 240_000);
    // A coda too long to skip is played.
    let exit = (120.0 + bar * (((238_500.0 - 120.0) / bar).floor() - 14.0)) as i64;
    let a = TrackAnalysis { exit_ms: exit, ..track(128.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    check_skip(&p, &a, &b, 240_000);
    assert!(p.out_start_ms + swap_at(&p) > exit, "{}", p.reason);

    // Leaves before short hidden track.
    // Song ends at 180 s, 40 s of silence, a 10 s hidden track: mixed at 180 s.
    let bar: f64 = 4.0 * 60_000.0 / 128.0;
    let end = (120.0 + bar * 96.0) as i64; // a downbeat, 180 s
    let a = TrackAnalysis {
        exit_ms: end,
        gap_ms: end,
        gap_end_ms: end + 40_000,
        silence_end_ms: end + 50_000,
        mixramp_end_ms: end + 49_000,
        outro_start_ms: end - (16.0 * bar) as i64,
        ..track(128.0)
    };
    let b = track(128.0);
    for s in [AutoMixSettings::default(), AutoMixSettings { beat_match: false, ..Default::default() }] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        check_skip(&p, &a, &b, 240_000);
        assert!(p.out_start_ms + p.duration_ms <= end + 2_000, "{}: {p:?}", p.reason);
    }
    // 30 s of hidden music is over the cap: played.
    let a = TrackAnalysis { exit_ms: 0, silence_end_ms: end + 70_000, mixramp_end_ms: end + 69_000, ..a };
    let p = plan(Some(&a), Some(&b), 260_000, 240_000, &AutoMixSettings::default());
    check_skip(&p, &a, &b, 260_000);
    assert!(p.out_start_ms > end + 40_000, "{}: {p:?}", p.reason);
}

#[test]
fn far_keys_mix_quick() {
    let a = track(128.0);
    let b = TrackAnalysis { key: camelot(6, false), ..track(128.0) };
    let bar = 4.0 * 60_000.0 / 128.0;
    // Without a pitch-keeping stretch to match the keys (varispeed), both styles: a quick beat-matched mix, never a
    // cut.
    let with = |style| AutoMixSettings { max_transition_s: 40.0, style, keep_pitch: false, ..Default::default() };
    for (style, most) in [(MixStyle::ShortBlend, 5.25), (MixStyle::Dj, 17.25)] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &with(style));
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{style:?}: {}", p.reason);
        assert!(p.duration_ms as f64 <= most * bar + 1.0 && p.reason.contains("keys far apart"), "{style:?}: {}", p.reason);
        check_skip(&p, &a, &b, 240_000);
    }
    // No mix fits (tempos too far apart): the short blend's melt, or a DJ's switch.
    let b = TrackAnalysis { bpm: 150.0, intro_bpm: 150.0, ..b };
    for (style, kind) in [(MixStyle::ShortBlend, TransitionKind::FilterRide), (MixStyle::Dj, TransitionKind::ReverbWash)] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &with(style));
        assert_eq!(p.kind, kind, "{style:?}: {}", p.reason);
    }
}

#[test]
fn dj_fades_the_outgoing_song_over_a_bar_at_least() {
    let bar: f64 = 4.0 * 60_000.0 / 128.0;
    // Leaving on a closing breakdown four bars from the end.
    let end = 120.0 + bar * ((238_500.0 - 120.0) / bar).floor();
    let a = TrackAnalysis { exit_ms: (end - 4.0 * bar) as i64, ..track(128.0) };
    // A drop 16 bars in, the run-up from the first bar: the whole length cap of a short mix (a timbre gap).
    let drop = (120.0 + 16.0 * bar) as i64;
    let dark = TrackAnalysis { outro_centroid: 500.0, ..a.clone() };
    let b = TrackAnalysis { drop_ms: drop, intro_end_ms: drop, ..track(128.0) };
    // And its unsung last bars looped under the run-up: a loop has no end of its own.
    let looped = profiled(sung_until(9.0).0, band);
    for a in [&a, &dark, &looped] {
        let p = plan(Some(a), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!((p.out_fade_end_ms - p.out_fade_start_ms) as f64 >= bar - 1.0, "the outgoing song stops within a bar: {p:?}");
        check_skip(&p, a, &b, 240_000);
    }
}

#[test]
fn dj_brings_the_incoming_instruments_in_before_its_voice() {
    let bar = 4.0 * 60_000.0 / 128.0;
    let a = track(128.0);
    // Sixteen instrumental bars, then the voice; the drop eight bars after that.
    let voice = (120.0 + 16.0 * bar) as i64;
    let b = TrackAnalysis { vocal_start_ms: voice, vocal_end_ms: 200_000, drop_ms: (120.0 + 24.0 * bar) as i64, ..track(128.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!(p.in_start_ms < voice, "it comes in singing: {}", p.reason);
    assert!(lands(&p, voice) >= swap_at(&p) as f64 - 1.0, "its voice comes in under the run-up: {}", p.reason);
    // Sung from its first bar, it comes in all the same.
    let cold = TrackAnalysis { vocal_start_ms: 120, ..b.clone() };
    assert_eq!(plan(Some(&a), Some(&cold), 240_000, 240_000, &dj()).kind, TransitionKind::BeatMatched);
}

#[test]
fn dj_mixes_far_keys_on_the_incoming_instruments() {
    let a = track(128.0);
    // Keys far apart that varispeed cannot match, the voice from the end of the intro: a quick mix, in before the
    // voice.
    let b = TrackAnalysis { key: camelot(6, false), ..track(128.0) };
    let sung = TrackAnalysis { vocal_start_ms: b.intro_end_ms, vocal_end_ms: 200_000, ..b };
    let p = plan(Some(&a), Some(&sung), 240_000, 240_000, &AutoMixSettings { keep_pitch: false, ..dj() });
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!(p.in_start_ms < sung.vocal_start_ms, "it comes in singing: {}", p.reason);
    assert!(lands(&p, sung.vocal_start_ms) >= swap_at(&p) as f64 - 1.0, "its voice comes in under the run-up: {}", p.reason);
    check_skip(&p, &a, &sung, 240_000);
}

#[test]
fn beat_matched_mixes_bring_the_incoming_song_in_over_a_bar() {
    let bar = 4.0 * 60_000.0 / 128.0;
    // Every singing layout of the two ends: the outgoing voice ending 0 to 8 bars from the end, the incoming one
    // starting 0 to 16 bars in.
    for out_bars in 0..=8 {
        let (a, _) = sung_until(out_bars as f64);
        for in_bars in [0, 1, 2, 4, 8, 16] {
            let b = TrackAnalysis { vocal_start_ms: (120.0 + in_bars as f64 * bar) as i64, vocal_end_ms: 200_000, ..track(128.0) };
            for s in [dj(), AutoMixSettings { max_transition_s: 40.0, ..Default::default() }] {
                let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
                if p.kind == TransitionKind::BeatMatched {
                    let rise = (p.in_fade_end_ms - p.in_fade_start_ms) as f64;
                    assert!(rise >= bar - 1.0, "{:?}, sung to {out_bars} bars from the end, from bar {in_bars}: in over {rise} ms: {}", s.style, p.reason);
                }
            }
        }
    }
}

#[test]
fn a_singer_can_finish_the_line_after_the_band_fades() {
    // The drums leave at 224 s and the mix drops at 231 s. The last
    // syllables straddle two bars, each with less than a beat of voice.
    let mut a = TrackAnalysis {
        vocal_start_ms: 10_000, vocal_end_ms: 237_000, exit_ms: 224_000, mixramp_end_ms: 231_000,
        outro_bars: [232_000, 234_000, 236_000].map(|start_ms| BarProfile {
            start_ms, voice: 0.18, level_db: -16.0, ..Default::default()
        }).to_vec(),
        ..track(120.0)
    };
    let settings = AutoMixSettings { max_transition_s: 6.0, ..Default::default() };
    for grid in [true, false] {
        if !grid {
            a.bpm_confidence = 0.0;
            a.outro_bpm_confidence = 0.0;
        }
        let p = plan(Some(&a), None, a.duration_ms, 240_000, &settings);
        assert!(p.out_start_ms + p.out_fade_start_ms >= a.vocal_end_ms, "{p:?}");
        assert!(p.out_start_ms as f64 + p.out_held_ms() <= a.silence_end_ms as f64, "{p:?}");
        assert!(p.duration_ms <= 6_000, "{p:?}");
    }
    a.outro_bars.iter_mut().for_each(|b| b.voice = 0.0);
    let ring = plan(Some(&a), None, a.duration_ms, 240_000, &settings);
    assert!(ring.out_start_ms + ring.duration_ms <= a.mixramp_end_ms, "{ring:?}");
    // An earlier drum exit would skip more than the allowed 15 seconds.
    a.exit_ms = 222_000;
    let long = plan(Some(&a), None, a.duration_ms, 240_000, &settings);
    assert!(long.out_start_ms + long.duration_ms >= a.silence_end_ms - MAX_SKIP_MS, "{long:?}");
}

#[test]
fn a_release_in_the_reverb_still_holds_the_audible_line() {
    let a = TrackAnalysis {
        vocal_start_ms: 10_000, vocal_end_ms: 238_500,
        outro_bars: vec![crate::types::BarProfile { start_ms: 234_000, voice: 0.9, ..Default::default() }],
        ..track(120.0)
    };
    // The aligned fade would finish at 234 s. The last line is still
    // audible to 236 s. There is no full bar after its estimated end.
    let fade = |max_len| {
        let mut p = blank(TransitionKind::MixRampFade, 228_000, 0, 6_000, String::new());
        hold_through_line(&mut p, Some(&a), None, &AutoMixSettings::default(), max_len, a.vocal_end_ms);
        p
    };
    let p = fade(12_000);
    assert_eq!(p.out_start_ms + p.out_fade_start_ms, a.mixramp_end_ms);
    assert_eq!(p.out_start_ms + p.out_fade_end_ms, a.mixramp_end_ms + MIN_FADE_MS);
    assert!(p.out_start_ms + p.duration_ms <= a.silence_end_ms);
    let capped = fade(6_500);
    assert_eq!(capped.duration_ms, 6_500);
    assert!(capped.out_fade_end_ms <= capped.duration_ms);
}

#[test]
fn dj_hands_over_after_the_last_line() {
    // A closing breakdown of seven bars, the voice running a bar into it; the next song without a grid, so a
    // handover on the outgoing downbeats: in the breakdown after the line, not over the line.
    let bar: f64 = 4.0 * 60_000.0 / 128.0;
    let end = 120.0 + bar * ((238_500.0 - 120.0) / bar).floor();
    let exit = (end - 7.0 * bar) as i64;
    let vocal_end = (end - 6.0 * bar) as i64;
    let a = TrackAnalysis { exit_ms: exit, vocal_start_ms: 10_000, vocal_end_ms: vocal_end, ..track(128.0) };
    let b = TrackAnalysis { bpm_confidence: 0.1, intro_bpm_confidence: 0.1, ..track(128.0) };
    for s in [dj(), after(TransitionKind::FilterRide)] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert!(matches!(p.kind, TransitionKind::ReverbWash | TransitionKind::EchoOut), "{}", p.reason);
        let from = p.out_start_ms + p.out_fade_start_ms;
        assert!(from >= vocal_end - 1, "{:?} over the singing: {}", p.kind, p.reason);
        check_skip(&p, &a, &b, 240_000);
    }
}

/// A fade out of a song singing near its end holds it whole until the line ends, lengthened for it within the
/// longest mix, the incoming voice band cut until then, and falls over a bar at least. A DJ lets the line finish too;
/// The short blend may glow out after it.
#[test]
fn fades_hold_through_the_last_line() {
    let bar = 4.0 * 60_000.0 / 128.0;
    let (a, vocal_end) = sung_until(1.5);
    let gridless = |t: TrackAnalysis| TrackAnalysis { bpm_confidence: 0.1, intro_bpm_confidence: 0.1, outro_bpm_confidence: 0.1, ..t };
    // Tempos too far apart to mix, no grid on the incoming song, or none on either.
    let slow = TrackAnalysis { bpm: 95.0, intro_bpm: 95.0, ..track(95.0) };
    let pairs = [(a.clone(), slow), (a.clone(), gridless(track(128.0))), (gridless(a), gridless(track(128.0)))];
    for (a, b) in &pairs {
        let p = plan(Some(a), Some(b), 240_000, 240_000, &dj_apart());
        assert!(p.out_start_ms + p.out_fade_start_ms >= vocal_end - 1 && p.out_start_ms + p.out_fade_end_ms <= 240_000, "{p:?}");
        let p = plan(Some(a), Some(b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() });
        if p.kind == TransitionKind::ReverbWash {
            assert!(p.out_start_ms + p.out_fade_start_ms >= vocal_end, "glows out over the singing: {}", p.reason);
            continue;
        }
        assert_eq!(p.kind, TransitionKind::MixRampFade, "{}", p.reason);
        let held_to = vocal_end - p.out_start_ms;
        assert!(p.out_fade_start_ms >= held_to - 1, "falls at {} of {held_to}: {}", p.out_fade_start_ms, p.reason);
        assert!((p.out_fade_end_ms - p.out_fade_start_ms) as f64 >= bar - 1.0, "{p:?}");
        assert!(p.vocal_duck.is_some_and(|d| d.until_ms >= p.out_fade_start_ms), "{p:?}");
        check_skip(&p, a, b, 240_000);
    }
}

#[test]
fn a_short_fade_can_leave_the_grid_to_finish_a_timed_line() {
    check_last_word(0);
}

#[test]
fn a_timed_word_can_end_in_the_first_quiet_block() {
    check_last_word(60);
}

fn check_last_word(past_trim: i64) {
    let mut a = TrackAnalysis { mixramp_end_ms: 238_300, ..track(180.0) };
    let last = a.silence_end_ms + past_trim;
    a.apply_vocals(crate::automix::VocalPhrases::Timed(vec![
        crate::types::VocalSpan { start_ms: 10_000, end_ms: 12_000 },
        crate::types::VocalSpan { start_ms: last - 1_800, end_ms: last },
    ]));
    let b = track(126.0);
    for style in [MixStyle::ShortBlend, MixStyle::Dj] {
        let s = AutoMixSettings { style, filter_effects: false, max_transition_s: 6.0, ..Default::default() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert!(p.out_start_ms + p.out_fade_end_ms >= last, "{style:?}: {p:?}");
        assert!(p.duration_ms <= 6_000);

        // A cached analysis can run a little longer than the stream being played.
        let shorter = last - 1_500;
        let p = plan(Some(&a), Some(&b), shorter, 240_000, &s);
        assert_eq!(p.out_start_ms + p.out_fade_end_ms, shorter, "{style:?}: {p:?}");
    }
}

/// A line sung on past where a plain fade would end (the song turning quiet under it) holds the fade until it is
/// sung, the fade lengthened for it, then falls over a bar.
#[test]
fn a_fade_waits_for_a_line_sung_past_it() {
    let bar = 4.0 * 60_000.0 / 128.0;
    let (a, vocal_end) = sung_until(2.0);
    let a = TrackAnalysis { mixramp_end_ms: vocal_end - (2.0 * bar) as i64, ..a };
    let b = TrackAnalysis { bpm: 95.0, intro_bpm: 95.0, ..track(95.0) };
    for style in [MixStyle::ShortBlend, MixStyle::Dj] {
        let s = AutoMixSettings { style, filter_effects: false, max_transition_s: 30.0, max_tempo_change_pct: 0.999 * style.tempo_pct(), ..Default::default() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::MixRampFade, "{style:?}: {}", p.reason);
        assert!(p.out_start_ms + p.out_fade_start_ms >= vocal_end - 1, "{style:?} falls over the line: {p:?}");
        assert!((p.out_fade_end_ms - p.out_fade_start_ms) as f64 >= bar - 1.0, "{style:?}: {p:?}");
        check_skip(&p, &a, &b, 240_000);
    }
}

/// A fade between clashing keys darkens the outgoing song. Held through a line sung past the fade, it darkens over
/// its fall: the sweep still runs forward.
#[test]
fn a_held_fade_darkens_as_it_falls() {
    let bar = 4.0 * 60_000.0 / 128.0;
    let (a, vocal_end) = sung_until(2.0);
    let a = TrackAnalysis { mixramp_end_ms: vocal_end - (2.0 * bar) as i64, ..a };
    let b = TrackAnalysis { bpm: 95.0, intro_bpm: 95.0, key: camelot(6, false), ..track(95.0) };
    let s = AutoMixSettings { max_transition_s: 30.0, max_tempo_change_pct: 0.999 * MixStyle::ShortBlend.tempo_pct(), ..Default::default() };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
    let lp = p.low_pass.expect(&p.reason);
    assert_eq!(p.kind, TransitionKind::MixRampFade, "{}", p.reason);
    assert!(lp.start_ms >= p.out_fade_start_ms && lp.end_ms > lp.start_ms, "{p:?}");
    assert_eq!(lp.end_ms, p.out_fade_end_ms, "dark once it is gone: {p:?}");
}

/// A song that stops cold, its last hit ringing out, ends on its stop: a mix that cannot blend starts the next
/// song there under the ring-out instead of fading the bars before it. The last hit glows into a reverb from a beat
/// before the stop, the song itself gone a bar after it, dry again right after a glow.
#[test]
fn a_song_that_stops_ends_on_its_stop() {
    let beat: f64 = 60_000.0 / 128.0;
    let stop = (120.0 + 500.0 * beat) as i64;
    // Its ring-out found as a closing breakdown, or its stop alone (too short a ring for a bar of it), the last
    // word ending on it; and its stop a second before its file ends, too little ring for the glow's reverb.
    let rung = TrackAnalysis { exit_ms: stop, ..track(128.0) };
    let cold = TrackAnalysis { stop_ms: stop, vocal_start_ms: 20_000, vocal_end_ms: stop + 100, ..track(128.0) };
    let end = stop + 1000;
    let clipped = TrackAnalysis { duration_ms: end, silence_end_ms: end, mixramp_end_ms: stop + 800, ..cold.clone() };
    let far_tempo = track(150.0);
    let far_keys = TrackAnalysis { key: camelot(6, false), ..far_tempo.clone() };
    let glow = beat.round() as i64;
    for (style, previous, lead) in [(MixStyle::ShortBlend, None, glow), (MixStyle::ShortBlend, Some(TransitionKind::ReverbWash), 0)] {
        let songs = [(&rung, 240_000), (&cold, 240_000), (&clipped, end)];
        for ((b, beat_match), (a, out_dur)) in [(&far_tempo, true), (&far_keys, true), (&far_tempo, false), (&far_keys, false)].into_iter().flat_map(|x| songs.map(|a| (x, a))) {
            let s = AutoMixSettings { max_transition_s: 40.0, style, beat_match, previous, ..Default::default() };
            let p = plan(Some(a), Some(b), out_dur, 240_000, &s);
            let kind = if lead > 0 { TransitionKind::ReverbWash } else { TransitionKind::MixRampFade };
            assert_eq!((p.kind, p.out_start_ms + lead, p.in_start_ms, p.in_delay_ms), (kind, stop, b.silence_start_ms, lead), "{style:?}: {p:?}");
            assert!(p.in_fade_end_ms - p.in_fade_start_ms <= MIN_FADE_MS && p.low_pass.is_none(), "the next song comes in at once: {p:?}");
            assert_eq!(p.out_fade_start_ms, lead, "the hit is heard whole: {p:?}");
            assert_eq!(p.reverb.map(|r| r.send.end_ms), (lead > 0).then_some(2 * lead), "{p:?}");
            let ring = a.silence_end_ms - stop;
            let falls = if lead > 0 { lead + (4.0 * beat).round().min(ring as f64) as i64 } else { p.duration_ms };
            assert_eq!(p.out_fade_end_ms, falls, "{p:?}");
            assert!(p.out_tail.is_none(), "the glow carries it on, the song not played out under it: {p:?}");
            // The ring-out heard to its end, the song's own or the reverb's after it; of the song nothing past it.
            let rings = p.reverb.map_or(0, |r| r.send.end_ms + (r.decay_s * 500.0) as i64);
            assert_eq!(p.duration_ms, (lead + ring).max(rings), "the ring-out is heard to its end: {p:?}");
            assert!(p.out_start_ms as f64 + p.out_held_ms() <= a.silence_end_ms as f64 + 0.5, "{p:?}");
            check_skip(&p, a, b, out_dur);
        }
    }
}

#[test]
fn a_stop_fits_the_whole_send_inside_the_transition_limit() {
    let a = TrackAnalysis { stop_ms: 235_000, ..track(120.0) };
    let b = track(160.0);
    for max_transition_s in [0.3, 1.0, 4.0, 4.5, 6.0] {
        let s = AutoMixSettings { max_transition_s, ..Default::default() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert!(p.duration_ms <= (max_transition_s * 1000.0) as i64, "{p:?}");
        assert_eq!(p.out_start_ms + p.in_delay_ms, a.stop_ms, "{p:?}");
        assert!(p.in_fade_end_ms <= p.duration_ms);
    }
}

/// Sung up to its stop, its beats held only well before it: a beat-matched mix there lets the singing go under the
/// next song, so the song ends on its stop instead; its beats held to the end, or to a bar before it (a word or two
/// let go), the mix is beat-matched.
#[test]
fn singing_cut_short_gives_way_to_the_stop() {
    let beat: f64 = 60_000.0 / 128.0;
    let bar = 4.0 * beat;
    let stop = (120.0 + 500.0 * beat) as i64;
    let held = TrackAnalysis { stop_ms: stop, vocal_start_ms: 20_000, vocal_end_ms: stop + 100, ..track(128.0) };
    let held_to = |bars: f64| TrackAnalysis { outro_grid_from_ms: stop - (40.0 * bar) as i64, outro_grid_to_ms: stop - (bars * bar) as i64, ..held.clone() };
    let (close, early) = (held_to(1.0), held_to(4.0));
    let b = track(128.0);
    for style in [MixStyle::Dj, MixStyle::ShortBlend] {
        let s = AutoMixSettings { style, max_transition_s: 40.0, max_tempo_change_pct: style.tempo_pct(), ..dj() };
        for a in [&held, &close] {
            let p = plan(Some(a), Some(&b), 240_000, 240_000, &s);
            assert!(p.kind.beat_matched(), "{style:?}: {}", p.reason);
        }
        let p = plan(Some(&early), Some(&b), 240_000, 240_000, &s);
        // A DJ makes something of its end instead.
        let on_stop = (p.kind, p.out_start_ms + beat.round() as i64) == (TransitionKind::ReverbWash, stop);
        assert_eq!(on_stop, style == MixStyle::ShortBlend, "{style:?}: {}", p.reason);
    }
}

/// A stop with no ring to start the next song under (a cut, shorter than a bar): a DJ lets the song finish and switches.
/// Without effects the next one comes in on that stop rather than over a fade of its last bars.
#[test]
fn a_cut_stop_is_switched_off() {
    let beat: f64 = 60_000.0 / 128.0;
    let stop = (120.0 + 500.0 * beat) as i64;
    let a = TrackAnalysis { stop_ms: stop, mixramp_end_ms: stop + 300, silence_end_ms: stop + 600, ..track(128.0) };
    let b = track(150.0);
    let unlocked = AutoMixSettings { beat_match: false, ..dj() };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &unlocked);
    assert!(p.reason.starts_with("switch"), "{}", p.reason);
    assert!(p.out_start_ms + p.in_delay_ms >= stop, "{p:?}");
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { filter_effects: false, ..unlocked });
    assert_eq!((p.kind, p.out_start_ms), (TransitionKind::MixRampFade, stop), "{}", p.reason);
    assert!(p.reason.starts_with("on its stop"), "{}", p.reason);
}

/// A song that stops cold is never heard faintly past its stop under the next one: a fade it stops under ends on
/// the stop, and an ending played out there at the latest, still heard up to it; the short blend's fades as well.
#[test]
fn a_stop_is_not_heard_under_the_next_song() {
    let bar = 4.0 * 60_000.0 / 128.0;
    let to = 228_000;
    let free = TrackAnalysis { outro_grid_from_ms: to - (24.0 * bar) as i64, outro_grid_to_ms: to, ..track(128.0) };
    let b = track(128.0);
    let smooth = AutoMixSettings { style: MixStyle::ShortBlend, max_transition_s: 12.0, max_tempo_change_pct: MixStyle::ShortBlend.tempo_pct(), ..dj() };
    let p = plan(Some(&free), Some(&b), 240_000, 240_000, &dj());
    let song = |p: &TransitionPlan, wall: i64| p.out_start_ms as f64 + p.out_song_ms(wall as f64);
    let tail = p.out_tail.expect(&p.reason);
    let (fading, fade_end, tail_end) = (song(&p, p.out_fade_start_ms), song(&p, p.out_fade_end_ms), song(&p, tail.end_ms));
    for (stop, in_tail) in [((fading + fade_end) / 2.0, false), ((fade_end + tail_end) / 2.0, true)] {
        let a = TrackAnalysis { stop_ms: stop as i64, ..free.clone() };
        for s in [dj(), smooth.clone()] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            let at = p.wall_of_out_song(a.stop_ms as f64 - p.out_start_ms as f64);
            let silent = p.out_tail.map_or(p.out_fade_end_ms, |t| t.end_ms) as f64;
            assert!(p.out_fade_start_ms as f64 >= at - 1.0 || silent <= at + 1.0, "heard past its stop at {at:.0}: {p:?}");
            if in_tail && s.style == MixStyle::Dj {
                assert!(p.out_tail.is_some_and(|t| (t.end_ms as f64 - at).abs() <= 1.0), "played out to its stop at {at:.0}: {p:?}");
            }
        }
    }
}

/// Sung to its end, into a song too far off in tempo to match: the short blend leaves off the last word, which rings into
/// a reverb as the next song rises, or, where the file ends on the word, throws the last line in up to a bar early;
/// after a glow the next song rises from below under the last line instead, low-passed, and has the bass before the
/// outgoing song falls. A DJ leaves off the last word as well.
#[test]
fn sung_endings_glow_or_rise_off_the_last_word() {
    let beat: f64 = 60_000.0 / 128.0;
    let stop = 120.0 + 480.0 * beat;
    let ring_out = |at: f64| -> Vec<BarProfile> {
        (0..64).map(|i| {
            let start = at - 48.0 * 4.0 * beat + i as f64 * 4.0 * beat;
            BarProfile { start_ms: start as i64, level_db: if start < at { 0.0 } else { -24.0 }, low_db: 0.0, pulse: 1.0, voice: if start < at { 1.0 } else { 0.0 }, change: 0.0, ..BarProfile::default() }
        }).collect()
    };
    let to_stop = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: stop as i64, outro_bars: ring_out(stop), ..track(128.0) };
    let to_end = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 239_900, silence_end_ms: 240_000, outro_bars: ring_out(240_000.0), ..track(128.0) };
    let b = track(170.0);
    for (a, cross) in [(&to_stop, stop), (&to_end, 240_000.0 - 3.0 * beat)] {
        let smooth = AutoMixSettings { max_transition_s: 40.0, ..Default::default() };
        let p = plan(Some(a), Some(&b), 240_000, 240_000, &smooth);
        assert!(p.kind == TransitionKind::ReverbWash && p.reason.contains("off its last word"), "{}", p.reason);
        let at = p.out_start_ms as f64 + p.out_fade_start_ms as f64;
        assert!((at - cross).abs() <= 1.0 && a.vocal_end_ms as f64 - at <= 4.0 * beat, "{p:?}");
        assert_eq!((p.in_fade_start_ms, p.in_fade_end_ms), (p.out_fade_start_ms, p.out_fade_end_ms), "one crossing");
        let send = p.reverb.expect(&p.reason).send;
        assert!(p.out_start_ms + send.end_ms >= a.vocal_end_ms, "{p:?}");
        assert!(send.start_ms <= p.out_fade_start_ms - (2.0 * beat) as i64 && p.out_start_ms as f64 + p.out_held_ms() <= 240_000.0, "{p:?}");
        let r = plan(Some(a), Some(&b), 240_000, 240_000, &AutoMixSettings { previous: Some(TransitionKind::ReverbWash), ..smooth });
        assert!(r.kind == TransitionKind::FilterRide && r.reason.starts_with("rise"), "{}", r.reason);
        let off = AutoMixSettings { previous: Some(TransitionKind::ReverbWash), bass_swap: false, ..smooth };
        let plain = plan(Some(a), Some(&b), 240_000, 240_000, &off);
        assert!(plain.bass_swap.is_none() && plain.in_low_pass.is_some());
        let (lp, swap) = (r.in_low_pass.expect(&r.reason), r.bass_swap.expect(&r.reason));
        assert!(lp.from_hz <= 300.0 && lp.start_ms == 0 && lp.end_ms == r.duration_ms, "{r:?}");
        assert!(r.in_fade_end_ms <= r.out_fade_start_ms && swap.at_ms + swap.len_ms <= r.out_fade_start_ms, "{r:?}");
        assert!((r.out_start_ms as f64 + r.out_fade_start_ms as f64 - cross).abs() <= 1.0, "{r:?}");
        assert!(r.out_start_ms + r.out_fade_end_ms >= a.vocal_end_ms, "{r:?}");
        check_skip(&p, a, &b, 240_000);
        check_skip(&r, a, &b, 240_000);
        // DJ leaves at the last word too, the song's part of it inside the song.
        let d = plan(Some(a), Some(&b), 240_000, 240_000, &dj_apart());
        let left = d.out_start_ms + d.in_delay_ms;
        assert!(left as f64 >= cross - beat && d.out_start_ms + d.out_fade_end_ms <= 240_000, "{left} for {cross}: {d:?}");
        check_skip(&d, a, &b, 240_000);
    }
    // The fall ends a beat before the file does. When we know
    // the singer is still there, neither crossing can fit.
    let mut timed = to_end;
    timed.vocals.push(crate::types::VocalSpan { start_ms: 238_000, end_ms: timed.vocal_end_ms });
    let room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
    let pair = Pair { a: &timed, b: Some(&b), room, s: &AutoMixSettings::default(), why_not: "" };
    assert!(moves::afterglow(&pair).is_none());
    assert!(moves::rise(&pair).is_none());
    let p = plan(Some(&timed), Some(&b), 240_000, 240_000, pair.s);
    assert!(p.out_start_ms + p.out_fade_end_ms >= timed.vocal_end_ms, "{p:?}");
}

/// The bass changes hands in a sixteenth only as a DJ mix lands on a drop; elsewhere the two basses blend, over
/// two bars in a DJ mix of one key, a bar in the short blend.
#[test]
fn bass_swaps_are_quick_only_into_a_drop() {
    let beat: f64 = 60_000.0 / 128.0;
    let a = track(128.0);
    let drop = TrackAnalysis { drop_ms: (120.0 + 32.0 * beat) as i64, ..track(128.0) };
    let smooth = AutoMixSettings { max_transition_s: 40.0, ..Default::default() };
    for (b, s, len) in [(&drop, dj(), beat / 4.0), (&a, dj(), beat), (&drop, smooth.clone(), 4.0 * beat), (&a, smooth, 4.0 * beat)] {
        let p = plan(Some(&a), Some(b), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert_eq!(p.bass_swap.expect(&p.reason).len_ms, len.round() as i64, "{:?}: {}", s.style, p.reason);
    }
}

/// An echo-out repeats the outgoing song's last beat: over a sung line that is a stutter. It is never planned over
/// a sung ending, whatever else fails.
#[test]
fn sung_endings_never_echo() {
    let sung = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, ..track(128.0) };
    let far = TrackAnalysis { key: camelot(6, false), ..track(128.0) };
    for style in [MixStyle::ShortBlend, MixStyle::Dj] {
        for (out, inc) in [(sung.clone(), far.clone()), (sung.clone(), TrackAnalysis { vocal_start_ms: 120, vocal_end_ms: 200_000, ..far.clone() }), (sung.clone(), TrackAnalysis { bpm: 150.0, intro_bpm: 150.0, ..far.clone() })] {
            for filter_effects in [true, false] {
                let s = AutoMixSettings { max_transition_s: 40.0, filter_effects, style, ..Default::default() };
                let p = plan(Some(&out), Some(&inc), 240_000, 240_000, &s);
                assert!(p.kind != TransitionKind::EchoOut && p.echo.is_none(), "{style:?}: {}", p.reason);
            }
        }
    }
}

/// Sung to its end into a song that starts singing eight bars before its drop (as Nobody's Listening into High
/// Waters): neither style lays one voice under the other for more than a bar, though a long run-up into the drop
/// would.
#[test]
fn two_voices_meet_for_a_bar_at_most() {
    let bar = 4.0 * 60_000.0 / 128.0;
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_500, ..track(128.0) });
    let drop = (120.0 + 16.0 * bar) as i64;
    let b = TrackAnalysis { drop_ms: drop, intro_end_ms: drop, vocal_start_ms: (120.0 + 8.0 * bar) as i64, vocal_end_ms: 200_000, ..track(128.0) };
    let b = sung_bars(b);
    for s in [AutoMixSettings { max_transition_s: 40.0, ..Default::default() }, dj()] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        let out_sung = (a.vocal_end_ms - p.out_start_ms).clamp(0, p.duration_ms) as f64;
        let in_sung = (((b.vocal_start_ms - p.in_start_ms) as f64 / p.tempo_ratio).max(0.0) + p.in_loop.map_or(0.0, |l| (l.ms * l.repeats as i64) as f64)).min(p.duration_ms as f64);
        // A singer held back is not one of two.
        let in_sung = in_sung.max(p.held_back.map_or(0.0, |h| h.at_ms as f64));
        assert!(out_sung - in_sung <= bar + 1.0, "{:?}: {:.0} ms of both singing: {}", s.style, out_sung - in_sung, p.reason);
        check_skip(&p, &a, &b, 240_000);
    }
}

/// The outgoing song gives up its highs, its bass and its place only to a next song that is loud enough to fill it.
/// Under a quiet intro those effects left seven seconds without highs or bass, and sounded muffled.
#[test]
fn nothing_is_taken_that_the_next_song_does_not_put_back() {
    let edge = |level: u8| Edge { levels: vec![level; Edge::LEVELS], bass_percent: vec![60; Edge::LEVELS], ..Edge::default() };
    let a = TrackAnalysis { tail: Some(edge(24)), lufs: -12.0, ..profiled(track(169.0), band) };
    let next = |level: u8| {
        let mut head = edge(24);
        head.levels[..120].fill(level);
        TrackAnalysis { head: Some(head), lufs: -12.0, key: camelot(5, false), ..profiled(track(168.0), band) }
    };
    let (loud, quiet) = (next(24), next(56));
    let p = plan(Some(&a), Some(&loud), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && p.bass_swap.is_some() && (p.low_pass.is_some() || p.high_pass.is_some()), "the effects it has otherwise: {p:?}");
    for s in [dj(), AutoMixSettings::default()] {
        let p = plan(Some(&a), Some(&quiet), 240_000, 240_000, &s);
        // Until the next song is up, 24 s into it.
        let up = p.wall_of_in_song((24_000 - p.in_start_ms) as f64) as i64 - 1_000;
        assert!(p.out_eq.is_none() && p.noise.is_none() && p.high_pass.is_none_or(|h| h.end_ms >= up), "{p:?}");
        assert!(p.low_pass.is_none_or(|l| l.start_ms >= up.min(p.out_fade_start_ms)) && p.bass_swap.is_none_or(|b| b.at_ms + b.len_ms >= up.min(p.out_fade_start_ms)), "{p:?}");
    }
}

/// At 170 BPM a bar is 1.4 seconds: what an effect does over a bar or two is heard as an edge there. Whatever the
/// tempo, no filter runs faster than [`SWEEP_OCTAVES`].
#[test]
fn effects_take_their_time_at_any_tempo() {
    let heard = |hz: f32| hz.clamp(SWEEP_HEARD_HZ.0, SWEEP_HEARD_HZ.1);
    let mut filters = 0;
    for (out, inc) in [(90.0, 92.0), (128.0, 128.0), (128.0, 160.0), (174.0, 172.0), (174.0, 120.0), (200.0, 198.0)] {
        for key in [0, 1, 5] {
            let sung = |t: TrackAnalysis, on: bool| if on { TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 236_000, ..t } } else { t };
            for (sing_a, sing_b, drop) in [(false, false, 0), (true, false, 0), (true, true, 0), (false, false, 30_000)] {
                let a = profiled(sung(track(out), sing_a), band);
                let b = profiled(TrackAnalysis { key: camelot(key, false), drop_ms: drop, ..sung(track(inc), sing_b) }, band);
                for s in [dj_apart(), AutoMixSettings::default()] {
                    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
                    if matches!(p.kind, TransitionKind::EchoOut | TransitionKind::FilterOut | TransitionKind::Brake | TransitionKind::LoopRamp) {
                        continue;
                    }
                    for f in [p.low_pass, p.high_pass, p.in_low_pass, p.in_high_pass].into_iter().flatten() {
                        let speed = (heard(f.to_hz) / heard(f.from_hz)).log2().abs() * 1000.0 / (f.end_ms - f.start_ms).max(1) as f32;
                        assert!(speed <= SWEEP_OCTAVES + 0.02, "{speed:.2} octaves a second, {out} into {inc}: {f:?} in {}", p.reason);
                        filters += 1;
                    }
                }
            }
        }
    }
    assert!(filters > 60, "only {filters} filters to check");
}

#[test]
fn vocal_notes_follow_the_finished_cues_even_if_the_filter_changes() {
    use crate::types::{HeldBack, Part};
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 234_000, ..track(120.0) });
    let b = sung_bars(TrackAnalysis { vocal_start_ms: 500, vocal_end_ms: 100_000, ..track(120.0) });
    let mut p = blank(TransitionKind::BeatMatched, 230_000, 0, 6_000, "on a phrase line".into());
    separate_in_fade(&mut p, &dj(), true);
    p.reason += ", same key";
    let note = |mut m: TransitionPlan| {
        let before = m.clone();
        describe_voices(&mut m, Some((&a, &b)));
        assert_eq!(m, TransitionPlan { reason: m.reason.clone(), ..before });
        m.reason
    };
    assert_eq!(note(p.clone()), "on a phrase line, vocals overlap, same key");
    p.vocal_duck = None;
    assert_eq!(note(p.clone()), "on a phrase line, vocals overlap, same key");
    let held = HeldBack { part: Part::Voice, from_ms: 0, at_ms: 4_000, db: -60.0 };
    assert_eq!(note(TransitionPlan { held_back: Some(held), ..p.clone() }), "on a phrase line, same key");
    assert_eq!(note(TransitionPlan { out_unsung_from_ms: Some(230_000), ..p.clone() }), "on a phrase line, same key");
    p.in_delay_ms = 4_000;
    assert_eq!(note(p), "on a phrase line, same key");
}

#[test]
fn filters_reduce_competing_vocals_and_gaps_shorten() {
    // Both sing: a short beat-matched mix, incoming voice ducked until the swap, outgoing thinned after it.
    let sung = |t: TrackAnalysis| TrackAnalysis { vocal_start_ms: 120, vocal_end_ms: 238_500, ..t };
    let (a, b) = (sung(track(128.0)), sung(track(128.0)));
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!(!p.reason.contains("voices kept apart"), "{}", p.reason);
    assert_eq!(p.reason.matches(VOCALS_OVERLAP).count(), 1, "{}", p.reason);
    assert!(p.duration_ms as f64 <= 8.25 * 4.0 * 60_000.0 / 128.0 + 1.0, "{}", p.reason);
    let swap = swap_at(&p);
    assert!(swap > 0 && p.duration_ms - swap >= (60_000.0f64 / 128.0) as i64, "{}", p.reason);
    let d = p.vocal_duck.expect(&p.reason);
    assert_eq!((d.until_ms, d.db), (swap, VOCAL_DUCK_DB), "{}", p.reason);
    assert!(d.release_ms > 0 && d.release_ms <= swap);
    let h = p.high_pass.expect(&p.reason);
    assert_eq!((h.start_ms, h.end_ms), (swap, p.duration_ms), "{}", p.reason);
    assert!(h.to_hz > h.from_hz && h.to_hz <= VOCAL_HP_TO_HZ, "as far as there is time: {h:?}");
    check_skip(&p, &a, &b, 240_000);
    // Filters off: a short mix, nothing to keep the voices apart.
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { filter_effects: false, ..Default::default() });
    assert_eq!((p.kind, p.vocal_duck), (TransitionKind::BeatMatched, None), "{}", p.reason);
    assert!(p.reason.contains("vocals overlap"), "{}", p.reason);
    let p = plan(Some(&track(128.0)), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!((p.vocal_duck, p.high_pass), (None, None), "{}", p.reason);
    // No grid: a fade, the outgoing song (sung to its end) held whole, the incoming voice ducked until it falls.
    let (a, b) = (TrackAnalysis { bpm: 0.0, outro_bpm: 0.0, ..a }, TrackAnalysis { bpm: 0.0, intro_bpm: 0.0, ..b });
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.kind, TransitionKind::MixRampFade, "{}", p.reason);
    assert!(p.out_fade_start_ms > p.duration_ms / 2, "{}", p.reason);
    assert_eq!(p.vocal_duck.map(|d| d.until_ms), Some(p.out_fade_start_ms), "{}", p.reason);
    assert!(!p.reason.contains("voices kept apart"), "{}", p.reason);
    // Only one sings: the incoming voice is ducked under the outgoing line all the same.
    let p = plan(Some(&a), Some(&TrackAnalysis { vocal_end_ms: 0, ..b }), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.vocal_duck.map(|d| d.until_ms), Some(p.out_fade_start_ms), "{}", p.reason);
    // Loudness gap: short, unless the songs are leveled anyway.
    let b = TrackAnalysis { lufs: -2.0, ..track(128.0) };
    let long = AutoMixSettings { max_transition_s: 40.0, ..Default::default() };
    let leveled = plan(Some(&track(128.0)), Some(&b), 240_000, 240_000, &long);
    let p = plan(Some(&track(128.0)), Some(&b), 240_000, 240_000, &AutoMixSettings { match_loudness: true, ..long });
    assert!(leveled.duration_ms > p.duration_ms, "{}", leveled.reason);
    assert_eq!(p.kind, TransitionKind::BeatMatched);
    assert!(p.duration_ms as f64 <= 8.25 * 4.0 * 60_000.0 / 128.0 + 1.0, "{}", p.reason);
    // Timbre mismatch: short.
    let b = TrackAnalysis { intro_centroid: 5000.0, ..track(128.0) };
    let p = plan(Some(&track(128.0)), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() });
    assert_eq!(p.kind, TransitionKind::BeatMatched);
    assert!(p.duration_ms as f64 <= 8.25 * 4.0 * 60_000.0 / 128.0 + 1.0, "{}", p.reason);
}

/// A song in four whose first `quiet` bars play 12 dB under the rest, its drop after them.
fn quiet_opening(quiet: i64) -> TrackAnalysis {
    let t = track(128.0);
    let bar = bar_ms(&t);
    let bars = (0..32).map(|i| crate::types::BarProfile {
        start_ms: (120.0 + i as f64 * bar).round() as i64, level_db: if i < quiet { -12.0 } else { 0.0 }, pulse: 1.0, ..Default::default()
    }).collect();
    TrackAnalysis { intro_bars: bars, drop_ms: (120.0 + quiet as f64 * bar).round() as i64, intro_end_ms: (120.0 + quiet as f64 * bar).round() as i64, ..t }
}

/// A quiet opening is turned up to be heard beside the old song, up to the drop, and never over it. The old one makes
/// the rest of the room, and never comes back up.
#[test]
fn a_quiet_opening_is_heard_under_the_old_song() {
    let bar = bar_ms(&track(128.0));
    let edge = |level: &dyn Fn(usize) -> u8| Edge { levels: (0..Edge::LEVELS).map(level).collect(), bass_percent: vec![40; Edge::LEVELS], ..Edge::default() };
    let a = TrackAnalysis { tail: Some(edge(&|_| 24)), ..profiled(track(128.0), band) };
    let drop = 120.0 + 8.0 * bar;
    // Fourteen dB under itself until the drop; and climbing up to it.
    for climb in [0.0, 12.0] {
        let quiet = move |i: usize| if i as f64 * 200.0 >= drop { 24 } else { (52.0 - 2.0 * climb * (i as f64 * 200.0 / drop).powi(3)) as u8 };
        let b = TrackAnalysis { head: Some(edge(&quiet)), ..quiet_opening(8) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.reason.contains("in on the drop"), "{}", p.reason);
        let ride = p.fader_ride.expect(&p.reason);
        assert!(!ride.outgoing && (1.0..=7.0).contains(&ride.db) && ride.window.end_ms == swap_at(&p), "{ride:?}");
        assert!(p.out_eq.is_none_or(|e| e.bands().iter().flatten().all(|b| b.db < 0.0)), "{:?}", p.out_eq);
        let gains = super::super::mixer::deck_gains(&p);
        for t in (p.in_fade_end_ms..ride.window.start_ms).step_by(200) {
            let (_, up) = gains(t as f64);
            let at = (p.in_start_ms as f64 + p.in_song_ms(t as f64)) as usize / 200;
            let over = 20.0 * up.log10() - f64::from(quiet(at)) / 2.0 + 12.0;
            assert!(over <= 3.0, "{over:.1} dB over the old song at {t}: {}", p.reason);
        }
        assert!(bridge::together(&p, &a, &b).unwrap() >= 3.0, "{}", p.reason);
    }
    // One that plays on as quietly after the drop, its bass under it now, is not heard to sink there.
    let flute = |i: usize| if i as f64 * 200.0 >= drop { 40 } else { 52 };
    let percent = (0..Edge::LEVELS).map(|i| if i as f64 * 200.0 >= drop { 80 } else { 5 }).collect();
    let b = TrackAnalysis { head: Some(Edge { bass_percent: percent, ..edge(&flute) }), ..quiet_opening(8) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && p.fader_ride.is_none_or(|r| r.outgoing || r.db <= 4.5), "{:?}: {}", p.fader_ride, p.reason);
}

/// An opening with a bass of its own takes over before the drop, so that both songs are heard for longer; one
/// without waits for it.
#[test]
fn a_bass_line_in_the_opening_takes_over_before_the_drop() {
    let bar = bar_ms(&track(128.0));
    let edge = |level: &dyn Fn(usize) -> u8, bass: &dyn Fn(usize) -> u8| Edge { levels: (0..Edge::LEVELS).map(level).collect(), bass_percent: (0..Edge::LEVELS).map(bass).collect(), ..Edge::default() };
    let a = TrackAnalysis { tail: Some(edge(&|_| 24, &|_| 60)), ..profiled(track(128.0), band) };
    let drop = 120.0 + 16.0 * bar;
    let opens = |bass: u8| {
        let b = TrackAnalysis { head: Some(edge(&|i| if i as f64 * 200.0 >= drop { 24 } else { 34 }, &|i| if i as f64 * 200.0 >= drop { 60 } else { bass })), ..quiet_opening(16) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.reason.contains("in on the drop"), "{}", p.reason);
        let lands = p.wall_of_in_song(drop - p.in_start_ms as f64);
        (lands - swap_at(&p) as f64) / bar
    };
    let (sooner, waits) = (opens(70), opens(5));
    assert!((1.9..=8.1).contains(&sooner) && (sooner - sooner.round()).abs() < 0.05, "{sooner:.2} bars before the drop");
    assert!(waits.abs() < 0.3, "{waits:.2} bars before the drop");
}

/// A bass line that starts late in the opening takes over on the bar it starts on, not before: bars without one do not
/// pass for the loud one after them.
#[test]
fn a_bass_line_takes_over_on_the_bar_it_comes_in_on() {
    let bar = bar_ms(&track(128.0));
    let edge = |level: &dyn Fn(usize) -> u8, bass: &dyn Fn(usize) -> u8| Edge { levels: (0..Edge::LEVELS).map(level).collect(), bass_percent: (0..Edge::LEVELS).map(bass).collect(), ..Edge::default() };
    let a = TrackAnalysis { tail: Some(edge(&|_| 24, &|_| 60)), ..profiled(track(128.0), band) };
    let drop = 120.0 + 16.0 * bar;
    let comes_in = |i: usize| i as f64 * 200.0 >= drop - bar - 100.0;
    let b = TrackAnalysis { head: Some(edge(&|i| if comes_in(i) { 24 } else { 34 }, &|i| if comes_in(i) { 70 } else { 2 })), ..quiet_opening(16) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && p.reason.contains("in on the drop"), "{}", p.reason);
    let sooner = (p.wall_of_in_song(drop - p.in_start_ms as f64) - swap_at(&p) as f64) / bar;
    assert!((sooner - 1.0).abs() < 0.2, "{sooner:.2} bars before the drop: {}", p.reason);
}

/// A song that plays on to its end is let go while it does, slowly and after its bass, not run out.
#[test]
fn a_song_is_left_while_it_still_plays() {
    let edge = |level: u8| Some(Edge { levels: vec![level; Edge::LEVELS], bass_percent: vec![50; Edge::LEVELS], ..Edge::default() });
    let a = TrackAnalysis { tail: edge(24), ..profiled(track(128.0), band) };
    let b = TrackAnalysis { head: edge(24), ..quiet_opening(8) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && bridge::plays_on(&p, &a, (p.out_fade_start_ms + p.out_fade_end_ms) / 2), "{}", p.reason);
    assert!(p.out_fade_end_ms - swap_at(&p) >= 7_000 && p.out_fade_end_ms - p.out_fade_start_ms >= 3_500, "{p:?}");
}

/// Singing to its last bar, the old song comes down over its last bars under the next one, every word still heard, and
/// is not gone at full level.
#[test]
fn a_song_that_sings_to_its_end_comes_down_before_it() {
    let edge = |note: usize| Some(Edge { levels: vec![24; Edge::LEVELS], bass_percent: vec![50; Edge::LEVELS], harmony: (0..12).map(|n| f32::from(u8::from(n == note))).collect(), ..Edge::default() });
    // Few songs have bars of whole milliseconds.
    for bpm in [120.0, 121.3] {
        let bar = 240_000.0 / bpm;
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, tail: edge(0), ..track(bpm) });
        let b = profiled(TrackAnalysis { vocal_start_ms: 40_000, vocal_end_ms: 200_000, intro_end_ms: 120 + (8.0 * bar) as i64, head: edge(6), ..track(bpm) }, band);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched(), "{}", p.reason);
        let gains = super::super::mixer::deck_gains(&p);
        let last = p.wall_of_out_heard((a.vocal_end_ms - 300 - p.out_start_ms) as f64);
        let db = 20.0 * gains(last).0.log10();
        assert!((-13.0..=-3.0).contains(&db), "{db:.1} dB at its last word at {bpm} BPM: {p:?}");
        assert!(20.0 * gains(last - 3.75 * bar).0.log10() >= -1.0, "{p:?}");
    }
}

/// Two voices about as loud as each other are heard as a clash: a DJ's mix over a singer who goes on to the end is one
/// where the next one is not yet singing, or well under it.
#[test]
fn two_voices_do_not_clash_where_the_opening_has_none() {
    let edge = |level: u8| Some(Edge { levels: vec![level; Edge::LEVELS], bass_percent: vec![40; Edge::LEVELS], ..Edge::default() });
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, tail: edge(24), ..track(120.0) });
    let sings = 120 + 8 * 2_000;
    let b = sung_bars(TrackAnalysis { vocal_start_ms: sings, vocal_end_ms: 200_000, intro_end_ms: 120 + 4 * 2_000, head: edge(24), ..track(120.0) });
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && p.duration_ms >= 16_000, "{}", p.reason);
    assert!(bridge::voices_clash(&p, &a, &b) <= 2.5, "{:.1} s: {}", bridge::voices_clash(&p, &a, &b), p.reason);
}

/// Over a singer who goes on to the end, the next song plays as an instrumental, and its own singer comes in on a bar
/// once the last line is over.
#[test]
fn the_next_singer_waits_for_the_last_line() {
    let edge = |level: u8| Some(Edge { levels: vec![level; Edge::LEVELS], bass_percent: vec![40; Edge::LEVELS], ..Edge::default() });
    let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, tail: edge(24), ..track(120.0) });
    let b = sung_bars(TrackAnalysis { vocal_start_ms: 120 + 2_000, vocal_end_ms: 200_000, intro_end_ms: 120 + 8 * 2_000, head: edge(24), ..track(120.0) });
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    let held = p.held_back.filter(|h| h.part == crate::types::Part::Voice).expect(&p.reason);
    assert!(p.kind.beat_matched() && p.duration_ms >= 16_000 && held.at_ms <= p.duration_ms, "{}", p.reason);
    assert_eq!(moves::lead_overlap(&p, &a, &b), 0.0, "{held:?}: {}", p.reason);
    let song = p.in_start_ms as f64 + p.in_song_ms(held.at_ms as f64);
    let beats = (song - 120.0) / 2_000.0;
    assert!((beats - beats.round()).abs() < 0.02 || held.at_ms == p.duration_ms, "on a bar: {song}");
    // Singing from its first bar, over a song let down slowly while it still sings, it waits for the last word too.
    let sings = sung_bars(TrackAnalysis { vocal_start_ms: 120, intro_end_ms: 0, drop_ms: 0, ..b.clone() });
    let p = plan(Some(&a), Some(&sings), 240_000, 240_000, &dj());
    let held = p.held_back.filter(|h| h.part == crate::types::Part::Voice).expect(&p.reason);
    assert!(p.out_start_ms as f64 + p.out_heard_ms(held.at_ms as f64) >= 238_000.0 - 500.0, "{p:?}");
    // A song made for a gentle fade keeps its singer.
    assert!(plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default()).held_back.is_none());
}

/// A DJ may leave where one of the last phrases ends, off a full bar: the song made over to end there.
#[test]
fn a_dj_leaves_a_phrase_sooner_for_a_mix() {
    let phrases = |i: usize| BarProfile { change: if i % 8 == 4 { 1.0 } else { 0.0 }, voice: if (4..6).contains(&(i % 8)) { 0.0 } else { 1.0 }, ..band(i) };
    let a = profiled(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, last_drop_ms: 235_000, ..track(120.0) }, phrases);
    let sooner = left_sooner(&a, 240_000, false);
    assert!(!sooner.is_empty());
    for (left, at, cost) in &sooner {
        let at = *at;
        assert!((SOONER_MS.0..=SOONER_MS.1).contains(&(a.silence_end_ms - at)) && left.vocal_end_ms <= at && left.last_drop_ms == 0 && *cost > 0.0, "{at}: {left:?}");
    }
    // Not off a breakdown, nor through a word whose time is known.
    let quiet = profiled(a.clone(), |i| BarProfile { level_db: -12.0, ..phrases(i) });
    assert!(left_sooner(&quiet, 240_000, false).is_empty());
    let words = TrackAnalysis { vocals: vec![crate::types::VocalSpan { start_ms: 10_000, end_ms: 238_000 }], ..a };
    assert!(left_sooner(&words, 240_000, false).is_empty());
}

/// Sung to the end and slowing for its last bars, a song has neither a bar without its singer nor a beat to stay on: a DJ
/// is out between two of its lines while it still keeps time.
#[test]
fn a_song_that_slows_as_it_sings_is_left_before_it_slows() {
    let slows = 120 + 430 * 500;
    let slowing = |k: i64| if k <= 430 { 0.0 } else { (1..=(k - 430)).map(|j| 500.0 * 0.015 * j as f64).sum::<f64>() };
    let mut beats = beats_at(178_000.0, 260_000.0, slowing);
    beats.retain(|x| x.at_ms <= 238_000);
    let sung = |i: usize| BarProfile { change: if i % 8 == 4 { 1.0 } else { 0.0 }, voice: 1.0, ..band(i) };
    let a = profiled(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, outro_beats: beats, ..track(120.0) }, sung);
    let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && p.out_start_ms + p.out_heard_ms(p.duration_ms as f64) as i64 <= slows + 250, "{p:?}");
    assert!(p.out_fade_end_ms - p.out_fade_start_ms >= 2_000, "let go over bars: {p:?}");
}

/// Singing from its first beat, the next song still comes up under the old one and lands on its drop: started cold on
/// that beat, it is just there.
#[test]
fn a_song_that_opens_singing_lands_on_its_drop() {
    // Loud enough from its start to be no quiet opening.
    let opening = |i: usize| BarProfile { level_db: if i < 8 { -3.0 } else { 0.0 }, voice: 1.0, ..band(i) };
    let drop = 120 + 8 * 2_000;
    let b = profiled(TrackAnalysis { vocal_start_ms: 120, vocal_end_ms: 200_000, drop_ms: drop, intro_end_ms: drop, ..track(120.0) }, opening);
    for sung_to in [0, 230_000] {
        let sung = |i: usize| BarProfile { voice: if sung_to > 0 { 1.0 } else { 0.0 }, ..band(i) };
        let a = profiled(TrackAnalysis { vocal_start_ms: if sung_to > 0 { 10_000 } else { 0 }, vocal_end_ms: sung_to, ..track(120.0) }, sung);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        let lands = p.bass_swap.map_or(0.0, |x| p.in_start_ms as f64 + p.in_song_ms((x.at_ms + x.len_ms) as f64));
        assert!(p.kind.beat_matched() && (lands - drop as f64).abs() < 600.0, "sung to {sung_to}, bass from {lands:.0}: {}", p.reason);
    }
}

/// Nothing rings or echoes in a DJ's mix on one beat, whatever the two songs leave open: a room fed by the whole mix
/// is heard as a pulsing haze over it. And every word of the old song is heard: let down slowly, it is less than
/// halfway down by the last one.
#[test]
fn a_mix_on_one_beat_is_the_two_songs_alone() {
    for (quiet, sung_to) in [(8, 0), (8, 234_000), (2, 236_000), (0, 238_000)] {
        let uneven = |i: usize| BarProfile { level_db: if i % 4 == 3 { -4.0 } else { 0.0 }, voice: if sung_to > 0 { 1.0 } else { 0.0 }, ..band(i) };
        let a = profiled(TrackAnalysis { vocal_start_ms: if sung_to > 0 { 10_000 } else { 0 }, vocal_end_ms: sung_to, ..track(128.0) }, uneven);
        let p = plan(Some(&a), Some(&quiet_opening(quiet)), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched(), "{}", p.reason);
        assert!(p.reverb.is_none() && p.echo.is_none() && p.room_tail_ms == 0, "{p:?}");
        if sung_to > 0 {
            let last = p.wall_of_out_heard((sung_to - p.out_start_ms) as f64);
            let db = 20.0 * super::super::mixer::deck_gains(&p)(last - 300.0).0.log10();
            assert!(db >= -6.0 || (p.out_fade_end_ms - p.out_fade_start_ms) <= MIN_FADE_MS && last <= p.out_fade_end_ms as f64 + 300.0, "its last word at {last:.0}, {db:.1} dB: {p:?}");
        }
    }
}

/// Two bars of three go over one of four: a DJ has the bars of the two songs start together, whatever is counted in
/// them.
#[test]
fn a_song_in_three_is_mixed_over_one_in_four() {
    // 160 beats a minute in three: a bar of four at 106.7 for every two of its bars.
    let beat = 60_000.0 / 160.0;
    let three = |from: f64, to: f64| -> Vec<crate::types::Beat> {
        (0..).map(|k| (k, 120.0 + k as f64 * beat)).skip_while(|x| x.1 < from).take_while(|x| x.1 < to).map(|(k, t)| crate::types::Beat { at_ms: t.round() as i64, downbeat: k % 3 == 0, sure: true }).collect()
    };
    let waltz = TrackAnalysis { beats_per_bar: 3, outro_beats: three(178_000.0, 238_000.0), intro_beats: three(0.0, 60_000.0), ..track(160.0) };
    let four = in_fours(&waltz, true).unwrap();
    assert!((four.bpm - 160.0 * 4.0 / 6.0).abs() < 1e-9 && bar_beats(&four) == 4);
    assert!(four.outro_beats.windows(2).all(|w| ((w[1].at_ms - w[0].at_ms) as f64 - 1.5 * beat).abs() <= 1.5));
    assert!(four.outro_beats.iter().filter(|b| b.downbeat).all(|b| waltz.outro_beats.iter().any(|x| x.downbeat && x.at_ms == b.at_ms)), "its bars start on its own");
    for (a, b) in [(waltz.clone(), track(104.0)), (track(104.0), waltz)] {
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched(), "{}", p.reason);
        assert!(!plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default()).kind.beat_matched(), "a DJ's trick");
    }
}

/// A band easing off by a few percent at its end is mixed over, its beats followed; one that slows for good is not.
#[test]
fn a_dj_mixes_over_a_band_easing_off() {
    let slowing = |by: f64| {
        let mut t = 178_000.0;
        let beats: Vec<_> = (0..118).map(|k| {
            t += 500.0 * (1.0 + by * ((k as f64 - 90.0) / 28.0).clamp(0.0, 1.0));
            crate::types::Beat { at_ms: t.round() as i64, downbeat: k % 4 == 0, sure: true }
        }).collect();
        profiled(TrackAnalysis { outro_beats: beats, stability: 0.75, outro_stability: 0.75, silence_end_ms: 238_000, ..track(120.0) }, band)
    };
    let slows = |by: f64, least: f64| end_grid(&slowing(by), true).2.unwrap().slows_from(4, least).is_some();
    assert!(slows(0.045, super::super::curve::SLOWS_BY) && !slows(0.045, super::super::curve::SLOWS_FAR) && slows(0.2, super::super::curve::SLOWS_FAR));
    let b = profiled(track(122.0), band);
    let p = plan(Some(&slowing(0.045)), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched(), "{}", p.reason);
}

#[test]
fn the_first_kick_answers_the_last_bar_of_a_slowdown() {
    use crate::types::{Beat, VocalSpan};
    // A 120 bpm band slows to 80 and stops on beat four.
    let mut at = 177_750;
    let beats = (0..104).map(|k| {
        at += 500 + 10 * (k - 78i64).max(0);
        Beat { at_ms: at, downbeat: k % 4 == 0, sure: true }
    }).collect();
    let mut a = TrackAnalysis {
        outro_beats: beats, exit_ms: at, stability: 0.95, outro_stability: 0.95,
        vocal_start_ms: 8_000, vocal_end_ms: at - 1_500, ..track(120.0)
    };
    let hit = 15_120;
    let mut parts = vec![120; 4 * Edge::LEVELS];
    parts[(hit / Edge::LEVEL_MS) as usize..Edge::LEVELS].fill(22);
    parts[3 * Edge::LEVELS..].fill(36);
    let mut b = profiled(TrackAnalysis {
        intro_beats: (0..80).map(|k| Beat { at_ms: 120 + k * 750, downbeat: k % 4 == 0, sure: true }).collect(),
        head: Some(Edge { parts, levels: vec![30; Edge::LEVELS], ..Edge::default() }),
        vocal_start_ms: 400, vocal_end_ms: 212_000, drop_ms: hit, ..track(80.0)
    }, |i| if i < 5 { BarProfile { voice: 0.8, level_db: -10.0, low_db: -35.0, ..band(i) } } else { band(i) });
    let mix = |a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings| plan(Some(a), Some(b), 240_000, 240_000, s);
    let p = mix(&a, &b, &dj());
    assert_eq!(p.out_start_ms + p.in_delay_ms + hit - p.in_start_ms, at + 750, "{p:?}");
    assert_eq!(p.tempo_ratio, 1.0);
    assert_eq!(p.takeover_ms, Some(hit - p.in_start_ms));
    assert!(p.out_fade_end_ms > hit - p.in_start_ms);
    check_skip(&p, &a, &b, 240_000);
    let original = |a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings| {
        let other = mix(a, b, s);
        assert_ne!((other.in_start_ms, other.out_start_ms), (p.in_start_ms, p.out_start_ms));
    };
    original(&a, &b, &AutoMixSettings { max_transition_s: 4.0, ..dj() });
    original(&a, &b, &AutoMixSettings { beat_match: false, ..dj() });
    b.intro_beats[20].sure = false;
    original(&a, &b, &dj());
    b.intro_beats[20].sure = true;
    a.outro_beats.last_mut().unwrap().sure = false;
    original(&a, &b, &dj());
    a.outro_beats.last_mut().unwrap().sure = true;
    b.vocals.push(VocalSpan { start_ms: 400, end_ms: 2_000 });
    original(&a, &b, &dj());
}

/// Songs gridded by their beats are checked against them once they have met halfway, not refused before.
#[test]
fn beats_meet_halfway_too() {
    let beats = |bpm: f64, from: f64, to: f64| -> Vec<crate::types::Beat> {
        let beat = 60_000.0 / bpm;
        (0..).map(|k| 120.0 + k as f64 * beat).skip_while(|t| *t < from).take_while(|t| *t < to).enumerate().map(|(k, t)| crate::types::Beat { at_ms: t.round() as i64, downbeat: k % 4 == 0, sure: true }).collect()
    };
    let ungridded = |t: TrackAnalysis| TrackAnalysis { bpm_confidence: 0.1, outro_bpm_confidence: 0.1, intro_bpm_confidence: 0.1, ..t };
    let a = ungridded(TrackAnalysis { outro_beats: beats(128.0, 178_000.0, 238_000.0), ..track(128.0) });
    let b = ungridded(TrackAnalysis { intro_beats: beats(112.0, 0.0, 60_000.0), ..track(112.0) });
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && p.reason.contains("meeting halfway"), "{}", p.reason);
}

#[test]
fn a_dj_cues_a_long_quiet_opening_in_close_to_its_drop() {
    // Six bars of mix at most: too few to lead up to the drop from the song's start.
    let short = AutoMixSettings { max_transition_s: 12.0, ..dj() };
    let (a, far) = (track(128.0), quiet_opening(20));
    let p = plan(Some(&a), Some(&far), 240_000, 240_000, &short);
    assert!(p.reason.contains("in on the drop") && p.in_start_ms > MAX_SKIP_MS, "{}", p.reason);
    check_skip(&p, &a, &far, 240_000);
    // Not over singing, not past a longer opening, and not in the short blend.
    let mut sung = far.clone();
    sung.intro_bars.iter_mut().take(12).for_each(|x| x.voice = 0.8);
    (sung.vocal_start_ms, sung.vocal_end_ms) = (120, 230_000);
    let long = TrackAnalysis { duration_ms: 170_000, silence_end_ms: 169_000, ..quiet_opening(30) };
    for (b, s) in [(&sung, short.clone()), (&long, short.clone()), (&far, AutoMixSettings::default())] {
        let p = plan(Some(&a), Some(b), 240_000, b.duration_ms, &s);
        assert!(p.in_start_ms - b.silence_start_ms <= MAX_SKIP_MS, "{}", p.reason);
    }
}

#[test]
fn a_dj_hits_with_the_next_song_where_no_tempo_fits() {
    // Twelve quiet bars before the drop; nothing in common with the last song's tempo.
    let a = profiled(track(128.0), band);
    let drop = 120 + (12.0 * 4.0 * 60_000.0 / 95.0f64).round() as i64;
    let b = profiled(loose(TrackAnalysis { intro_end_ms: drop, drop_ms: drop, ..track(95.0) }), |i| if i < 12 { crate::types::BarProfile { level_db: -14.0, low_db: -18.0, ..band(i) } } else { band(i) });
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj_apart());
    // Whatever leads up to it, the old song is out by the hit, its last note ringing on.
    let hit = (p.in_delay_ms + drop - p.in_start_ms) as f64;
    assert!(p.reason.contains("hit") && p.tempo_ratio == 1.0 && (p.in_delay_ms as f64 - 60.0..=p.out_fade_end_ms as f64).contains(&hit), "{hit}: {p:?}");
    assert!(p.echo.is_some() || p.reverb.is_some());
    check_skip(&p, &a, &b, 240_000);
    // Not in the short blend.
    assert!(!plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default()).reason.contains("hit"));
    // Sung to its last word: a room, for an echo would stutter it.
    let sung = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_400, ..track(128.0) });
    let p = plan(Some(&sung), Some(&b), 240_000, 240_000, &dj_apart());
    assert!(p.echo.is_none(), "{}", p.reason);
}

/// The switch by itself: the next song hits on a beat of the old one, whose drums end there and whose room goes on
/// over it.
#[test]
fn a_switch_lands_on_the_hit_and_the_old_song_rings_over_it() {
    let a = profiled(track(128.0), band);
    let drop = 120 + (8.0 * 4.0 * 60_000.0 / 94.0f64).round() as i64;
    let b = profiled(TrackAnalysis { intro_end_ms: drop, drop_ms: drop, ..track(94.0) }, |i| if i < 8 { crate::types::BarProfile { level_db: -14.0, low_db: -18.0, ..band(i) } } else { band(i) });
    let p = moves::segues(&unmatched(&a, &b, &dj())).into_iter().filter(|m| m.plan.reason.contains("on its hit")).max_by(|x, y| x.worth.total_cmp(&y.worth)).unwrap().plan;
    let lands = p.in_delay_ms + drop - p.in_start_ms;
    assert!(p.tempo_ratio == 1.0 && (p.out_fade_start_ms..=p.out_fade_end_ms).contains(&lands), "{lands}: {p:?}");
    assert!(on_downbeat(&a, (p.out_start_ms + lands) as f64), "{p:?}");
    let send = p.reverb.expect("a room").send;
    assert!(send.start_ms < lands && p.duration_ms - lands >= 4_000, "{p:?}");
}

/// Half a minute of a quiet outro nobody sings in is not what a DJ switches out of.
#[test]
fn a_switch_leaves_a_song_before_its_long_quiet_outro() {
    let song = profiled(track(128.0), band);
    let last = song.outro_bars.len();
    let quiet = |bars: usize| {
        let mut a = song.clone();
        a.outro_bars[last - bars..].iter_mut().for_each(|x| x.level_db = -8.0);
        a
    };
    let b = profiled(track(94.0), band);
    let leaves = |a: &TrackAnalysis| {
        let p = switched(a, &b);
        p.out_start_ms + p.in_delay_ms
    };
    let a = quiet(16);
    assert!((leaves(&a) - a.outro_bars[last - 16].start_ms).abs() <= 60, "{} for {}", leaves(&a), a.outro_bars[last - 16].start_ms);
    // Sung, it is a verse.
    let mut sung = quiet(16);
    sung.outro_bars[last - 16..last - 2].iter_mut().for_each(|x| x.voice = 1.0);
    (sung.vocal_start_ms, sung.vocal_end_ms) = (10_000, sung.outro_bars[last - 2].start_ms);
    assert!(leaves(&sung) > sung.outro_bars[last - 10].start_ms, "{}", leaves(&sung));
}

/// Ends at `full` ms at full level, its singer with it from 200 s on, and after that `rings` ms are heard 8 dB down.
fn finishing(full: i64, rings: i64) -> TrackAnalysis {
    let step = |ms: i64| ((ms - (240_000 - Edge::LEVELS as i64 * Edge::LEVEL_MS)) / Edge::LEVEL_MS) as usize;
    let mut levels = vec![22; Edge::LEVELS];
    levels[step(full)..].fill(38);
    levels[step(full + rings)..].fill(180);
    let mut voice = vec![30; Edge::LEVELS];
    voice[step(full)..].fill(180);
    let parts = [vec![30; 3 * Edge::LEVELS], voice].concat();
    let song = TrackAnalysis { lufs: -11.0, vocal_start_ms: 200_000, vocal_end_ms: full, silence_end_ms: full + rings, tail: Some(Edge { levels, parts, ..Edge::default() }), ..track(128.0) };
    let mut song = profiled(song, band);
    song.outro_bars.iter_mut().filter(|x| x.start_ms >= full - 200).for_each(|x| (x.level_db, x.voice) = (-8.0, 0.0));
    song
}

/// Listeners called a switch right after the last word, over a last chord still to come, cut off.
#[test]
fn a_switch_lets_a_song_finish() {
    let b = profiled(track(94.0), band);
    let last = profiled(track(128.0), band).outro_bars.iter().rev().nth(4).expect("bars").start_ms;
    let a = finishing(last, 4_000);
    let p = switched(&a, &b);
    let hit = hits_at(&p, b.beat_offset_ms as i64);
    assert!((last + 1_200..=last + 4_600).contains(&hit), "{} ms after the last word: {}", hit - last, p.reason);
    assert!(p.reverb.is_some() && p.echo.is_none(), "its last chord rings on: {}", p.reason);
    // The first downbeat arrives whole on a beat of the last chord, even with a short ramp before it.
    assert_eq!(p.in_fade_end_ms, hit - p.out_start_ms);
    let beats = (hit as f64 - a.beat_offset_ms) * a.bpm / 60_000.0;
    assert!((beats - beats.round()).abs() < 0.01 && p.fader_ride.is_none(), "{p:?}");
    // Nothing of it before its hit: a listener took a bar of fill in that pause for a broken loop.
    let drop = 120 + (8.0 * 4.0 * 60_000.0 / 94.0f64).round() as i64;
    let quiet = profiled(TrackAnalysis { drop_ms: drop, intro_end_ms: drop, ..track(94.0) }, |i| if i < 8 { crate::types::BarProfile { level_db: -14.0, ..band(i) } } else { band(i) });
    let p = switched(&a, &quiet);
    assert!((last + 1_200..=last + 4_600).contains(&hits_at(&p, drop)), "{}: {p:?}", hits_at(&p, drop) - last);
}

#[test]
fn a_rejected_switch_leaves_the_other_bars_in_contention() {
    let a = finishing(232_000, 6_000);
    let head = Edge { levels: vec![20; Edge::LEVELS], parts: vec![28; 4 * Edge::LEVELS], ..Edge::default() };
    let b = profiled(TrackAnalysis { head: Some(head), ..track(94.0) }, band);
    let s = dj();
    let pair = unmatched(&a, &b, &s);
    let ear = ear::Ear::of(&a, &b).unwrap();
    let best = clean_switch(&pair, Some(&ear), |_| true).unwrap().plan;
    let later = clean_switch(&pair, Some(&ear), |x| x.plan.out_start_ms != best.out_start_ms);
    assert!(later.is_some_and(|m| m.plan.out_start_ms != best.out_start_ms));
}

#[test]
fn a_held_solo_line_leaves_a_hole_before_a_whole_verse_is_lost() {
    let a = finishing(229_000, 8_000);
    let mut mix = blank(TransitionKind::BeatMatched, 206_000, 0, 18_000, String::new());
    mix.in_fade_end_ms = 1_000;
    mix.out_fade_start_ms = 16_000;
    mix.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Voice, from_ms: 4_600, at_ms: 8_400, db: -60.0 });
    let switch = |a: &TrackAnalysis, backing: u8| {
        let mut parts = vec![30; 4 * Edge::LEVELS];
        for band in parts[..3 * Edge::LEVELS].chunks_mut(Edge::LEVELS) {
            band[25..40].fill(backing);
        }
        parts[3 * Edge::LEVELS..].fill(180);
        parts[3 * Edge::LEVELS + 25..3 * Edge::LEVELS + 40].fill(30);
        let head = Edge { levels: vec![22; Edge::LEVELS], parts, ..Edge::default() };
        let b = profiled(TrackAnalysis {
            lufs: a.lufs, vocal_start_ms: 5_000, vocal_end_ms: 8_000, head: Some(head), ..track(120.)
        }, band);
        let ear = ear::Ear::of(a, &b).unwrap();
        let heard = ear.hear(&mix);
        assert!(heard.holes_s < MISSED_S && heard.voices_s < CLASH_LEAST_S, "{heard:?}");
        clearer_switch(&mix, a, &b, FOUR_MINUTES, &dj(), &ear)
    };
    assert!(switch(&a, 24).is_none(), "strong backing carries the overlap");
    assert!(switch(&a, 180).is_some_and(|p| p.held_back.is_none() && p.in_start_ms < 5_000));
    // The last line is sung quietly over a dying chord. The drop
    // in level before the fader moves belongs to the recording.
    let mut a = a;
    let tail = a.tail.as_mut().unwrap();
    tail.levels[215..285].fill(44);
    tail.levels[244..250].fill(22);
    for part in tail.parts.chunks_mut(Edge::LEVELS).take(3) {
        part[215..285].fill(56);
        part[244..250].fill(30);
    }
    tail.parts[3 * Edge::LEVELS + 215..3 * Edge::LEVELS + 245].fill(50);
    let p = switch(&a, 180).expect("keep the last quiet line");
    assert!(p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms && p.in_start_ms < 5_000 && p.held_back.is_none(), "{p:?}");
    a.vocal_end_ms = a.silence_end_ms;
    assert!(switch(&a, 180).is_some(), "the timestamp runs into the instrumental tail");
}

#[test]
fn a_quick_bass_handoff_can_keep_a_moderate_ride_under_a_long_pickup() {
    use crate::types::{FaderRide, Window};

    let a = track(120.);
    let b = TrackAnalysis { vocal_start_ms: 12_000, vocal_end_ms: 180_000, drop_ms: 24_000, ..track(120.) };
    let mut p = blank(TransitionKind::BeatMatched, 210_000, 0, 27_000, String::new());
    p.in_delay_ms = 2_000;
    p.in_fade_start_ms = 14_000;
    p.in_fade_end_ms = 18_000;
    p.bass_swap = Some(BassSwap { at_ms: 26_000, len_ms: 200, cut_hz: 180.0 });
    let window = Window { start_ms: 24_000, end_ms: 26_000 };
    p.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: -6.0 });
    assert_eq!(buried_bars(&p, &a, &b), 0.0, "last beat before the drop");

    p.fader_ride.as_mut().unwrap().db = -9.0;
    assert_eq!(buried_bars(&p, &a, &b), 2.0, "two bars beyond the four-bar phrase");
    p.fader_ride.as_mut().unwrap().window = Window { start_ms: 20_000, end_ms: 22_000 };
    assert_eq!(buried_bars(&p, &a, &b), 0.0, "the singer is already back at full volume");
}

#[test]
fn let_a_lone_shout_finish_before_a_quiet_pickup() {
    use crate::types::VocalSpan;
    let n = Edge::LEVELS;
    let edge = || Edge { levels: vec![30; n], bass_percent: vec![10; n], parts: vec![140; 4 * n], ..Edge::default() };
    let mut tail = edge();
    tail.parts[2 * n..3 * n].fill(32);
    tail.parts[3 * n + 247..3 * n + 254].fill(22);
    let mut a = profiled(TrackAnalysis {
        tail: Some(tail), vocal_start_ms: 10_000, vocal_end_ms: 230_800,
        vocals: vec![VocalSpan { start_ms: 229_400, end_ms: 230_800 }], ..track(120.)
    }, band);
    let mut head = edge();
    head.parts[2 * n..2 * n + 15].fill(36);
    head.parts[3 * n + 15..3 * n + 100].fill(26);
    let b = profiled(TrackAnalysis {
        head: Some(head), vocal_start_ms: 3_000, vocal_end_ms: 160_000, drop_ms: 24_120, ..track(120.)
    }, held_back);
    let mut m = blank(TransitionKind::BeatMatched, 207_000, 120, 32_000, String::new());
    m.out_unsung_from_ms = Some(228_000);
    (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (10_000, 10_000, 16_000);
    m.out_fade_start_ms = 24_000;
    let answer = |a: &TrackAnalysis, m: &TransitionPlan| {
        let ear = ear::Ear::of(a, &b).unwrap();
        clearer_switch(m, a, &b, FOUR_MINUTES, &dj(), &ear)
    };
    let q = answer(&a, &m).expect("do not remove the last call for a long fade over the first line");
    assert!(q.out_unsung_from_ms.is_none());
    assert!(q.out_start_ms + q.out_fade_start_ms >= a.vocal_end_ms);
    assert!(q.in_start_ms + q.in_fade_end_ms - q.in_delay_ms <= b.vocal_start_ms);
    a.vocals.insert(0, VocalSpan { start_ms: 217_000, end_ms: 227_000 });
    assert!(answer(&a, &m).is_none(), "a continuing verse needs the backing");
}

#[test]
fn a_long_run_up_cannot_bury_the_lead_after_a_short_instrumental_pickup() {
    let n = Edge::LEVELS;
    let mut tail = Edge { levels: vec![22; n], parts: vec![30; 4 * n], ..Edge::default() };
    tail.parts[3 * n..].fill(180);
    let a = profiled(TrackAnalysis { tail: Some(tail), ..track(120.) }, band);
    let mut head = Edge { levels: vec![22; n], bass_percent: vec![0; n], parts: vec![180; 4 * n], ..Edge::default() };
    head.parts[2 * n..2 * n + 7].fill(36);
    head.parts[3 * n + 7..3 * n + 40].fill(26);
    head.parts[40..n].fill(28);
    let b = profiled(TrackAnalysis { head: Some(head), vocal_start_ms: 1_400, vocal_end_ms: 8_000, ..track(120.) }, band);
    let mut mix = blank(TransitionKind::BeatMatched, 220_000, 0, 16_000, String::new());
    mix.in_fade_start_ms = 9_000;
    mix.in_fade_end_ms = 11_000;
    mix.out_fade_start_ms = 11_000;
    let ear = ear::Ear::of(&a, &b).unwrap();
    let answer = |mix: &TransitionPlan| clearer_switch(mix, &a, &b, FOUR_MINUTES, &dj(), &ear);
    assert!(moves::solo_pickup(&b) && !moves::starts_solo(&b));
    let p = answer(&mix).expect("the singer was behind a closed fader for the entire phrase");
    assert!(p.in_start_ms + p.in_fade_end_ms - p.in_delay_ms <= b.vocal_start_ms, "{p:?}");
    mix.in_delay_ms = mix.in_fade_start_ms;
    assert!(answer(&mix).is_none(), "starting the deck later already keeps the singer");
}

#[test]
fn a_last_word_can_finish_under_the_fade_to_clear_two_competing_lines() {
    let a = TrackAnalysis { vocal_end_ms: 234_000, ..track(120.) };
    let b = TrackAnalysis { vocal_start_ms: 2_500, vocal_end_ms: 180_000, ..track(90.) };
    let mut plan = blank(TransitionKind::ReverbWash, 232_000, 0, 4_000, String::new());
    plan.out_fade_start_ms = 1_000;
    plan.out_fade_end_ms = 2_500;
    let heard = ear::Heard { cut_s: 1.0, ..Default::default() };
    let old = ear::Heard { cut_s: 2.0, voices_s: 4.0, ..Default::default() };
    let keeps = |plan: &TransitionPlan, heard, old| {
        Switch { plan, heard, gap: 0.0, opening: 0.0, score: 0.0 }.keeps_lines(&a, &b, Some(old))
    };
    assert!(keeps(&plan, heard, old));
    assert!(!keeps(&plan, heard, ear::Heard { voices_s: 0.0, ..old }));
    assert!(!keeps(&plan, heard, ear::Heard { cut_s: 0.0, ..old }));
    assert!(!keeps(&plan, ear::Heard { voices_s: 1.0, ..heard }, old));
    let still_singing = finishing(237_000, 1_000);
    let early_mark = TrackAnalysis { vocal_end_ms: a.vocal_end_ms, ..still_singing };
    let candidate = Switch { plan: &plan, heard, gap: 0.0, opening: 0.0, score: 0.0 };
    assert!(!candidate.keeps_lines(&early_mark, &b, Some(old)), "the voice continues past the time on file");
    plan.out_fade_end_ms = 1_500;
    assert!(!keeps(&plan, heard, old), "the last word still needs to finish");
}

#[test]
fn a_stretched_loop_is_no_reason_to_sing_over_the_last_word_and_then_cut_it() {
    let a = finishing(229_000, 8_000);
    let mut parts = vec![30; 4 * Edge::LEVELS];
    let voice = &mut parts[3 * Edge::LEVELS..];
    voice.fill(180);
    voice[55..60].fill(30);
    let head = Edge { levels: vec![22; Edge::LEVELS], parts, ..Edge::default() };
    let b = profiled(TrackAnalysis {
        lufs: a.lufs, vocal_start_ms: 11_000, vocal_end_ms: 12_000, head: Some(head), ..track(120.)
    }, band);
    let mut mix = blank(TransitionKind::BeatMatched, 211_000, 0, 18_000, String::new());
    mix.in_fade_end_ms = 1_000;
    mix.out_fade_start_ms = 16_000;
    mix.in_loop = Some(crate::types::InLoop { ms: 4_000, repeats: 1 });
    mix.tempo_ratio = 1.1;
    let ear = ear::Ear::of(&a, &b).unwrap();
    let h = ear.hear(&mix);
    assert!(h.cut_s > LINE_LOST_S && (1.0..=CLASH_FREE_S).contains(&h.voices_s), "{h:?}");
    let other = clearer_switch(&mix, &a, &b, FOUR_MINUTES, &dj(), &ear).expect("try letting the opening play once");
    let heard = ear.hear(&other);
    assert!(heard.cut_s < h.cut_s && heard.voices_s < h.voices_s, "{heard:?}");
    mix.tempo_ratio = 1.0;
    let natural = ear.hear(&mix);
    assert!(natural.voices_s <= CLASH_FREE_S, "{natural:?}");
    assert!(clearer_switch(&mix, &a, &b, FOUR_MINUTES, &dj(), &ear).is_none());
}

#[test]
fn a_singer_leaking_through_several_lines_is_not_a_single_short_overlap() {
    let a = finishing(229_000, 8_000);
    let mut mix = blank(TransitionKind::BeatMatched, 206_000, 0, 18_000, String::new());
    mix.in_fade_end_ms = 1_000;
    mix.out_fade_start_ms = 16_000;
    mix.out_unsung_from_ms = Some(207_000);
    let answer = |again: usize, ratio: f64| {
        let mut mix = mix.clone();
        mix.tempo_ratio = ratio;
        let mut parts = vec![30; 4 * Edge::LEVELS];
        let voice = &mut parts[3 * Edge::LEVELS..];
        voice.fill(180);
        voice[25..27].fill(40);
        voice[again] = 40;
        let head = Edge { levels: vec![22; Edge::LEVELS], parts, ..Edge::default() };
        let b = profiled(TrackAnalysis {
            lufs: a.lufs, vocal_start_ms: 5_000, vocal_end_ms: 12_000, head: Some(head), ..track(120.)
        }, band);
        let ear = ear::Ear::of(&a, &b).unwrap();
        let h = ear.hear(&mix);
        assert!((1.0..=CLASH_FREE_S).contains(&h.voices_s), "{h:?}");
        let s = AutoMixSettings { part_singers: true, ..dj() };
        let switch = clearer_switch(&mix, &a, &b, FOUR_MINUTES, &s, &ear);
        if let Some(expected) = &switch {
            // Trying separation can lead back to the intact recordings. The old
            // beat match must not supply a grade for the switch that replaced it.
            let mut found = Some(Found { loose: true, worth: 1.0, lands: true, ear: None });
            let chosen = closed(mix, &mut found, (&a, &b), (&a, &b), FOUR_MINUTES, &s);
            assert_eq!(&chosen, expected);
            assert!(found.is_none());
        }
        switch
    };
    assert!(answer(30, 1.1).is_none());
    assert!(answer(55, 1.0).is_none());
    assert!(answer(55, 1.1).is_some_and(|p| p.out_unsung_from_ms.is_none()));
}

/// A rest between two lines is known where somebody has listened to the singer alone.
#[test]
fn a_rest_between_two_lines_is_no_middle_of_a_line() {
    let step = |ms: i64| ((ms - (240_000 - Edge::LEVELS as i64 * Edge::LEVEL_MS)) / Edge::LEVEL_MS) as usize;
    let mut song = finishing(236_000, 0);
    let voice = |x: f64, song: &TrackAnalysis| moves::hush(song, x);
    assert_eq!(voice(230_000.0, &song), 0.0);
    let parts = &mut song.tail.as_mut().expect("a tail").parts;
    parts[3 * Edge::LEVELS + step(226_000)..3 * Edge::LEVELS + step(234_000)].fill(180);
    assert_eq!(voice(230_000.0, &song), 2_000.0);
    assert!((400.0..=1_000.0).contains(&voice(226_800.0, &song)), "{}", voice(226_800.0, &song));
    // By its last word alone, all of it is sung.
    song.tail = None;
    assert_eq!((voice(230_000.0, &song), voice(237_000.0, &song), voice(239_000.0, &song)), (0.0, 1_000.0, 2_000.0));
}

/// A song that stops on its last word has nothing left to cut off, and silence after it is only a hole.
#[test]
fn a_song_that_stops_on_its_last_word_is_followed_at_once() {
    let b = profiled(track(94.0), band);
    let last = profiled(track(128.0), band).outro_bars.iter().rev().nth(4).expect("bars").start_ms;
    let p = switched(&finishing(last, 0), &b);
    let hit = p.out_start_ms + p.in_delay_ms;
    assert!((last - 60..=last + 700).contains(&hit), "{} ms after the last word: {}", hit - last, p.reason);
    assert!(p.out_start_ms < last, "it starts while the song still plays: {p:?}");
}

/// The next beat may come after the file is over: what is planned of the song is what there is of it.
#[test]
fn a_switch_asks_for_no_more_of_a_song_than_its_file_has() {
    let b = profiled(track(94.0), band);
    for ends in [0, 90, 170, 260, 390] {
        let a = finishing(240_000 - ends, ends);
        let p = switched(&a, &b);
        assert!(p.out_start_ms as f64 + p.out_held_ms() <= 240_000.0 && p.out_fade_start_ms < p.out_fade_end_ms, "{ends}: {p:?}");
        let hit = p.out_start_ms + p.in_fade_start_ms.max(p.out_fade_start_ms);
        assert!(hit >= 240_000 - ends - 60, "{ends}: {} ms before its last word is over: {p:?}", 240_000 - ends - hit);
    }
}

/// A drop the analysis found is one to switch onto though the bars before it are loud, too.
#[test]
fn a_drop_out_of_a_loud_verse_may_be_switched_onto() {
    let a = profiled(track(128.0), band);
    let drop = 120 + (8.0 * 4.0 * 60_000.0 / 94.0f64).round() as i64;
    let verse = |db: f32| profiled(TrackAnalysis { drop_ms: drop, ..track(94.0) }, move |i| if i < 8 { crate::types::BarProfile { level_db: db, ..band(i) } } else { band(i) });
    let onto_it = |db: f32| moves::segues(&unmatched(&a, &verse(db), &dj())).iter().any(|m| (m.plan.in_start_ms - drop).abs() <= 60);
    assert!(onto_it(-2.0));
    assert!(!onto_it(-0.5), "no louder than before is no hit");
}

/// The bars an opening was measured in can start half a bar off the ones its drop is on. Then one of them lies half before
/// the drop, and no millisecond may decide whether there is a drop.
#[test]
fn a_drop_inside_a_measured_bar_does_not_hang_on_a_millisecond() {
    let a = profiled(track(128.0), band);
    let bar = 4.0 * 60_000.0 / 94.0f64;
    let drop = 120 + (8.0 * bar).round() as i64;
    // Before the drop, over it and after it, the bar it falls in starting `late` ms past the middle of the song's own.
    let onto_it = |[before, over, after]: [f32; 3], late: i64| {
        let level = move |i| if i < 8 { before } else if i == 8 { over } else { after };
        let mut b = profiled(TrackAnalysis { drop_ms: drop, ..track(94.0) }, |i| crate::types::BarProfile { level_db: level(i), ..band(i) });
        b.intro_bars.iter_mut().for_each(|x| x.start_ms += late - (0.5 * bar).round() as i64);
        moves::segues(&unmatched(&a, &b, &dj())).iter().any(|m| (m.plan.in_start_ms - drop).abs() <= 60)
    };
    for late in -5..=5 {
        assert!(onto_it([-2.9, -0.8, -0.5], late), "{late} ms");
        assert!(!onto_it([-0.9, -0.8, -0.5], late), "no louder than before, {late} ms");
        assert!(!onto_it([-3.2, 0.0, -3.2], late), "one loud bar is no drop, {late} ms");
    }
}

/// F073's kind of opening: the band comes in just under its full level a bar before the one it fills out in, and the bars it
/// was measured in start half a bar off its own. That mark is only the start of such a bar. Weighed by length like a drop,
/// the quiet bar before it makes a hit of a place a bar and a half after the band came in.
#[test]
fn only_the_drop_weighs_a_measured_bar_on_both_sides() {
    let a = profiled(track(128.0), band);
    let bar = 4.0 * 60_000.0 / 94.0f64;
    let at = 120 + (11.0 * bar).round() as i64;
    let into = |drop_ms: i64, early: i64| {
        let level = |i| match i { ..9 => -7.0, 9 => -2.1, _ => 0.0 };
        let mut b = profiled(TrackAnalysis { drop_ms, intro_end_ms: 0, ..track(94.0) }, |i| BarProfile { level_db: level(i), ..band(i) });
        b.intro_bars.iter_mut().for_each(|x| x.start_ms += (0.5 * bar).round() as i64 - early);
        assert_eq!(fills_out(&b), Some(b.intro_bars[10].start_ms as f64));
        moves::segues(&unmatched(&a, &b, &dj())).iter().any(|m| m.plan.reason.contains("on its hit") && (m.plan.in_start_ms - at).abs() <= 60)
    };
    for early in 2..=6 {
        assert!(!into(0, early), "{early} ms");
        assert!(into(at, early), "the same rise at a drop is one, {early} ms");
    }
}

const RUN_UP_DROP: i64 = 20_120;

/// A song whose bars before its drop last `bar` ms, while the tempo of its grid says 2,000.
fn drifting_to_its_drop(bar: i64) -> TrackAnalysis {
    let (n, drop) = (Edge::LEVELS, RUN_UP_DROP);
    let mut head = Edge { levels: vec![26; n], parts: vec![180; 4 * n], ..Edge::default() };
    head.parts[2 * n..3 * n].fill(26);
    head.parts[100..n].fill(26);
    let beats = (-39..=40).map(|i: i64| crate::types::Beat { at_ms: drop + i * bar / 4, downbeat: i % 4 == 0, sure: true }).collect();
    profiled(TrackAnalysis { head: Some(head), drop_ms: drop, intro_end_ms: drop, intro_beats: beats, ..track(120.0) },
        |i| if i < 10 { held_back(i) } else { band(i) })
}

fn longest_run_up(b: &TrackAnalysis) -> TransitionPlan {
    moves::segues(&unmatched(&profiled(track(95.0), band), b, &dj())).into_iter().map(|m| m.plan)
        .filter(|p| p.reason.contains("on its hit")).min_by_key(|p| p.in_start_ms).expect("a run-up to the drop")
}

/// A band that drifts is not where one tempo counts it to be four bars before its drop. Where the count is a beat out the
/// bar starts it was measured to have say where to come in, and the drop still lands where it did.
#[test]
fn a_run_up_to_the_drop_starts_on_a_bar_of_the_song() {
    let (song, longest, drop) = (drifting_to_its_drop, longest_run_up, RUN_UP_DROP);
    let (counted, slips) = (longest(&song(2_000)), song(2_070));
    assert_eq!(counted.in_start_ms, drop - 8_000);
    let p = longest(&slips);
    assert_eq!(p.in_start_ms, drop - 4 * 2_070, "{p:?}");
    assert_eq!(hits_at(&p, drop), hits_at(&counted, drop), "the drop keeps its place");
    // Nearest the right bar all the same: nothing to correct.
    assert_eq!(longest(&song(2_040)).in_start_ms, drop - 8_000);
    // Not by guesswork: with a bar start missing on the way, or unsure where it would come in, and for no other hit.
    let spoiled = |f: fn(&mut TrackAnalysis)| { let mut b = slips.clone(); f(&mut b); longest(&b).in_start_ms };
    assert_eq!(spoiled(|b| { let i = b.intro_beats.iter().rposition(|x| x.downbeat && x.at_ms < 16_000).unwrap(); b.intro_beats[i].downbeat = false; }), drop - 8_000);
    assert_eq!(spoiled(|b| { let i = b.intro_beats.iter().position(|x| x.at_ms == 11_840).unwrap(); b.intro_beats[i].sure = false; }), drop - 8_000);
    assert_eq!(spoiled(|b| b.drop_ms = 0), drop - 8_000);
}

/// The bars are counted back from the one the drop starts. Where that one is a guess, so is every bar start before it.
#[test]
fn a_run_up_is_not_corrected_from_an_unsure_drop() {
    let (mut b, drop) = (drifting_to_its_drop(2_070), RUN_UP_DROP);
    assert_eq!(longest_run_up(&b).in_start_ms, drop - 4 * 2_070);
    b.intro_beats.iter_mut().find(|x| x.at_ms == drop).unwrap().sure = false;
    assert_eq!(longest_run_up(&b).in_start_ms, drop - 8_000);
}

/// A tracker that hears two beats to a bar where there are four changes nothing in how two songs are mixed.
#[test]
fn a_song_counted_in_twos_is_finished_like_one_in_fours() {
    let parts = || Some(Edge { levels: vec![22; Edge::LEVELS], parts: vec![30; 4 * Edge::LEVELS], ..Edge::default() });
    let a = profiled(TrackAnalysis { tail: parts(), lufs: -11.0, ..track(120.0) }, band);
    let b = profiled(TrackAnalysis { head: parts(), lufs: -11.0, ..track(122.0) }, band);
    let room = Room { out_dur: a.duration_ms, in_dur: b.duration_ms, max_len: 40_000, slows: None, loose: true, line: None, over: None };
    let mixed = |a: &TrackAnalysis| matched_pair((a, &b), room, &dj(), None, false, (a, &b), false).expect("they share a beat").finished(a, &b, room, &dj());
    assert_eq!(mixed(&TrackAnalysis { beats_per_bar: 2, ..a.clone() }), mixed(&a));
}

/// 2.4 s of next to nothing before a song's first loud beat are heard under the old song, not after it.
#[test]
fn a_switch_plays_a_silent_lead_in_under_the_old_song() {
    let a = profiled(track(128.0), band);
    let mut head = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
    head.levels[..12].fill(110);
    let b = profiled(TrackAnalysis { lufs: -11.0, intro_end_ms: 0, mixramp_start_ms: 2_400, ..track(94.0) }, band);
    let p = switched(&a, &TrackAnalysis { head: Some(head.clone()), ..b.clone() });
    let up = p.in_start_ms + p.bass_swap.map_or(0, |s| s.at_ms + s.len_ms) - p.in_delay_ms;
    assert!((2_200..=2_700).contains(&up), "its first beat is where the old song leaves: {up} {p:?}");
    head.levels.fill(22);
    let p = switched(&a, &TrackAnalysis { head: Some(head), mixramp_start_ms: 400, ..b });
    assert!(p.in_start_ms < 700 && p.bass_swap.is_none(), "{p:?}");
}

#[test]
fn a_dj_leaves_a_song_as_it_starts_to_fade() {
    // Full until 225 s, then down 2.5 dB a second, singing its chorus on.
    let mut tail = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
    tail.levels[225..].iter_mut().enumerate().for_each(|(i, l)| *l = 22 + i as u8);
    let a = TrackAnalysis { tail: Some(tail), lufs: -11.0, silence_end_ms: 238_500, vocal_start_ms: 10_000, vocal_end_ms: 238_000, ..track(120.0) };
    let (from, gone) = bridge::fades_from(&a, MixStyle::Dj).unwrap();
    assert!((226_000..=228_000).contains(&from) && gone > from + 2_000, "{from} {gone}");
    assert_eq!(bridge::fades_from(&a, MixStyle::ShortBlend).unwrap(), (gone, gone));
    // Timed words over a last chord are waited for.
    let mut chord = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
    chord.levels[270..].fill(70);
    let a = TrackAnalysis { tail: Some(chord), vocals: vec![crate::types::VocalSpan { start_ms: 236_000, end_ms: 237_000 }], ..a };
    assert_eq!(bridge::fades_from(&a, MixStyle::Dj), None);
    assert!(bridge::fades_from(&TrackAnalysis { vocals: Vec::new(), ..a.clone() }, MixStyle::Dj).is_some());
    // Someone humming on for 13 seconds after the band has gone is mixed over, not a last verse for half a minute,
    // nor one nearly as loud as the song.
    let hums = |from: usize, level: u8| {
        let mut tail = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
        tail.levels[from..].fill(level);
        bridge::fades_from(&TrackAnalysis { tail: Some(tail), vocals: Vec::new(), ..a.clone() }, MixStyle::Dj)
    };
    assert!(hums(236, 42).is_some_and(|(from, _)| (225_000..=228_000).contains(&from)), "{:?}", hums(236, 42));
    assert_eq!((hums(150, 42), hums(236, 32)), (None, None));
}

#[test]
fn a_last_line_over_a_drum_stop_is_not_a_recorded_fade() {
    let mut tail = Edge { levels: vec![22; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
    tail.levels[240..].fill(42);
    let line = 3 * Edge::LEVELS + 245..3 * Edge::LEVELS + 260;
    tail.parts[line.clone()].fill(42);
    let mut a = TrackAnalysis {
        tail: Some(tail), lufs: -11.0, silence_end_ms: 238_500,
        vocal_start_ms: 10_000, vocal_end_ms: 232_000, ..track(120.0)
    };
    assert_eq!(bridge::fades_from(&a, MixStyle::Dj), None);
    a.tail.as_mut().unwrap().parts[line].fill(68);
    assert!(bridge::fades_from(&a, MixStyle::Dj).is_some());
}

#[test]
fn a_quiet_opening_is_lifted_after_a_loud_song_and_let_go_before_it_fills_out() {
    let levels = |quiet: usize| {
        let mut head = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
        head.levels[..quiet].fill(46);
        Some(head)
    };
    let a = TrackAnalysis { tail: levels(0), lufs: -11.0, ..track(120.0) };
    let b = |quiet: usize| TrackAnalysis { head: levels(quiet), lufs: -11.0, ..track(90.0) };
    // Twelve dB under the last song for 30 s: five of them made up for, all given back by then.
    let mut p = plan(Some(&a), Some(&b(150)), 240_000, 240_000, &dj_apart());
    p.fader_ride = None;
    p.opening = None;
    bridge::lift(&mut p, &a, &b(150), MixStyle::ShortBlend);
    let ride = p.fader_ride.expect(&p.reason);
    let song = |wall: i64| p.in_start_ms + p.in_song_ms(p.duration_ms as f64) as i64 + wall - p.duration_ms;
    assert!(!ride.outgoing && (4.0..=5.0).contains(&ride.db) && song(ride.window.end_ms) <= 30_000, "{ride:?}");
    // The same mix without a quiet opening needs no lift of its own.
    p.fader_ride = None;
    bridge::lift(&mut p, &a, &b(0), MixStyle::ShortBlend);
    assert_eq!(p.fader_ride, None);
}

#[test]
fn a_bend_into_a_nearby_tempo_keeps_the_first_line() {
    let a = profiled(track(119.0), band);
    let b = TrackAnalysis { vocal_start_ms: 8_060, vocal_end_ms: 194_000, ..profiled(track(128.0), band) };
    let s = AutoMixSettings { max_transition_s: 9.0, ..dj() };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
    assert!(p.out_glide.is_none() && p.bend.is_some(), "{p:?}");
    assert_eq!(p.in_ratio_at(p.duration_ms as f64), 1.0);
    assert!(p.in_start_ms < b.vocal_start_ms);
}

#[test]
fn a_long_instrumental_opening_can_catch_a_slower_groove_before_the_first_line() {
    let drums = || Edge {
        levels: vec![20; Edge::LEVELS],
        parts: [20, 32, 44, 160].into_iter().flat_map(|x| std::iter::repeat_n(x, Edge::LEVELS)).collect(),
        ..Edge::default()
    };
    let a = TrackAnalysis { tail: Some(drums()), ..profiled(track(118.0), band) };
    let b = TrackAnalysis {
        head: Some(drums()), vocal_start_ms: 58_000, vocal_end_ms: 180_000,
        ..profiled(track(140.0), band)
    };
    let play = |a, b, s: &AutoMixSettings| plan(Some(a), Some(b), 240_000, 240_000, s);
    let p = play(&a, &b, &dj());
    assert!(p.kind.beat_matched(), "{}", p.reason);
    let glide = p.out_glide.expect(&p.reason);
    assert!(glide.to > 1.04 && glide.to <= 1.06 && glide.window.end_ms <= p.in_heard_ms());
    assert!(p.out_heard_ms(glide.window.end_ms as f64) >= 2.0 * bar_ms(&a) - 1.0);
    assert!((118.0 * glide.to - 140.0 * p.tempo_ratio).abs() < 0.01);
    assert!(p.in_start_ms as f64 + p.in_song_ms(p.out_fade_end_ms as f64) < b.vocal_start_ms as f64);
    let early = TrackAnalysis { vocal_start_ms: 1_000, ..b.clone() };
    let mut unlisted = b.clone();
    unlisted.head.as_mut().unwrap().parts[3 * Edge::LEVELS..][5..15].fill(22);
    let mut sung = a.clone();
    sung.tail.as_mut().unwrap().parts[3 * Edge::LEVELS..].fill(22);
    let tighter = AutoMixSettings { max_tempo_change_pct: 6.0, ..dj() };
    for p in [play(&a, &early, &dj()), play(&a, &unlisted, &dj()), play(&sung, &b, &dj()), play(&a, &b, &tighter)] {
        assert!(!p.kind.beat_matched(), "{}", p.reason);
    }
}

#[test]
fn a_dj_hardly_moves_the_song_that_plays_to_share_a_beat() {
    let bar = |bpm: f64| 240_000.0 / bpm;
    let b = quiet_opening(8);
    for bpm in [115.0, 138.0, 142.0, 145.0] {
        let a = track(bpm);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched(), "{bpm}: {}", p.reason);
        let to = p.out_glide.map_or(1.0, |g| g.to);
        assert!((1.0 - OLD_SLOWER - 1e-9..=1.0 + OLD_FASTER + 1e-9).contains(&to) && (p.tempo_ratio - 1.0).abs() <= NEXT_LIMIT + 1e-6, "{bpm}: {p:?}");
        if let Some(glide) = p.out_glide {
            assert!((glide.window.end_ms - glide.window.start_ms) as f64 >= (to - 1.0).abs() * 100.0 / DJ_RIDE_PCT[3] * 0.8 * bar(bpm), "over bars, not at once: {p:?}");
        }
        assert!((p.in_ratio_at((p.duration_ms + p.tempo_ramp_ms) as f64) - 1.0).abs() < 1e-6, "back at its own tempo");
    }
    // Further apart nobody is dragged along: each song stays at its own tempo.
    for bpm in [88.0, 95.0, 170.0] {
        let p = plan(Some(&track(bpm)), Some(&b), 240_000, 240_000, &dj());
        assert!(!p.kind.beat_matched() && p.out_glide.is_none() && p.tempo_ratio == 1.0, "{bpm}: {}", p.reason);
    }
}

#[test]
fn a_song_cut_on_its_first_beat_still_mixes() {
    let a = track(128.0);
    // Its first beat a few milliseconds before the file, as its grid counts it.
    let b = TrackAnalysis { beat_offset_ms: -12.0, intro_beat_offset_ms: -12.0, silence_start_ms: 0, ..quiet_opening(8) };
    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && p.in_start_ms == 0, "{}: {}", p.in_start_ms, p.reason);
}

#[test]
fn an_opening_fills_out_where_it_rises_for_bars() {
    let b = quiet_opening(12);
    assert_eq!(fills_out(&b), Some(b.intro_bars[12].start_ms as f64));
    // One quiet bar in a full opening is a break.
    let mut full = quiet_opening(0);
    full.intro_bars[16].level_db = -8.0;
    assert_eq!(fills_out(&full), None);
}

#[test]
fn duple_mixes_use_the_meter_at_the_transition() {
    let intro = TrackAnalysis { intro_beats_per_bar: 2, ..track(120.0) };
    let outro = TrackAnalysis { beats_per_bar: 2, ..track(120.0) };
    let mix = |a: &TrackAnalysis, b: &TrackAnalysis| {
        plan(Some(a), Some(b), 240_000, 240_000, &AutoMixSettings::default())
    };
    let p = mix(&outro, &intro);
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert_eq!((p.out_start_ms - 120).rem_euclid(1000), 0);
    assert_eq!(p.duration_ms % 1000, 0);
    // Against a song in four, two bars of two count as one: the mix two songs in four get.
    let laid = |p: &TransitionPlan| (p.kind, p.out_start_ms, p.in_start_ms, p.duration_ms);
    let fours = mix(&track(120.0), &track(120.0));
    assert_eq!(fours.kind, TransitionKind::BeatMatched, "{}", fours.reason);
    for (a, b) in [(&outro, &track(120.0)), (&track(120.0), &intro)] {
        assert_eq!(laid(&mix(a, b)), laid(&fours));
    }
    let waltz = TrackAnalysis { beats_per_bar: 3, ..track(120.0) };
    assert!(mix(&outro, &waltz).reason.contains("metres differ"));
    let corrupt = TrackAnalysis { intro_beats_per_bar: i32::MAX, ..outro.clone() };
    assert_eq!(mix(&outro, &corrupt).kind, TransitionKind::BeatMatched);
}

#[test]
fn waltz_mixes_in_threes_only() {
    let waltz = |bpm| TrackAnalysis { beats_per_bar: 3, ..track(bpm) };
    let p = plan(Some(&waltz(150.0)), Some(&waltz(150.0)), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    let bar = 3.0 * 60_000.0 / 150.0;
    let bars = p.duration_ms as f64 / bar;
    assert!((bars - bars.round()).abs() < 0.01, "{} ms is not whole bars of three", p.duration_ms);
    let n = (p.out_start_ms as f64 - 120.0) / (60_000.0 / 150.0);
    assert!((n - n.round()).abs() < 0.01 && (n.round() as i64).rem_euclid(3) == 0, "{}", p.out_start_ms);

    let p = plan(Some(&waltz(150.0)), Some(&track(150.0)), 240_000, 240_000, &AutoMixSettings::default());
    assert_ne!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    assert!(p.reason.contains("metres differ"), "{}", p.reason);
    // A row without a metre reads as 4/4.
    let p = plan(Some(&TrackAnalysis { beats_per_bar: 0, ..track(128.0) }), Some(&track(128.0)), 240_000, 240_000, &AutoMixSettings::default());
    assert_eq!(p.kind, TransitionKind::BeatMatched);
}

#[test]
fn switches_turn_effects_off() {
    let s = AutoMixSettings { bass_swap: false, filter_effects: false, ..Default::default() };
    let p = plan(Some(&track(128.0)), Some(&track(128.0)), 240_000, 240_000, &s);
    assert_eq!(p.kind, TransitionKind::BeatMatched);
    assert_eq!((p.bass_swap, p.low_pass, p.tempo_ratio, p.tempo_ramp_ms), (None, None, 1.0, 0));
    let s = AutoMixSettings { bass_swap: false, ..Default::default() };
    let p = plan(Some(&track(128.0)), Some(&track(170.0)), 240_000, 240_000, &s);
    assert!(p.bass_swap.is_none() && p.in_high_pass.is_some(), "{p:?}");
}

#[test]
fn a_next_song_that_follows_keeps_doing_so_until_the_old_one_is_on_its_way_out() {
    use crate::types::Rate;
    let mut p = blank(TransitionKind::BeatMatched, 0, 0, 20_000, String::new());
    (p.out_fade_start_ms, p.out_fade_end_ms) = (12_000, 20_000);
    let rate = |at_ms: f64, speed: f64| Rate { at_ms, speed };
    p.in_rates = vec![rate(0.0, 1.05), rate(8_000.0, 1.05), rate(12_000.0, 1.0)];
    p.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Voice, from_ms: 0, at_ms: 14_000, db: -60.0 });
    let mut later = p.clone();
    later.held_back.as_mut().unwrap().from_ms = 11_000;
    let first = later.in_song_ms(11_000.0);
    hold_tempo(&mut later);
    assert!((later.in_song_ms(later.held_back.unwrap().from_ms as f64) - first).abs() < 1.0, "the same first word waits");
    let bar = p.in_song_ms(14_000.0);
    hold_tempo(&mut p);
    assert!((p.in_song_ms(p.held_back.unwrap().at_ms as f64) - bar).abs() < 1.0, "the singer waiting comes in on the same bar");
    assert_eq!(p.in_rates, [rate(0.0, 1.05), rate(8_000.0, 1.05), rate(18_000.0, 1.05), rate(22_000.0, 1.0)]);
    // One that stays at its tempo, or goes back later than that already, is left as it is.
    for rates in [vec![rate(0.0, 1.05), rate(8_000.0, 1.05)], vec![rate(0.0, 1.05), rate(19_000.0, 1.05), rate(21_000.0, 1.0)], vec![]] {
        p.in_rates = rates.clone();
        hold_tempo(&mut p);
        assert_eq!(p.in_rates, rates);
    }
}

/// Both ends with every part listened for, a voice only over the given blocks.
fn listened(sung: std::ops::Range<usize>) -> Option<Edge> {
    let mut edge = Edge { levels: vec![18; Edge::LEVELS], parts: vec![24; 4 * Edge::LEVELS], ..Edge::default() };
    let voice = &mut edge.parts[3 * Edge::LEVELS..];
    voice.fill(180);
    voice[sung].fill(24);
    Some(edge)
}

/// The grid of the last bars gives out, so the only mix on the beat is out of an earlier phrase. A breakdown there leads to
/// the last chorus, and that is what the song has been building to.
#[test]
fn an_early_exit_never_costs_the_last_chorus() {
    let drop = 206_120;
    let bar = |i: usize| match i {
        10..=15 => BarProfile { level_db: -8.0, low_db: -14.0, pulse: 0.4, change: if i == 10 { 1.0 } else { 0.0 }, ..band(i) },
        _ => BarProfile { change: if i % 8 == 0 { 1.0 } else { 0.0 }, ..band(i) },
    };
    for sung in [false, true] {
        let mut a = profiled(TrackAnalysis { last_drop_ms: drop, outro_grid_from_ms: 100, outro_grid_to_ms: 202_000, ..track(120.0) }, bar);
        if sung {
            (a.vocal_start_ms, a.vocal_end_ms) = (10_000, 237_000);
            a.outro_bars[16..].iter_mut().for_each(|x| x.voice = 1.0);
        }
        for parts in [false, true] {
            let mut b = profiled(track(120.0), band);
            if parts { (a.tail, b.head) = (listened(if sung { 130..285 } else { 0..0 }), listened(0..0)); }
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            assert!(p.out_start_ms + p.out_fade_start_ms >= drop + 4_000, "sung {sung}, parts {parts}: {p:?}");
            check_skip(&p, &a, &b, 240_000);
            // With no chorus to come, the same early mix is as good as it was.
            if !sung {
                let p = plan(Some(&TrackAnalysis { last_drop_ms: 0, ..a.clone() }), Some(&b), 240_000, 240_000, &dj());
                assert!(p.kind.beat_matched() && p.reason.contains("left a phrase sooner"), "{}", p.reason);
            }
        }
    }
}

/// The only mix on the beat is out of an earlier phrase, and someone sings after it. It may cost a word or a line, not a verse.
#[test]
fn an_early_exit_never_costs_a_verse() {
    let bar = |i: usize| match i {
        10..=15 => BarProfile { level_db: -8.0, low_db: -14.0, pulse: 0.4, change: if i == 10 { 1.0 } else { 0.0 }, ..band(i) },
        _ => BarProfile { change: if i % 8 == 0 { 1.0 } else { 0.0 }, ..band(i) },
    };
    for (blocks, early) in [(5, true), (30, true), (50, false), (150, false)] {
        let mut a = profiled(TrackAnalysis { outro_grid_from_ms: 100, outro_grid_to_ms: 202_000, ..track(120.0) }, bar);
        let mut b = profiled(track(120.0), band);
        (a.vocal_start_ms, a.vocal_end_ms) = (10_000, 180_000 + Edge::LEVEL_MS * (130 + blocks));
        (a.tail, b.head) = (listened(130..130 + blocks as usize), listened(0..0));
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(p.reason.contains("left a phrase sooner"), early, "{blocks} sung: {}", p.reason);
        assert!(last_line::lost_s(&p, &a) <= SOONER_LOST_S, "{blocks} sung: {p:?}");
    }
}

#[test]
fn a_short_song_is_not_left_halfway() {
    let bar = |i: usize| BarProfile { change: if i % 8 == 0 { 1.0 } else { 0.0 }, ..band(i) };
    for (duration, grid) in [(50_000, 20_000), (60_000, 30_000), (70_000, 48_000)] {
        let a = profiled(TrackAnalysis { duration_ms: duration, silence_end_ms: duration, mixramp_end_ms: duration - 1_000, outro_start_ms: duration - 12_000,
            outro_grid_from_ms: 1, outro_grid_to_ms: grid, ..track(120.0) }, bar);
        let p = plan(Some(&a), Some(&track(120.0)), duration, 240_000, &dj());
        let left = duration as f64 - p.out_start_ms as f64 - p.out_held_ms();
        assert!(left <= MAX_SKIP_MS as f64, "{left} ms of {duration} unheard: {p:?}");
    }
}

#[test]
fn a_short_song_is_not_cued_into_its_ending() {
    let bar = 240_000.0 / 97.0;
    // Its drums come in 40 of 60 seconds in, and 25 of 50.
    for (duration, hit) in [(60_000, 16), (50_000, 10)] {
        let at = (120.0 + f64::from(hit) * bar) as i64;
        let mut b = TrackAnalysis { duration_ms: duration, silence_end_ms: duration, mixramp_end_ms: duration - 1_000, drop_ms: at, intro_end_ms: at, head: listened(0..0), ..track(97.0) };
        b.intro_bars = bars(120.0, bar, (duration as f64 / bar) as usize, &|i| if i < hit as usize { BarProfile { level_db: -9.0, low_db: -20.0, pulse: 0.1, ..band(i) } } else { band(i) });
        let quiet = (at / Edge::LEVEL_MS) as usize;
        let head = b.head.as_mut().unwrap();
        head.levels[..quiet].fill(40);
        head.parts[..quiet].fill(180);
        let a = TrackAnalysis { tail: listened(0..0), ..profiled(track(120.0), band) };
        let p = plan(Some(&a), Some(&b), 240_000, duration, &dj());
        assert!(p.in_start_ms <= MAX_SKIP_MS, "{p:?}");
    }
}

/// A file can hold more silence than music. The mix takes its share of what is heard.
#[test]
fn silence_after_the_music_is_no_room_for_a_mix() {
    let (duration, end, at) = (70_000, 46_666, 32_120);
    let mut b = TrackAnalysis { duration_ms: duration, silence_end_ms: end, mixramp_end_ms: end - 1_000, drop_ms: at, intro_end_ms: at, ..track(120.0) };
    b.intro_bars = bars(120.0, 2_000.0, 23, &|i| if i < 16 { held_back(i) } else { band(i) });
    let a = profiled(track(120.0), band);
    let p = plan(Some(&a), Some(&b), 240_000, duration, &dj());
    let alone = p.in_start_ms as f64 + p.in_song_ms(p.duration_ms as f64);
    assert!(p.duration_ms <= end / 3 && p.in_start_ms <= MAX_SKIP_MS && alone < 0.7 * end as f64, "alone from {alone}: {p:?}");
}

/// Off means off: an album in order runs on, whatever its last chorus does.
#[test]
fn protection_leaves_a_gapless_pair_alone() {
    let a = TrackAnalysis { last_drop_ms: 206_120, ..profiled(track(120.0), band) };
    let p = plan(Some(&a), Some(&track(120.0)), 240_000, 240_000, &AutoMixSettings { gapless: true, ..dj() });
    assert_eq!((p.kind, p.out_start_ms, p.in_start_ms, p.duration_ms), (TransitionKind::Gapless, 240_000, 0, 0));
}

/// A breakdown, then a last chorus of `chorus` bars whose beat gives out after two, both ends listened for. The next
/// song is as fast, or a fifth slower with a quiet opening and a voice before its drop.
fn chorus_without_a_beat(bpm: f64, chorus: usize, slower: bool) -> (TrackAnalysis, TrackAnalysis) {
    let first = 32 - chorus;
    let mut a = profiled(track(bpm), |i| {
        let change = if i == first || i + 4 == first || i % 8 == 0 { 1.0 } else { 0.0 };
        if i < first && i + 4 >= first { BarProfile { level_db: -8.0, low_db: -14.0, pulse: 0.4, change, ..band(i) } } else { BarProfile { change, ..band(i) } }
    });
    a.last_drop_ms = a.outro_bars[first].start_ms;
    (a.outro_grid_from_ms, a.outro_grid_to_ms) = (1, a.last_drop_ms + (480_000.0 / bpm) as i64);
    a.tail = listened(0..0);
    let mut b = profiled(track(if slower { 0.8 * bpm } else { bpm }), |i| if slower && i < 8 { held_back(i) } else { band(i) });
    b.head = listened(0..0);
    if slower {
        (b.drop_ms, b.intro_end_ms) = (b.intro_bars[8].start_ms, b.intro_bars[8].start_ms);
        (b.vocal_start_ms, b.vocal_end_ms) = (b.intro_bars[4].start_ms, 200_000);
        b.head = listened((b.vocal_start_ms / Edge::LEVEL_MS) as usize..Edge::LEVELS);
    }
    (a, b)
}

#[test]
fn a_chorus_whose_beat_gives_out_is_played_before_a_natural_change() {
    for (bpm, chorus) in [(120.0, 8), (140.0, 10), (174.0, 8)] {
        let (a, b) = chorus_without_a_beat(bpm, chorus, false);
        let mut sung = a.clone();
        (sung.vocal_start_ms, sung.vocal_end_ms) = (10_000, a.last_drop_ms + 6_000);
        let block = |ms: i64| ((ms - 180_000) / Edge::LEVEL_MS) as usize;
        sung.tail = listened(block(a.last_drop_ms)..block(sung.vocal_end_ms));
        let s = dj();
        let on_beat = arrange(Some(&a), Some(&b), 240_000, 240_000, &s).0;
        assert!(on_beat.kind.beat_matched() && protection::covers_drop(&on_beat, &a, &b, 240_000), "{bpm}: {on_beat:?}");
        let later = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert!(later.reason.contains("the beat gives out"), "{}", later.reason);
        // A last word lost, or a bare cut, is not worth it.
        let room = Room::new(Some(&a), Some(&b), 240_000, 240_000, &s);
        let waits = |p: &TransitionPlan, a: &TrackAnalysis| protection::worth_waiting(&on_beat, p, a, &b, room, &s);
        assert!(waits(&later, &a));
        assert!(!waits(&later, &TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 239_500, ..a.clone() }));
        assert!(!waits(&TransitionPlan { reverb: None, ..later }, &a));
        for a in [a, sung] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert!(!protection::covers_drop(&p, &a, &b, 240_000) && !p.kind.beat_matched(), "{bpm}: {p:?}");
            // At both songs' own speeds, the last word sung and the old song ringing on under the next.
            assert!(p.tempo_ratio == 1.0 && p.out_rates.is_empty() && p.in_rates.is_empty() && p.out_glide.is_none(), "{p:?}");
            assert!(sung_cut_s(&p, &a, s.style) == 0.0 && p.reverb.is_some() && p.duration_ms >= 5_000, "{p:?}");
            check_skip(&p, &a, &b, 240_000);
        }
    }
}

#[test]
fn an_exit_made_sooner_stops_short_of_covering_the_last_drop() {
    for (bpm, chorus) in [(120.0, 8), (140.0, 10), (174.0, 8)] {
        let (a, b) = chorus_without_a_beat(bpm, chorus, true);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(!protection::covers_drop(&p, &a, &b, 240_000), "{bpm}: {p:?}");
        check_skip(&p, &a, &b, 240_000);
    }
}

#[test]
fn only_a_measured_change_replaces_the_mix_on_the_beat() {
    // Nobody has listened to these: a clean change is a guess, and the shared beat is not.
    let (a, b) = chorus_without_a_beat(120.0, 8, false);
    let (plain_a, plain_b) = (TrackAnalysis { tail: None, ..a.clone() }, TrackAnalysis { head: None, ..b.clone() });
    assert!(plan(Some(&plain_a), Some(&plain_b), 240_000, 240_000, &dj()).kind.beat_matched());
    // The next song's drop on that very beat is a trade, and stays one.
    let mut hits = profiled(TrackAnalysis { drop_ms: 16_120, intro_end_ms: 16_120, ..b.clone() }, |i| if i < 8 { held_back(i) } else { band(i) });
    hits.head = b.head.clone();
    let p = plan(Some(&a), Some(&hits), 240_000, 240_000, &dj());
    assert!(p.kind.beat_matched() && p.reason.contains("double drop"), "{p:?}");
    // A plain crossfade and a gapless pair are not a DJ's to rearrange.
    let short = AutoMixSettings::default();
    assert_eq!(plan(Some(&a), Some(&b), 240_000, 240_000, &short), arrange(Some(&a), Some(&b), 240_000, 240_000, &short).0);
    assert_eq!(plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { gapless: true, ..dj() }).kind, TransitionKind::Gapless);
}
