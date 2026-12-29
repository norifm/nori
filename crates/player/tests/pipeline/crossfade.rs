//! Crossfades end to end: planned boundary, hold, exact mix, equal power, and the seek bar.

use nori_player::key::ItemKey;
use nori_player::automix::mixer::Mixer;
use nori_player::playlist::Hand;
use nori_player::sim::{prefs_off, Player};
use nori_player::types::InLoop;

use crate::common::*;

const SONG_S: f64 = 45.0;
const SONG_MS: i64 = 45_000;

fn three() -> (Vec<i16>, Vec<i16>, Vec<i16>) {
    (music(SONG_S, 1), music(SONG_S, 2), music(SONG_S, 3))
}

fn player(prefs_secs: i32) -> (Player, Vec<i16>, Vec<i16>, Vec<i16>) {
    let (a, b, c) = three();
    let p = Player::with_prefs(vec![track("a", &a), track("b", &b), track("c", &c)], crossfade(prefs_secs));
    (p, a, b, c)
}

/// What a seek bar shows: the song (queue index) and the place in it.
fn shown(p: &mut Player) -> (usize, i64) {
    let seen = p.bar();
    (seen.index.or(p.current()).unwrap_or(usize::MAX), seen.ms)
}

#[test]
fn the_mix_shows_while_the_skipped_to_stream_opens() {
    let (mut p, ..) = player(4);
    p.play_from(0);
    p.run_for(1_000);
    p.tracks.slow.push("b".into());
    p.jump(1, 0);
    assert_eq!(p.mix_out(0), None);
    let mark = p.mix_out(1).expect("b has a plan before its first buffer");
    assert_eq!(mark.start_ms, SONG_MS - 4_000);
    p.run_for(1_000);
    assert_eq!(p.mix_out(1), Some(mark));
    p.seek(10_000);
    assert_eq!(p.mix_out(1), Some(mark));
    p.set_prefs(prefs_off());
    assert_eq!(p.mix_out(1), None, "replanning while opening clears the mark");
}

#[test]
fn seek_before_mix_bar_follows() {
    // Seeking to nine seconds before a four-second mix: the ending is held at once, the next song
    // arrives at once, and the mix goes to the output seconds before it is heard. The output's clock
    // jumps to the next song's time as the mix is offered; the bar must not jump with it.
    let (a, b) = (music(43.0, 6), music(60.0, 7));
    let mut p = Player::with_prefs(vec![track("a", &a), track("b", &b)], crossfade(4));
    p.play_from(0);
    p.run_for(1_000);
    p.seek(30_000);
    for k in 1..=12 {
        p.run_for(250);
        let (song, ms) = shown(&mut p);
        assert_eq!(song, 0, "still a");
        assert!((ms - (30_000 + k * 250)).abs() < 100, "{} ms after the seek the bar is at {ms}", k * 250);
    }
}

/// Regression: over a loop the output's clock starts back by its repeats, in the time of the song before. With the
/// next song there at once that was read as a place in it: a minute in, and seconds later back at its start.
#[test]
fn a_looped_entrance_never_shows_the_place_ahead() {
    let (mut p, ..) = player(8);
    p.app.in_loop = Some(InLoop { ms: 1_000, repeats: 6 });
    p.play_from(0);
    p.run_for(1_000);
    p.seek(30_000);
    let (mut places, mut into) = (Vec::new(), Vec::new());
    for _ in 0..200 {
        p.run_for(100);
        let (song, ms) = shown(&mut p);
        if song == 1 {
            places.push(ms);
            into.extend(p.mix_in_ms(1));
        }
    }
    // Eight seconds of mix, six of them repeats: b is entered as they are over, and left alone two seconds in.
    assert!(places.len() > 40 && places[0] < 200, "from b's start: {places:?}");
    assert!(places.windows(2).all(|w| (w[1] - w[0] - 100).abs() < 60), "at its own pace: {places:?}");
    into.dedup();
    assert_eq!(into, [2_000], "one place where the mix ends");
}

#[test]
fn crossfade_at_planned_boundary() {
    let (mut p, a, b, _) = player(12);
    p.play_from(0);
    assert!(p.run_until(10_000, |p| p.app.logged("transition a -> b: EqualPowerFade 12000 ms at 33000")), "{:?}", p.app.log);
    assert!(p.run_until(60_000, |p| p.mixing()), "the sink reaches the mix");
    assert!(p.app.logged("mixing: the next track arrived"), "the next track arrived in time to be mixed: {:?}", p.app.log);
    assert!(!p.app.logged("letting the ending play"), "the ending was not let go for want of it");
    assert!(p.run_until(20_000, |p| p.current() == Some(1)), "the next track plays out of the mix");
    p.run_for(15_000);
    let heard = p.sink.heard_samples();
    let (start, overlap) = (frames(33.0) * 2, frames(12.0) * 2);
    assert!(heard[..start] == a[..start], "a alone up to the planned sample");
    let mix = reference_mix(&a[start..], &b[..overlap], &blind_plan(SONG_MS, SONG_MS, 12.0));
    assert!(heard[start..start + overlap] == mix[..], "the mix, sample for sample, from the planned sample on");
    assert!(heard[start + overlap..] == b[overlap..heard.len() - start], "then b alone");
    assert!(p.sink.gaps.is_empty() && p.sink.timestamp_jumps == 0, "no hole, no stutter: {:?}", p.sink.gaps);
}

/// The same song queued twice, then another album's: each entry is planned as itself. Its first time
/// joins its second gaplessly (one album, in order); its second time mixes into the next song.
#[test]
fn a_song_queued_twice_ends_each_time_as_itself() {
    let (a, b) = (music(SONG_S, 1), music(SONG_S, 2));
    let first = track("a", &a).on_album("x", 1);
    let mut p = Player::with_prefs(vec![first.clone(), first, track("b", &b).on_album("y", 1)], crossfade(4));
    p.play_from(0);
    assert!(p.run_until(60_000, |p| p.app.logged("planFor: gapless (same album in order")), "{:?}", p.app.log);
    assert!(p.run_until(60_000, |p| p.current() == Some(1)), "the second time");
    assert!(p.run_until(60_000, |p| p.app.logged("transition a -> b")), "the second time mixes into b: {:?}", p.app.log);
    assert!(p.run_to_end(120_000));
    assert_eq!(p.sink.heard_frames as usize, frames(3.0 * SONG_S - 4.0), "a, a straight on, then four seconds of a mixed into b");
}

#[test]
fn enabling_mid_song_plans_current() {
    let (a, b, _) = three();
    let mut p = Player::new(vec![track("a", &a), track("b", &b)]);
    p.play_from(0);
    p.run_for(5_000);
    assert!(p.app.logged("planFor: off"), "{:?}", p.app.log);
    // Turning the setting on and waiting for this song to end is how anyone tries the feature out.
    p.set_prefs(crossfade(12));
    assert!(p.run_until(10_000, |p| p.app.logged("transition a -> b")), "{:?}", p.app.log);
    assert!(p.run_until(60_000, |p| p.mixing()));
    assert!(p.run_to_end(60_000));
    assert_eq!(p.sink.heard_frames as usize, frames(2.0 * SONG_S - 12.0), "twelve seconds of overlap");
}

#[test]
fn play_next_is_planned_at_once() {
    // "Play next" on a song already under way: the plan out of it was made for the song that followed
    // before, and it is made again for the new one without waiting for anything else to change.
    let (mut p, ..) = player(4);
    p.play_from(0);
    assert!(p.run_until(10_000, |p| p.app.logged("transition a -> b")), "{:?}", p.app.log);
    p.tracks.push(track("x", &music(SONG_S, 9)));
    p.queue.live.add(vec![ItemKey::own("x")], Hand::Next);
    p.queue_changed();
    assert!(p.run_until(12_000, |p| p.app.logged("transition a -> x")), "{:?}", p.app.log);
    assert!(p.run_until(60_000, |p| p.current_id().map(|k| k.id).as_deref() == Some("x")), "x plays next: {:?}", p.app.log);
}

#[test]
fn bar_steady_through_held_ending() {
    let (mut p, ..) = player(12);
    p.play_from(0);
    p.run_for(3_000);
    p.seek(SONG_MS - 24_000);
    let mut seen = Vec::new();
    for _ in 0..8 {
        p.run_for(1_000);
        let (song, ms) = shown(&mut p);
        if song != 0 {
            break;
        }
        seen.push(ms);
    }
    // The player counts the held ending as played the moment it is decoded; the bar must not.
    assert!(seen.windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] <= 1_100), "steady, one second a second: {seen:?}");
    assert!(*seen.last().unwrap() > SONG_MS - 22_000 + 5_000, "{seen:?}");
    // Up to the mix it stays on a, and on into the fade while a is the louder of the two: an
    // equal-power fade hands over in its middle, six seconds into twelve. There the bar is on b, six
    // seconds into it, never on b while b could not be heard yet.
    assert!(p.run_until(20_000, |p| p.mixing()));
    let mut last = shown(&mut p).1;
    let mut on_a = 0;
    while shown(&mut p).0 == 0 {
        p.run_for(100);
        let ms = shown(&mut p).1;
        if shown(&mut p).0 == 0 {
            assert!(ms >= last && ms - last <= 200, "a walks on through the first half of the fade: {last} -> {ms}");
            last = ms;
        }
        on_a += 100;
        assert!(on_a <= 7_000, "a handed over by the middle of the fade");
    }
    assert!((5_800..=6_200).contains(&on_a), "a is shown until the fade's middle, not its start: {on_a} ms");
    let (song, ms) = shown(&mut p);
    assert_eq!(song, 1, "the bar follows the ear into b once b is the louder");
    assert!((5_800..6_300).contains(&ms), "six seconds into b: {ms}");
    let mut last = ms;
    for _ in 0..20 {
        p.run_for(500);
        let (song, ms) = shown(&mut p);
        assert_eq!(song, 1, "and never falls back to a");
        assert!(ms >= last && ms - last <= 600, "{last} -> {ms}");
        last = ms;
    }
}

#[test]
fn seeks_around_the_mix() {
    let (mut p, _, b, c) = player(12);
    p.play_from(1);
    p.run_for(3_000);
    assert!(p.app.logged("transition b -> c: EqualPowerFade 12000 ms at 33000"), "{:?}", p.app.log);
    // Eight seconds from the end is four seconds into a twelve-second crossfade.
    p.seek(SONG_MS - 8_000);
    let from = p.sink.heard_frames as usize;
    assert!(p.run_until(2_000, |p| p.app.logged("late hold, 4000 ms in")), "{:?}", p.app.log);
    assert_eq!(p.current(), Some(1), "the scrub stays on the song whose ending it asked for");
    assert!(p.run_until(10_000, |p| p.app.logged("mixing: the next track arrived")), "the mix still fires after the late seek: {:?}", p.app.log);
    assert!(p.run_until(10_000, |p| p.current() == Some(2)), "and c plays out of it");
    p.run_for(12_000);
    // What is heard from the seek on: the mix from four seconds in, curves and c both as far along as
    // they would have been had b played into it.
    let heard = &p.sink.heard_samples()[from * 2..];
    let late = frames(4.0);
    let mut m = Mixer::new(RATE, 2);
    m.configure(&blind_plan(SONG_MS, SONG_MS, 12.0));
    m.seek(late as u64);
    let rest = frames(8.0) * 2;
    let mut mix = b[b.len() - rest..].to_vec();
    m.process(&mut mix, &c[late * 2..late * 2 + rest]);
    let start = heard.iter().position(|&v| v != 0).unwrap_or(0) / 2 * 2;
    assert!(heard[start..start + rest] == mix[..], "the mix from where the scrub landed, sample for sample");
    assert!(heard[start + rest..start + rest + frames(2.0) * 2] == c[late * 2 + rest..late * 2 + rest + frames(2.0) * 2], "then c alone");

    // Seek back out of hold mixes again.
    let (a, b, _) = three();
    let mut p = Player::with_prefs(vec![track("a", &a), track("b", &b)], crossfade(12));
    p.play_from(0);
    // Decode runs seconds ahead: the ending is held long before it is heard.
    assert!(p.run_until(40_000, |p| p.app.logged("holding the ending")));
    assert!(p.position_ms() < 33_000);
    p.seek(10_000);
    let from = p.sink.heard_frames as usize;
    assert!(p.run_to_end(80_000));
    let heard = &p.sink.heard_samples()[from * 2..];
    let (start, overlap) = (frames(23.0) * 2, frames(12.0) * 2);
    assert!(heard[..start] == a[frames(10.0) * 2..frames(33.0) * 2], "a from the seek up to the planned start");
    let mix = reference_mix(&a[frames(33.0) * 2..], &b[..overlap], &blind_plan(SONG_MS, SONG_MS, 12.0));
    assert!(heard[start..start + overlap] == mix[..], "the same mix, sample for sample");
    assert!(heard[start + overlap..] == b[overlap..], "then b to its end");
}

#[test]
fn pausing_changes_nothing_heard() {
    let (a, b, _) = three();
    let whole = {
        let mut p = Player::with_prefs(vec![track("a", &a), track("b", &b)], crossfade(12));
        p.play_from(0);
        assert!(p.run_to_end(120_000));
        p.sink.heard_samples()
    };
    let mut p = Player::with_prefs(vec![track("a", &a), track("b", &b)], crossfade(12));
    p.play_from(0);
    // Paused while a plays alone, while its ending is held, in the middle of the mix and after it.
    for (play, pause) in [(5_000, 3_000), (20_000, 7_000), (8_000, 60_000), (4_000, 1_000), (10_000, 2_000)] {
        p.run_for(play);
        let at = p.sink.heard_frames;
        p.pause();
        p.run_for(pause);
        assert_eq!(p.sink.heard_frames, at, "no audio played during the {pause} ms pause at frame {at}");
        p.resume();
    }
    assert!(p.run_to_end(120_000));
    assert!(p.sink.gaps.is_empty(), "{:?}", p.sink.gaps);
    assert!(p.sink.heard_samples() == whole, "the same samples, however often it was paused");
}

#[test]
fn hold_released_when_next_song_fails() {
    let (a, b, c) = three();
    let mut p = Player::with_prefs(vec![track("a", &a), track("b", &b), track("c", &c)], crossfade(12));
    p.tracks.broken = vec!["b".into()];
    p.play_from(0);
    assert!(p.run_until(120_000, |p| p.current() == Some(2)), "{:?}", p.app.log);
    p.run_for(5_000);
    assert!(p.app.logged("b will not play (b is broken): skipped"), "{:?}", p.app.log);
    let heard = p.sink.heard_samples();
    assert!(heard[..a.len()] == a[..], "a to its very end, its held ending played out unmixed");
    assert!(heard[a.len()..] == c[..heard.len() - a.len()], "then c from its start");
}

#[test]
fn crossfade_at_1_5x_speed() {
    let (a, b, _) = three();
    let mut p = Player::with_prefs(vec![track("a", &a), track("b", &b)], crossfade(12));
    p.set_speed(1.5, 1.0);
    p.play_from(0);
    assert!(p.run_to_end(120_000));
    assert!(p.app.logged("mixing: the next track arrived"), "{:?}", p.app.log);
    assert!(!p.app.logged("letting the ending play"), "{:?}", p.app.log);
    assert!(p.sink.gaps.is_empty(), "{:?}", p.sink.gaps);
    // 78 s of music (two songs less the overlap) in two thirds of the time.
    let secs = p.sink.heard_frames as f64 / RATE as f64;
    assert!((secs - 52.0).abs() < 0.5, "{secs:.2} s");
}

#[test]
fn off_planner_logs_reason() {
    let (mut p, ..) = player(12);
    p.play_from(0);
    p.run_for(2_000);
    p.set_prefs(prefs_off());
    assert!(p.run_until(10_000, |p| p.app.logged("planFor: off (transitionsOff=false autoMix=false crossfadeSec=0)")), "{:?}", p.app.log);
    assert!(p.run_to_end(150_000));
    assert!(!p.app.logged("holding the ending"), "nothing held");
    assert_eq!(p.sink.heard_frames as usize, frames(3.0 * SONG_S), "three whole songs, back to back");
}

#[test]
fn crossfade_curve_and_level() {
    // The outgoing song at 440 Hz, the incoming one at 1 kHz: each side's gain read by its own tone.
    let (a, b) = (sine(440.0, 0.3, 40.0), sine(1000.0, 0.3, 40.0));
    let heard = |prefs: nori_player::transitions::TransitionPrefs| {
        let mut p = Player::with_prefs(vec![track("a", &a), track("b", &b)], prefs);
        p.play_from(0);
        assert!(p.run_to_end(120_000));
        left(&p.sink.heard_samples())
    };
    // A ten-second crossfade from 30 s: where each side is at a moment, as a share of its own level.
    let at = |x: &[f64], hz: f64, secs: f64| level_at(&x[frames(30.0 + secs - 0.25)..frames(30.0 + secs + 0.25)], hz, RATE as f64) / 0.3;
    let plain = heard(crossfade(10));
    for secs in [1.0, 3.0, 5.0, 7.0, 9.0] {
        let (rise, fall) = (secs / 10.0_f64 * std::f64::consts::FRAC_PI_2).sin_cos();
        for (hz, want) in [(440.0, fall), (1000.0, rise)] {
            let gain = at(&plain, hz, secs);
            assert!((gain - want).abs() < 0.05, "{hz} Hz at {secs} s into the fade: gain {gain}, expected {want}");
        }
    }

    // Equal power fade keeps level.
    // Two independent noises at the same level: through an equal-power fade their sum keeps that level.
    let (a, b) = (noise(0.3, 40.0, 11), noise(0.3, 40.0, 12));
    let mut p = Player::with_prefs(vec![track("a", &a), track("b", &b)], crossfade(10));
    p.play_from(0);
    assert!(p.run_to_end(120_000));
    let heard = left(&p.sink.heard_samples());
    let steady = rms(&heard[frames(5.0)..frames(25.0)]);
    let window = frames(0.1);
    let (from, to) = (frames(29.0), frames(41.0));
    let levels: Vec<f64> = heard[from..to].chunks(window).map(|w| db(rms(w) / steady)).collect();
    let (lo, hi) = levels.iter().fold((f64::MAX, f64::MIN), |(l, h), &v| (l.min(v), h.max(v)));
    assert!(lo > -0.5 && hi < 0.5, "no dip or bump through the overlap: {lo:.2} .. {hi:.2} dB");
}

