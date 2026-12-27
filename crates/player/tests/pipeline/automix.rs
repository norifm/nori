//! AutoMix end to end: measuring ahead, planning from analyses, and beat-matched stretched mixes.

use nori_player::automix::synth::Synth;
use nori_player::automix::ANALYSIS_VERSION;
use nori_player::sim::{prefs_off, Audio, Player, Track};
use nori_player::transitions::TransitionPrefs;
use nori_player::types::TrackAnalysis;

use crate::common::par_map;

/// Thirty-two seconds of drums at `bpm` (a song needs thirty to be kept as measured), in stereo.
fn song(id: &str, bpm: f64) -> Track {
    let mut s = Synth::new(bpm);
    // At the analyser's own rate, so measuring costs no resampling.
    s.rate = 22_050;
    s.secs = 32.0;
    s.noise = 0.01;
    let stereo: Vec<i16> = s.render().iter().flat_map(|v| [(v * 0.7 * 32767.0).round() as i16; 2]).collect();
    Track::new(id, Audio::pcm(22_050, 2, &stereo))
}

/// What measuring one of [`song`]'s songs finds: its tempo on a steady grid from the first beat, music
/// from end to end.
fn measured(id: &str, bpm: f64) -> TrackAnalysis {
    TrackAnalysis {
        song_id: id.into(),
        analysis_version: ANALYSIS_VERSION,
        duration_ms: 32_000,
        bpm,
        bpm_confidence: 1.0,
        beat_offset_ms: 250.0,
        stability: 1.0,
        downbeat_confidence: 1.0,
        lufs: -14.0,
        silence_end_ms: 32_000,
        mixramp_end_ms: 32_000,
        intro_end_ms: 250,
        outro_start_ms: 16_250,
        outro_bpm: bpm,
        outro_bpm_confidence: 1.0,
        outro_beat_offset_ms: 250.0,
        outro_stability: 1.0,
        intro_bpm: bpm,
        intro_bpm_confidence: 1.0,
        intro_beat_offset_ms: 250.0,
        intro_stability: 1.0,
        ..Default::default()
    }
}

fn automix() -> TransitionPrefs {
    TransitionPrefs { auto_mix: true, auto_mix_max_s: 16, ..prefs_off() }
}

#[test]
fn enabling_measures_and_matches() {
    let mut p = Player::new(vec![song("a", 120.0), song("b", 123.0), song("c", 120.0)]);
    p.play_from(0);
    p.run_for(2_000);
    assert!(p.app.logged("planFor: off"), "{:?}", p.app.log);
    p.set_prefs(automix());
    assert!(p.app.logged("measuring ahead: 3 of 3 unmeasured, 0 not on the device yet"), "measuring starts: {:?}", p.app.log);
    for (id, bpm) in [("a", 120.0), ("b", 123.0), ("c", 120.0)] {
        let a = p.app.analyses.get(id).unwrap_or_else(|| panic!("{id} measured: {:?}", p.app.log));
        assert!((a.bpm - bpm).abs() < 0.5, "{id}: {} bpm", a.bpm);
    }
    // Planned from the measurements: bar-aligned, and b slowed to a's tempo for the overlap.
    assert!(p.run_until(12_000, |p| p.app.logged("transition a -> b: BeatMatched")), "{:?}", p.app.log);
    let plan = p.app.log.iter().rfind(|l| l.contains("transition a -> b")).unwrap().clone();
    assert!(plan.contains("tempo x0.976"), "{plan}");
    assert!(p.run_until(70_000, |p| p.mixing()), "the mix is heard");
    assert!(p.app.logged("mixing: the next track arrived"), "{:?}", p.app.log);
    assert!(p.run_until(30_000, |p| p.current() == Some(1)), "b plays out of the mix");
    // The clock runs in b's own time: slowed to a's tempo through the mix and eased back to its own
    // after (a 2.4 % change eases back over 32 beats, most of what is left of b), so five seconds heard
    // are between 4.88 and 5 of b's - never five seconds of the output's own, which fell behind the music
    // and leapt where b's timestamps came back. Read where it is heard: b's ending is held from its plan's start, before
    // its ease back ends, and a held ending counts as played.
    p.run_for(9_000);
    let shown = |p: &mut Player| {
        let seen = p.bar();
        (seen.index.or(p.current()), seen.ms)
    };
    let (from, a) = shown(&mut p);
    p.run_for(5_000);
    let (to, b) = shown(&mut p);
    let moved = b - a;
    assert_eq!((from, to), (Some(1), Some(1)), "b heard throughout");
    assert!((4_878 - 20..=5_020).contains(&moved) && moved < 4_990, "{moved} ms of b in 5 s");
    assert!(p.run_to_end(120_000), "the queue plays to its end");
    assert_eq!(p.app.log.iter().filter(|l| l.contains("mixing: the next track arrived")).count(), 2, "{:?}", p.app.log);
    assert!(!p.app.logged("letting the ending play"), "{:?}", p.app.log);
    assert!(p.sink.gaps.is_empty(), "no hole through a stretched mix: {:?}", p.sink.gaps);
    assert_eq!(p.sink.timestamp_jumps, 0, "the stretch's own clock never reads as a jump");
}

#[test]
fn stretched_mix_rate_converted() {
    let mut b = Synth::new(123.0);
    (b.rate, b.secs, b.noise) = (24_000, 32.0, 0.01);
    let b: Vec<i16> = b.render().iter().flat_map(|v| [(v * 0.7 * 32767.0).round() as i16; 2]).collect();
    let mut p = Player::new(vec![song("a", 120.0), Track::new("b", Audio::pcm(24_000, 2, &b)), song("c", 120.0)]);
    // Measured as the synth made them, so this test spends its time on the mix and not the analysis.
    p.measure_on_move = false;
    for (id, bpm) in [("a", 120.0), ("b", 123.0), ("c", 120.0)] {
        p.app.analyses.insert(id.into(), measured(id, bpm));
    }
    p.play_from(0);
    p.set_prefs(automix());
    assert!(p.run_until(12_000, |p| p.app.logged("transition a -> b: BeatMatched")), "{:?}", p.app.log);
    assert!(p.run_to_end(120_000), "{:?}", p.app.log);
    assert!(p.app.logged("converting 24000 Hz x2 -> 22050 Hz x2"), "{:?}", p.app.log);
    assert_eq!(p.app.log.iter().filter(|l| l.contains("mixing: the next track arrived")).count(), 2, "{:?}", p.app.log);
    assert_eq!(p.sink.rebuilds, 0);
    assert!(p.sink.gaps.is_empty(), "{:?}", p.sink.gaps);
    assert_eq!(p.sink.timestamp_jumps, 0);
}

#[test]
fn analysis_kept_only_whole() {
    let mut p = Player::with_prefs(vec![song("a", 118.0), song("b", 118.0)], automix());
    p.app.measure_playing = true;
    p.measure_on_move = false;
    p.play_from(0);
    assert!(p.run_until(70_000, |p| p.app.analyses.contains_key("a")), "{:?}", p.app.log);
    assert!((p.app.analyses["a"].bpm - 118.0).abs() < 0.5, "{}", p.app.analyses["a"].bpm);
    // A song cut short by a seek is not an analysis of the song. The seek lands a couple of seconds
    // before the mix out of a, which starts at 20.6 s: the synth stops part way through a bar, an
    // ending the planner leaves before (`exit_ms`).
    p.run_for(3_000);
    p.seek(18_000);
    // Thirty seconds on, well into b: had a partial hearing been kept, it would be there by now.
    p.run_for(30_000);
    assert_eq!(p.current_id().map(|k| k.id).as_deref(), Some("b"), "b plays: {:?}", p.app.log);
    assert!(!p.app.analyses.contains_key("b"), "b was heard in part only: {:?}", p.app.log);
}

#[test]
fn a_song_measured_elsewhere_is_not_measured_again_as_it_plays() {
    let mut p = Player::with_prefs(vec![song("a", 118.0), song("b", 118.0)], automix());
    p.app.measure_playing = true;
    p.measure_on_move = false;
    p.play_from(0);
    p.run_for(5_000);
    // Measured ahead from its download meanwhile: the planner asks again.
    p.app.analyses.insert("a".into(), measured("a", 118.0));
    p.replan_ending();
    assert!(p.run_until(70_000, |p| p.current_id().map(|k| k.id).as_deref() == Some("b")), "{:?}", p.app.log);
    assert!(!p.app.log.iter().any(|l| l.starts_with("analysed a")), "a measured once: {:?}", p.app.log);
}

/// The measurements can land once a song is past where its mix would have begun. The fade planned before them can still be
/// heard whole, so it plays, and whoever asks for the plan gets that one: a jam's guests would play a mix the host does not.
#[test]
fn a_mix_planned_too_late_leaves_the_one_before() {
    let minute = |id: &str| {
        let mut s = Synth::new(118.0);
        (s.rate, s.secs) = (22_050, 60.0);
        let stereo: Vec<i16> = s.render().iter().flat_map(|v| [(v * 0.7 * 32767.0).round() as i16; 2]).collect();
        Track::new(id, Audio::pcm(22_050, 2, &stereo))
    };
    let mut p = Player::with_prefs(vec![minute("a"), minute("b")], automix());
    p.measure_on_move = false;
    p.play_from(0);
    p.seek(34_000);
    p.run_for(1_000);
    let fade = p.mix_out(0);
    assert!(p.app.logged("EqualPowerFade 12000 ms at 48000"), "{:?}", p.app.log);
    for id in ["a", "b"] {
        // Its music ends 15 s before the song does, so its mix would have begun some ten seconds before that.
        let end = 45_000;
        let heard = TrackAnalysis { duration_ms: 60_000, silence_end_ms: end, mixramp_end_ms: end, outro_start_ms: 32_750, ..measured(id, 118.0) };
        p.app.analyses.insert(id.into(), heard);
    }
    p.replan_ending();
    assert!(p.app.logged("a is not made again from 32792 ms"), "planned before the place: {:#?} at {}", p.app.log, p.position_ms());
    assert_eq!((p.mix_out(0), p.app.ends_by.last().map(|e| e.1)), (fade, Some(Some(48_000))), "{:?}", p.app.log);
    assert!(p.run_until(20_000, |p| p.mixing()), "the fade is heard: {:?}", p.app.log);
    assert!(!p.app.logged("late hold"), "{:?}", p.app.log);
}

#[test]
fn unmeasured_fade_bar_waits() {
    // The first boundary on a phone that has never heard these songs: they were still on their way
    // when measuring ahead looked, so nothing is measured. The planner fades blind, and the page must
    // not put the next title up while the last song plays on at the start of that fade.
    let prefs = TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..prefs_off() };
    let mut p = Player::with_prefs(vec![song("a", 120.0), song("b", 96.0), song("c", 120.0)], prefs);
    p.measure_on_move = false;
    p.play_from(0);
    assert!(p.run_until(5_000, |p| p.app.logged("transition a -> b: EqualPowerFade 10666 ms at 21334")), "{:?}", p.app.log);
    assert!(p.app.logged("not analysed"), "{:?}", p.app.log);
    assert!(p.app.analyses.is_empty(), "nothing was measured: {:?}", p.app.log);
    assert!(p.run_until(30_000, |p| p.mixing()), "the fade is heard: {:?}", p.app.log);
    // An equal-power fade as long as the songs allow (a third of one): b is the louder from its middle
    // on, and not before.
    let mut on_a = 0;
    // The song the page shows: the one the ear is on, else the player's own.
    let shown = |p: &mut Player| p.bar().index.or(p.current());
    while shown(&mut p) == Some(0) {
        p.run_for(100);
        on_a += 100;
        assert!(on_a <= 6_500, "a handed over by the middle of the fade");
    }
    assert!((5_200..=5_500).contains(&on_a), "a is shown until the fade's middle: {on_a} ms");
    assert_eq!(shown(&mut p), Some(1));
    let seen = p.bar();
    assert!((5_200..5_700).contains(&seen.ms), "b is entered where it is heard, halfway through the fade: {}", seen.ms);
    // Once the whole fade has been heard nothing is left of it: a player that wakes while a mix is
    // named would otherwise wake four times a second until the next ending.
    assert!(p.run_until(12_000, |p| !p.mixing()), "{:?}", p.app.log);
    p.run_for(1_000);
    assert!(p.heard().from.is_none() && p.heard().id.is_none(), "{:?}", p.heard());
    assert!(p.run_to_end(120_000), "the queue plays to its end: {:?}", p.app.log);
    assert_eq!(p.app.log.iter().filter(|l| l.contains("mixing: the next track arrived")).count(), 2, "{:?}", p.app.log);
    assert!(!p.app.logged("letting the ending play"), "{:?}", p.app.log);
    assert!(p.sink.gaps.is_empty(), "{:?}", p.sink.gaps);
}

/// The songs the page shows from the start of the queue to its end, sampled every `step_ms`, each change
/// once: a page that goes back to a song it has left shows up as that song twice.
fn shown_run(p: &mut Player, step_ms: i64) -> Vec<usize> {
    let mut run: Vec<usize> = Vec::new();
    let mut waited = 0;
    while !p.ended() && waited < 200_000 {
        if let Some(i) = p.bar().index.or(p.current()) {
            if run.last() != Some(&i) {
                run.push(i);
            }
        }
        p.run_for(step_ms);
        waited += step_ms;
    }
    run
}

/// At phone buffer depths the player can already be holding B for
/// the next mix while the speakers are still playing A into B.
#[test]
fn a_queued_transition_cannot_take_over_the_audible_one() {
    for capacity_us in [18_000_000, 24_000_000, 45_000_000] {
        check_queued_transition(capacity_us);
    }
}

fn queued_transitions(capacity_us: i64) -> Player {
    let tracks = ["a", "b", "c"].map(|id| Track::new(id, Audio::pcm(8_000, 1, &vec![2000; 30 * 8000])));
    let mut p = Player::with_prefs(tracks.into(), TransitionPrefs { auto_mix: true, auto_mix_max_s: 10, ..prefs_off() });
    p.measure_on_move = false;
    p.sink.capacity_us = capacity_us;
    p.play_from(0);
    p
}

#[test]
fn releasing_a_mix_keeps_the_song_and_time_that_were_heard() {
    for (ms, song) in [(12_000, 0), (23_000, 0), (27_000, 1), (32_000, 1), (43_000, 1), (47_000, 2)] {
        let mut p = queued_transitions(24_000_000);
        p.run_for(ms);
        p.pause();
        let heard = p.sink.heard_frames as i64 / 8;
        let (i, at) = p.release().unwrap();
        assert_eq!(i, song, "released at {heard} ms");
        assert!(at.abs_diff(heard - song as i64 * 20_000) < 10, "released at {heard} ms, resumes at {at} ms on {i}");
    }
}

fn check_queued_transition(capacity_us: i64) {
    let mut p = queued_transitions(capacity_us);
    for _ in 0..600 {
        p.run_for(100);
        let at = p.sink.heard_frames as i64 / 8;
        if at.abs_diff(25_000) < 100 || at.abs_diff(45_000) < 100 {
            continue;
        }
        let seen = p.bar();
        let want = usize::from(at > 25_000) + usize::from(at > 45_000);
        assert_eq!(seen.index.or(p.current()), Some(want), "at {at} ms: {:?} {:?}", p.heard(), p.app.log);
        assert!((seen.ms - (at - want as i64 * 20_000)).abs() < 100, "at {at} ms: {seen:?} {:?}", p.heard());
        if at % 10_000 > 100 && at % 10_000 < 9900 {
            let mix = match at {
                20_000..30_000 => Some(0),
                40_000..50_000 => Some(1),
                _ => None,
            };
            assert_eq!(p.mix_from(), mix, "at {at} ms: {:?}", p.heard());
            if let Some(from) = mix {
                assert!(p.mix_position_ms().unwrap().abs_diff(at - from as i64 * 20_000) < 100);
            }
        }
    }
    assert!(p.run_to_end(12_000), "{}", p.words());
    assert!(p.sink.gaps.is_empty());
}

#[test]
fn page_changes_once_per_song() {
    // The engine lets the mix go once the whole of it has been heard, and the player moves on to the
    // next song at about the same moment. Whichever comes first, the page must not go back to the song
    // it has left for the moment in between: that is the old cover flashing up after the new one.
    for (measured_ahead, max_s) in [(true, 16), (false, 12)] {
        let prefs = TransitionPrefs { auto_mix: true, auto_mix_max_s: max_s, ..prefs_off() };
        let mut p = Player::with_prefs(vec![song("a", 120.0), song("b", 120.0), song("c", 120.0)], prefs);
        p.measure_on_move = false;
        if measured_ahead {
            for id in ["a", "b", "c"] {
                p.app.analyses.insert(id.into(), measured(id, 120.0));
            }
        }
        p.play_from(0);
        let run = shown_run(&mut p, 5);
        assert_eq!(run, vec![0, 1, 2], "measured ahead {measured_ahead}: {:?}", p.app.log);
    }
}

#[test]
fn shuffle_keeps_the_audible_mix() {
    let tracks = vec![song("a", 120.0), song("b", 123.0), song("c", 118.0), song("d", 121.0)];
    let make = |deep, seed, shuffling| {
        let mut p = Player::with_prefs(tracks.clone(), automix());
        p.sink.deep = deep;
        for (id, bpm) in [("a", 120.0), ("b", 123.0), ("c", 118.0), ("d", 121.0)] {
            p.app.analyses.insert(id.into(), measured(id, bpm));
        }
        p.play_from(0);
        p.queue.live.set_shuffle(shuffling, seed);
        p.queue_changed();
        p.replan_ending();
        assert!(p.run_until(40_000, |p| p.mixing()), "the first mix is audible");
        p.run_for(500);
        p
    };
    let groups: Vec<_> = [false, true].into_iter().flat_map(|deep| (0..8).flat_map(move |seed| [false, true].map(move |on| (deep, seed, on)))).collect();
    par_map(&groups, |&(deep, seed, shuffling)| {
        let mut reference = make(deep, seed, shuffling);
        assert!(reference.run_until(32_000, |p| !p.mixing()), "the original mix finishes");
        let want_id = reference.current_id();
        let want_samples = reference.sink.heard_samples();
        let want_ms = reference.now_ms;
        for delay_ms in [0, 50, 500] {
            let mut shuffled = make(deep, seed, shuffling);
            shuffled.queue.live.set_shuffle(!shuffling, seed);
            shuffled.run_for(delay_ms);
            shuffled.queue_changed();
            shuffled.replan_ending();
            shuffled.run_for(want_ms - shuffled.now_ms);
            assert_eq!(shuffled.current_id(), want_id, "the incoming song survives shuffle: deep={deep}, seed={seed}, delay={delay_ms}, initially shuffled={shuffling}");
            assert!(shuffled.sink.heard_samples() == want_samples, "shuffle preserves the audible mix: deep={deep}, seed={seed}, delay={delay_ms}, initially shuffled={shuffling}");
            assert!(shuffled.sink.gaps.is_empty());
            assert_eq!(shuffled.sink.timestamp_jumps, 0);
        }
    });
}

#[test]
fn shuffle_between_turns_keeps_the_mix() {
    let tracks = vec![song("a", 120.0), song("b", 123.0), song("c", 118.0), song("d", 121.0)];
    let make = |index| {
        let mut p = Player::with_prefs(tracks.clone(), automix());
        p.sink.deep = true;
        for (id, bpm) in [("a", 120.0), ("b", 123.0), ("c", 118.0), ("d", 121.0)] {
            p.app.analyses.insert(id.into(), measured(id, bpm));
        }
        p.play_from(index);
        p
    };
    let refs: Vec<_> = (0..3)
        .map(|index| {
            let mut reference = make(index);
            assert!(reference.run_until(40_000, |p| p.mixing()));
            let start = reference.now_ms;
            reference.run_for(100);
            assert!(reference.run_until(32_000, |p| !p.mixing()));
            (start, reference.now_ms, reference.current_id(), reference.sink.heard_samples())
        })
        .collect();
    // Without a turn for as long as what is written lasts: past it the device runs dry, whatever a command does.
    let written = |index: usize, lag_ms: i64| {
        let mut p = make(index);
        p.run_for(refs[index].0 - lag_ms - p.now_ms);
        p.sink.advance((lag_ms + 100) * 1000);
        p.sink.gaps.is_empty()
    };
    let lags: Vec<_> = (0..3).flat_map(|index| [100, 1000, 5000].map(|lag| (index, lag))).filter(|&(index, lag)| written(index, lag)).collect();
    assert!([100, 1000, 5000].iter().all(|lag| lags.iter().any(|l| l.1 == *lag)), "{lags:?}");
    let cases: Vec<_> = lags.into_iter().flat_map(|(index, lag)| (0..4).map(move |seed| (index, lag, seed))).collect();
    par_map(&cases, |&(index, lag_ms, seed)| {
        let (start, want_ms, ref want_id, ref want_samples) = refs[index];
        let mut shuffled = make(index);
        shuffled.run_for(start - lag_ms - shuffled.now_ms);
        assert!(!shuffled.mixing(), "first mix at {start}, shuffled at {}", shuffled.now_ms);
        shuffled.sink.advance((lag_ms + 100) * 1000);
        shuffled.clock(shuffled.now_ms + lag_ms + 100);
        shuffled.queue.live.set_shuffle(true, seed);
        shuffled.queue_changed();
        shuffled.replan_ending();
        assert!(shuffled.mixing(), "a command sees the mix already audible on the output clock");
        shuffled.run_for(want_ms - shuffled.now_ms);
        assert_eq!(shuffled.current_id(), *want_id, "seed {seed}: the audible incoming song survives");
        assert!(shuffled.sink.heard_samples() == *want_samples, "seed {seed}: a command before the next render turn preserves every sample");
        assert!(shuffled.sink.gaps.is_empty());
        assert_eq!(shuffled.sink.timestamp_jumps, 0);
    });
}
