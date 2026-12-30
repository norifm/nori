//! Output feeding: bursts, and one format per queue with conversion or reopening.

use nori_player::key::ItemKey;
use std::f64::consts::TAU;

use nori_player::burst::{BUFFER_US, LOW_US};
use nori_player::engine::{Plan, Plans};
use nori_player::played::{Reached, Trace};
use nori_player::playlist::Hand;
use nori_player::sim::{prefs_off, Audio, Player, Track, STEP_MS};
use nori_player::types::{Bend, Glide, Rate, TransitionKind, TransitionPlan, Window};

use crate::common::*;

#[test]
fn output_fed_in_bursts() {
    let mut p = Player::new(vec![track("a", &music(60.0, 40))]);
    p.play_from(0);
    p.run_for(3_000);
    let mut levels = Vec::new();
    for _ in 0..500 {
        p.run_for(100);
        levels.push(p.sink.queued_us());
    }
    let (lo, hi) = levels.iter().fold((i64::MAX, 0), |(l, h), &q| (l.min(q), h.max(q)));
    assert!(lo >= LOW_US - STEP_MS * 1000 && hi <= BUFFER_US, "the buffer stays between {LOW_US} and {BUFFER_US}: {lo}..{hi}");
    let refills = levels.windows(2).filter(|w| w[1] > w[0]).count();
    // Fifty seconds of playing, eight seconds drained between refills: six or seven wake-ups, not thousands.
    assert!((6..=7).contains(&refills), "{refills} refills");
    assert!(p.run_to_end(20_000));
    assert_eq!(p.burst.bytes_written as usize, frames(60.0) * 4, "every byte went down once");
}

/// A tone at `rate`, both sides the same.
fn tone_at(rate: u32, hz: f64, secs: f64) -> Vec<i16> {
    (0..(secs * rate as f64) as usize).flat_map(|i| [((0.4 * (TAU * hz * i as f64 / rate as f64).sin()) * 32767.0).round() as i16; 2]).collect()
}

#[test]
fn gapless_rate_change_reopens_output() {
    let a = Track::new("a", Audio::pcm(RATE, 2, &tone_at(RATE, 440.0, 5.0)));
    let b_pcm = tone_at(48_000, 440.0, 5.0);
    let b = Track::new("b", Audio::pcm(48_000, 2, &b_pcm));
    let mut p = Player::new(vec![a, b]);
    p.play_from(0);
    assert!(p.run_to_end(20_000));
    // Once a has played out, the output opens again at 48 kHz: b is heard as it is, not resampled.
    assert_eq!((p.sink.opens, p.sink.rebuilds), (2, 1), "opened again for b");
    assert_eq!(p.sink.format.map(|f| f.rate), Some(48_000));
    assert!(!p.app.logged("converting"), "{:?}", p.app.log);
    assert!(p.app.logged("sink follows 48000 Hz x2"), "{:?}", p.app.log);
    let heard = p.sink.heard_samples();
    let tail = &heard[heard.len() - b_pcm.len()..];
    assert!(tail == &b_pcm[..], "b sample for sample");
    assert_eq!(p.sink.timestamp_jumps, 0);
}

#[test]
fn crossfade_across_rates() {
    let a = Track::new("a", Audio::pcm(RATE, 2, &tone_at(RATE, 440.0, 30.0)));
    let b = Track::new("b", Audio::pcm(48_000, 2, &tone_at(48_000, 660.0, 30.0)));
    let mut p = Player::with_prefs(vec![a, b], crossfade(6));
    p.play_from(0);
    assert!(p.run_to_end(80_000));
    assert!(p.app.logged("mixing: the next track arrived"), "{:?}", p.app.log);
    assert_eq!(p.sink.rebuilds, 0);
    // What the converter holds back to see ahead (under 2 ms) is still in it when the queue ends.
    assert!((p.sink.heard_frames as i64 - frames(54.0) as i64).abs() <= 80, "{} frames", p.sink.heard_frames);
    let heard = left(&p.sink.heard_samples());
    let (tail_a, mid, b_alone) = (&heard[frames(20.0)..frames(23.0)], &heard[frames(26.5)..frames(27.5)], &heard[frames(32.0)..frames(35.0)]);
    assert!((pitch_hz(tail_a, RATE as f64) - 440.0).abs() < 0.5);
    assert!(level_at(mid, 440.0, RATE as f64) > 0.1 && level_at(mid, 660.0, RATE as f64) > 0.1, "both songs in the middle of the mix");
    assert!((pitch_hz(b_alone, RATE as f64) - 660.0).abs() < 0.5, "b at its own pitch after the mix");
    assert!(p.sink.gaps.is_empty() && p.sink.timestamp_jumps == 0);
}

/// What moves the music while the next song, at another rate, is read ahead.
#[derive(Debug, Clone, Copy)]
enum Move {
    /// Previous restarting the song (the engine jumps to it again).
    Restart,
    SeekStart,
    SeekMid,
    /// Previous to the song before.
    Previous,
    JumpToNext,
    /// Let go as after a long pause, and back where it was.
    Release,
    /// A song at the playing one's rate added to play next: the ending is made again.
    NextAdded,
}

/// Regression: with the output waiting to reopen in the next song's format, a jump, a seek, a release
/// or an ending made again left the wait in place, and the music from there went through the output in
/// the other format (too slow or too fast, or its channels taken as frames), and stayed so after a
/// pause.
#[test]
fn moves_while_the_next_format_waits_play_in_the_songs_format() {
    const SECS: u64 = 30;
    let song = |id: &str, (rate, channels): (u32, usize), hz: f64| {
        let tone: Vec<i16> = tone_at(rate, hz, 1.0).into_iter().step_by(3 - channels).collect();
        Track::new(id, Audio::looped(rate, channels, &tone, SECS * rate as u64))
    };
    // z, a (played), b (read ahead), and x (added after a, in its format).
    let hz = [330.0, 440.0, 660.0, 550.0];
    let moves = [Move::Restart, Move::SeekStart, Move::SeekMid, Move::Previous, Move::JumpToNext, Move::Release, Move::NextAdded];
    let (s48, s44, s32, m48, m44) = ((48_000, 2), (44_100, 2), (32_000, 2), (48_000, 1), (44_100, 1));
    let triples = [[s48, s48, s44], [s44, s48, s44], [s32, s48, s44], [s44, s44, s48], [s48, s48, m48], [m44, m44, s44], [s44, m44, m48]];
    let wrong = std::sync::Mutex::new(Vec::new());
    par_map(&triples, |&[z, a, b]| {
        let formats = [z, a, b, a];
        // A mix plays out as it began: nothing is made again.
        for (mv, mix) in moves.into_iter().flat_map(|m| [(m, false), (m, true)]).filter(|&(m, mix)| !(mix && matches!(m, Move::NextAdded))) {
            let case = format!("{formats:?} {mv:?}{}", if mix { " crossfading" } else { "" });
            let songs = (0..3).map(|k| song(["z", "a", "b"][k], formats[k], hz[k])).collect();
            let mut p = if mix { Player::with_prefs(songs, crossfade(6)) } else { Player::new(songs) };
            p.play_from(1);
            let ahead = |p: &mut Player| if mix { p.mixing() } else { p.sink.reopening() };
            assert!(p.run_until(SECS as i64 * 1000, ahead), "{case}: b is read ahead");
            // The songs heard 2 s after the move and 16 s after it (a pause between).
            let (soon, later) = match mv {
                Move::Restart => {
                    p.jump(1, 0);
                    (1, 1)
                }
                Move::SeekStart => {
                    p.seek(0);
                    (1, 1)
                }
                Move::SeekMid => {
                    p.seek(10_000);
                    (1, 1)
                }
                Move::Previous => {
                    // In a mix the queue is on b already.
                    let to = p.queue.read(|q| q.previous()).expect("a song before");
                    assert!(p.previous());
                    (to, to)
                }
                Move::JumpToNext => {
                    p.jump(2, 0);
                    (2, 2)
                }
                Move::Release => {
                    // Some 20 s into a: b by then.
                    let (i, ms) = p.release().expect("a place");
                    p.jump(i, ms);
                    (i, 2)
                }
                Move::NextAdded => {
                    p.tracks.push(song("x", formats[3], hz[3]));
                    p.queue.live.add(vec![ItemKey::own("x")], Hand::Next);
                    p.queue_changed();
                    p.replan_ending();
                    assert!(p.app.logged("the ending of a is made again"), "{case}: {:?}", p.app.log);
                    (1, 3)
                }
            };
            // The output's rate and channels, and the pitch heard in them over the last half second.
            let heard = |p: &Player| {
                let f = p.sink.format.expect("open");
                let heard: Vec<f64> = p.sink.heard_samples().into_iter().step_by(f.channels).map(f64::from).collect();
                ((f.rate, f.channels), pitch_hz(&heard[heard.len() - f.rate as usize / 2..], f.rate as f64))
            };
            p.run_for(2_000);
            let first = heard(&p);
            p.pause();
            p.run_for(1_000);
            p.resume();
            p.run_for(14_000);
            for (when, to, (format, pitch)) in [("", soon, first), (" after a pause", later, heard(&p))] {
                // A converter running for the mix may go on converting the song: right pitch, other format.
                if (format != formats[to] && !mix) || (pitch - hz[to]).abs() > 1.0 {
                    wrong.lock().unwrap().push(format!("{case}{when}: {pitch:.1} Hz in {format:?}, the song is {} Hz in {:?}", hz[to], formats[to]));
                }
            }
            if !p.sink.gaps.is_empty() {
                wrong.lock().unwrap().push(format!("{case}: gaps {:?}", p.sink.gaps));
            }
        }
    });
    let wrong = wrong.into_inner().unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// How "b" comes to play, and at which rate the output was before it.
#[derive(Debug, Clone, Copy)]
enum Come {
    First,
    Jumped(u32),
    /// Straight after a song whose own mix, a stretched one, was called off.
    Gapless(u32),
}

/// "b" and "c", both at `rate`, mixed as `m` says from 12 s of "b" on: the player at the end, and what was heard from the
/// start of "b". "b" is a tone, "c" silent but for a click 6 s in.
fn into_c(come: Come, rate: u32, m: &TransitionPlan, traced: bool) -> (Player, Vec<i16>, i64) {
    let mut click = vec![0i16; 20 * rate as usize * 2];
    click[6 * rate as usize * 2..][..2].fill(20_000);
    let mut tracks = vec![Track::new("b", Audio::pcm(rate, 2, &tone_at(rate, 440.0, 20.0))), Track::new("c", Audio::pcm(rate, 2, &click))];
    if let Come::Jumped(was) | Come::Gapless(was) = come {
        tracks.insert(0, Track::new("a", Audio::pcm(was, 2, &tone_at(was, 330.0, 20.0))));
    }
    let mut p = Player::with_prefs(tracks, prefs_off());
    p.app.trace = traced.then(Trace::default);
    let lead = |p: &mut Player, from: &str, to: &str| {
        let plan = Plan { incoming_id: ItemKey::own(to), mixer: m.clone(), awaits_analysis: false, parted: None };
        p.engine.plans = Plans::Led(Some((ItemKey::own(from), Box::new(plan))));
        p.replan();
    };
    if matches!(come, Come::Gapless(_)) {
        lead(&mut p, "a", "b");
        p.play_from(0);
        p.run_for(500);
    }
    lead(&mut p, "b", "c");
    if p.current().is_none() {
        p.play_from(0);
    }
    let b_at = match come {
        Come::First => 0,
        Come::Jumped(_) => {
            p.run_for(2_000);
            p.play_from(1);
            p.sink.heard.len() / 4
        }
        Come::Gapless(was) => 20 * was as usize,
    };
    // The song's place as the click comes out of the card.
    let wall_ms = 12_000.0 + m.wall_of_in_song(6_000.0);
    let click_at = b_at as u64 + (wall_ms * rate as f64 / 1000.0) as u64;
    assert!(p.run_until(60_000, |p| p.sink.heard_frames >= click_at), "{:?}", p.app.log);
    let place = p.position_ms();
    assert!(p.run_to_end(60_000), "{:?}", p.app.log);
    let heard = p.sink.heard_samples().split_off(b_at * 2);
    (p, heard, place)
}

/// Regression: jumped to while the output was at another rate, a song had its next mix prepared for the old rate, and the
/// speeds planned for its ending were dropped. However it comes to play, the card gets the same samples of it and of its
/// mix as when it is the first song, told of or not, and the planned ones.
#[test]
fn a_bend_is_played_after_the_output_changes_rate() {
    let base = TransitionPlan { out_start_ms: 12_000, kind: TransitionKind::BeatMatched, ..blind_plan(20_000, 20_000, 4.0) };
    let rates = |to: [f64; 2]| to.into_iter().zip([0.0, 2_000.0]).map(|(speed, at_ms)| Rate { at_ms, speed }).collect::<Vec<_>>();
    let bend = TransitionPlan { tempo_ratio: 1.03, bend: Some(Bend { start_ms: 0, end_ms: 2_000 }), ..base.clone() };
    let plans = [
        ("bend", TransitionPlan { keep_pitch: false, ..bend.clone() }),
        ("bend in key", TransitionPlan { keep_pitch: true, ..bend }),
        ("glide", TransitionPlan { keep_pitch: false, out_glide: Some(Glide { window: Window { start_ms: 500, end_ms: 2_000 }, to: 0.97 }), ..base.clone() }),
        ("rates", TransitionPlan { keep_pitch: false, tempo_ratio: 1.03, out_rates: rates([1.0, 1.0 / 1.03]), in_rates: rates([1.03, 1.0]), ..base.clone() }),
        ("own speeds", base),
    ];
    let cases: Vec<_> = plans.iter().flat_map(|p| [(RATE, 48_000), (48_000, RATE)].map(|r| (p, r))).collect();
    let wrong: Vec<String> = par_map(&cases, |&((name, m), (was, rate))| {
        let mut wrong = Vec::new();
        let (_, first, _) = into_c(Come::First, rate, m, false);
        for come in [Come::Jumped(was), Come::Jumped(rate), Come::Gapless(was)] {
            for traced in [false, true] {
                let mut say = |what: String| wrong.push(format!("{name}, {come:?} to {rate}, traced {traced}: {what}"));
                let (p, heard, place) = into_c(come, rate, m, traced);
                if heard != first {
                    say(format!("{} samples, {} as the first song, differing from {:?}", heard.len(), first.len(), heard.iter().zip(&first).position(|(a, b)| a != b)));
                }
                if p.sink.format.map(|f| f.rate) != Some(rate) || !p.sink.gaps.is_empty() {
                    say(format!("output {:?}, gaps {:?}", p.sink.format, p.sink.gaps));
                }
                // The new song's clock: its click where the plan has it, and the player there as it is heard.
                let after = 13 * rate as usize;
                let click = after + left(&heard)[after..].iter().enumerate().skip(4 * rate as usize).max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
                let planned = (12.0 + m.wall_of_in_song(6_000.0) / 1000.0) * rate as f64;
                if (click as f64 - planned).abs() > 0.002 * rate as f64 || (place - 6_000).abs() > 2 * STEP_MS {
                    say(format!("the click is heard at frame {click}, not {planned:.0}, the player at {place} ms"));
                }
                // The old song's speed once it is there, in the last of its fade.
                let hz = pitch_hz(&left(&heard)[(14.1 * rate as f64) as usize..(15.1 * rate as f64) as usize], rate as f64);
                let speed = if m.keep_pitch { 1.0 } else { m.out_ratio_at(3_000.0) };
                if (hz - 440.0 * speed).abs() > 1.0 {
                    say(format!("the old song plays at {hz:.1} Hz, not {:.1}", 440.0 * speed));
                }
                if let Some(trace) = &p.app.trace {
                    let Some(r) = trace.records().find(|r| r.played.is_some()) else {
                        say(format!("not mixed: {:?}", p.app.log));
                        continue;
                    };
                    if !r.changes.is_empty() || r.played.as_ref().unwrap().0 != *m || r.reached != Reached::HeardOut {
                        say(r.to_string());
                    }
                }
            }
        }
        wrong
    }).concat();
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

/// Bit-perfect output mixes nothing across a change of rate, jumped to or not: every song goes out as it is, at its rate.
#[test]
fn bit_perfect_output_plays_a_song_jumped_to_untouched() {
    let bend = TransitionPlan { out_start_ms: 2_000, tempo_ratio: 1.03, bend: Some(Bend { start_ms: 0, end_ms: 1_000 }), ..blind_plan(5_000, 5_000, 2.0) };
    for (was, rate) in [(RATE, 48_000), (48_000, RATE)] {
        let pcm = [(was, 330.0), (rate, 440.0), (was, 660.0)].map(|(r, hz)| tone_at(r, hz, 5.0));
        let tracks = [("a", was), ("b", rate), ("c", was)].iter().zip(&pcm).map(|(&(id, r), s)| Track::new(id, Audio::pcm(r, 2, s))).collect();
        let mut p = Player::new(tracks);
        p.engine.lock_rate = false;
        p.engine.plans = Plans::Led(Some((ItemKey::own("b"), Box::new(Plan { incoming_id: ItemKey::own("c"), mixer: bend.clone(), awaits_analysis: false, parted: None }))));
        p.play_from(0);
        p.run_for(1_000);
        p.play_from(1);
        let from = p.sink.heard.len() / 2;
        assert!(p.run_to_end(20_000));
        assert!(p.sink.heard_samples()[from..] == pcm[1..].concat(), "{was} to {rate}: {:?}", p.app.log);
        assert_eq!((p.sink.format.map(|f| f.rate), p.sink.gaps.len()), (Some(was), 0));
    }
}
