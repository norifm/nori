//! Controls and queue: next/previous, seeks, failing songs, repeat and shuffle.

use nori_player::key::ItemKey;
use nori_player::playlist::{Hand, REPEAT_ALL, REPEAT_OFF, REPEAT_ONE};
use nori_player::sim::{Audio, Player, Track};

use crate::common::*;

fn songs(n: usize, secs: f64) -> Vec<Vec<i16>> {
    (0..n).map(|k| music(secs, 100 + k as u64)).collect()
}

fn queue(songs: &[Vec<i16>]) -> Vec<Track> {
    songs.iter().enumerate().map(|(k, s)| track(&format!("s{k}"), s)).collect()
}

/// What was heard from frame `from` on.
fn heard_from(p: &Player, from: u64) -> Vec<i16> {
    p.sink.heard_samples()[from as usize * 2..].to_vec()
}

#[test]
fn provider_position_precedes_the_first_sample_and_a_seek_overrides_it() {
    use nori_player::pipeline::Resume;
    let s = songs(2, 10.0);
    let mut p = Player::new(queue(&s));
    let (a, first) = Resume::new(10_000, || {});
    let (b, next) = Resume::new(10_000, || {});
    p.tracks.positions = vec![("s0".into(), first), ("s1".into(), next)];
    p.play_from(0);
    p.run_for(100);
    assert_eq!(p.sink.heard_frames, 0);
    a.answer(Some(4000));
    p.run_for(1000);
    assert_eq!(&heard_from(&p, 0)[..200], &s[0][frames(4.0)*2..][..200]);
    let at = p.sink.heard_frames;
    p.seek(0);
    b.answer(Some(7000));
    p.run_for(9000);
    assert_eq!(p.current(), Some(0));
    assert_eq!(&heard_from(&p, at)[..200], &s[0][..200]);
    p.run_for(2000);
    assert_eq!(p.current(), Some(1));
    assert!((7900..8100).contains(&p.position_ms()), "{}", p.position_ms());
    assert_eq!(&heard_from(&p, at)[frames(10.0)*2..][..200], &s[1][frames(7.0)*2..][..200]);
    assert!(p.run_to_end(4000));
    assert!(p.sink.gaps.is_empty() && p.sink.timestamp_jumps == 0);
}

#[test]
fn next_previous_start_at_first_sample() {
    let s = songs(3, 10.0);
    let mut p = Player::new(queue(&s));
    p.play_from(0);
    p.run_for(2_000);
    let at = p.sink.heard_frames;
    assert!(p.next_song());
    assert_eq!(p.current(), Some(1));
    p.run_for(2_000);
    let heard = heard_from(&p, at);
    assert!(heard[..frames(1.9) * 2] == s[1][..frames(1.9) * 2], "the next song from its first sample, nothing of the old one");
    let at = p.sink.heard_frames;
    assert!(p.previous());
    assert_eq!(p.current(), Some(0));
    p.run_for(2_000);
    assert!(heard_from(&p, at)[..frames(1.9) * 2] == s[0][..frames(1.9) * 2], "previous goes back to the start of the song before");
    assert!(p.next_song() && p.next_song());
    assert!(!p.next_song(), "nothing after the last song with repeat off");
    assert!(p.run_to_end(15_000));
    assert!(p.sink.gaps.is_empty() && p.sink.timestamp_jumps == 0);
}

#[test]
fn next_mid_crossfade_cuts_cleanly() {
    let s = songs(3, 40.0);
    let mut p = Player::with_prefs(queue(&s), crossfade(10));
    p.play_from(0);
    assert!(p.run_until(60_000, |p| p.mixing()));
    p.run_for(3_000);
    let at = p.sink.heard_frames;
    assert!(p.next_song());
    p.run_for(2_000);
    assert_eq!(p.current(), Some(2));
    assert!(heard_from(&p, at)[..frames(1.9) * 2] == s[2][..frames(1.9) * 2], "the song after, from its start, with no mix left over");
    assert!(!p.mixing());
}

#[test]
fn seeks_land_on_sample() {
    let song = music(30.0, 7);
    let mut p = Player::new(vec![track("a", &song)]);
    p.play_from(0);
    p.run_for(2_000);
    let at = p.sink.heard_frames;
    p.seek(12_345);
    assert_eq!(p.position_ms(), 12_345, "the player is where the seek asked at once");
    p.run_for(1_000);
    let target = 12_345 * RATE as usize / 1000;
    let heard = heard_from(&p, at);
    assert!(heard == song[target * 2..target * 2 + heard.len()], "from exactly that sample on");
    // The position is the seek's place plus exactly what has been heard since, to the millisecond.
    let since_ms = heard.len() as i64 / 2 * 1000 / RATE as i64;
    assert!((p.position_ms() - (12_345 + since_ms)).abs() <= 1, "{} after {since_ms} ms heard", p.position_ms());

    // Mp3 seek is sample exact.
    let audio = Audio::mp3(&testdata("tone440.mp3"));
    let whole = audio.decode_all();
    let mut p = Player::new(vec![Track::new("a", audio)]);
    p.play_from(0);
    p.run_for(100);
    let at = p.sink.heard_frames;
    p.seek(500);
    p.run_for(600);
    let heard = heard_from(&p, at);
    // 500 ms is frame 22050; the MPEG frame holding it starts at 19 * 1152 = 21888. That is where the
    // seek lands (within one frame, as every MP3 player's), and what comes out is that place in the song.
    let landed = 19 * 1152;
    // After a reset the decoder's filterbank takes a frame to fill; from the third frame on the samples
    // are the ones a decode from the start gives, to the bit.
    let settled = 2 * 1152 * 2;
    assert!(heard.len() > settled + 4608);
    assert!(heard[settled..heard.len().min(whole.len() - landed * 2)] == whole[landed * 2 + settled..landed * 2 + heard.len().min(whole.len() - landed * 2)], "the seek landed on frame {landed}");

    // Opus seek is sample exact.
    let audio = Audio::opus(&testdata("tone440.opus"));
    let whole = left(&audio.decode_all());
    let mut p = Player::new(vec![Track::new("a", audio)]);
    p.play_from(0);
    p.run_for(100);
    let at = p.sink.heard_frames;
    p.seek(500);
    p.run_for(600);
    let heard = left(&heard_from(&p, at));
    // 500 ms is sample 24000. The packet a seek lands on starts 80 ms earlier, and the decoder plays
    // those 80 ms in again and drops them, so the first sample out is the packet boundary at or before
    // the place asked for: 21 * 960 - 312 (the pre-skip) + 3840 = 23688.
    let landed = 23_688;
    // The file is a pure tone, which repeats every 1200 samples (11 cycles of 440 Hz at 48 kHz), so the
    // alignment is checked within half of that either way.
    let best = (landed - 500..=landed + 500)
        .map(|lag| (lag, heard[..9_600].iter().zip(&whole[lag..]).map(|(a, b)| (a - b).powi(2)).sum::<f64>()))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();
    assert_eq!(best.0, landed, "the samples heard are the song's from {landed} on");
    // The decoder starts over at the seek, so its predictions converge on the song's as it goes: about
    // -20 dB off in the first 20 ms after the pre-roll, and gone into the noise within a tenth of a
    // second. That is the pre-roll being too short for this decoder, not the seek landing wrong.
    let off = |from: usize| {
        let (a, b) = (from, from + 960);
        let e = heard[a..b].iter().zip(&whole[landed + a..landed + b]).map(|(x, y)| (x - y).powi(2)).sum::<f64>() / 960.0;
        db(e.sqrt() / rms(&whole[landed + a..landed + b]))
    };
    assert!(off(0) < -18.0, "first 20 ms {:.1} dB off", off(0));
    assert!(off(4_800) < -45.0, "100 ms on {:.1} dB off", off(4_800));
    assert!(off(9_600) < -70.0, "200 ms on {:.1} dB off", off(9_600));
}

/// How far apart two positions may be read: one turn of the renderer.
const STEP: i64 = 10;

#[test]
fn seek_while_paused_sticks() {
    let song = music(40.0, 8);
    let mut p = Player::new(vec![track("a", &song)]);
    p.play_from(0);
    p.run_for(3_000);
    p.pause();
    p.seek(20_000);
    let at = p.sink.heard_frames;
    p.run_for(3_000);
    assert_eq!(p.position_ms(), 20_000, "paused on the place asked for");
    assert_eq!(p.sink.heard_frames, at, "and nothing plays while paused");
    p.resume();
    p.run_for(1_000);
    let heard = heard_from(&p, at);
    let target = frames(20.0);
    assert!(heard == song[target * 2..target * 2 + heard.len()], "play resumes from the seek");
    assert!((p.position_ms() - 21_000).abs() <= STEP, "{}", p.position_ms());
}

#[test]
fn failing_songs() {
    let s = songs(6, 4.0);
    let mut p = Player::new(queue(&s));
    p.tracks.broken = ["s1", "s2", "s3", "s4"].map(String::from).to_vec();
    p.play_from(0);
    p.run_for(15_000);
    let skipped: Vec<&str> = p.app.log.iter().filter(|l| l.contains("will not play")).map(String::as_str).collect();
    assert_eq!(skipped, ["s1 will not play (s1 is broken): skipped", "s2 will not play (s2 is broken): skipped", "s3 will not play (s3 is broken): skipped", "s4 will not play (s4 is broken): stopped"]);
    assert!(!p.playing(), "stopped after three in a row");
    assert_eq!(p.sink.heard_frames as usize, frames(4.0), "only the first song was heard; s5 never played");

    // Playing song resets error run.
    let s = songs(7, 3.0);
    let mut p = Player::new(queue(&s));
    p.tracks.broken = ["s1", "s3", "s4", "s5"].map(String::from).to_vec();
    p.play_from(0);
    p.run_for(20_000);
    let skipped = p.app.log.iter().filter(|l| l.ends_with("is broken): skipped")).count();
    assert_eq!(skipped, 4, "{:?}", p.app.log);
    assert!(p.changes.iter().any(|c| c.1 == 6), "the last song played: {:?}", p.changes);
    assert_eq!(p.sink.heard_frames as usize, frames(9.0), "s0, s2 and s6");
}

#[test]
fn play_stays_stopped_at_a_failed_song() {
    let s = songs(2, 3.0);
    let mut p = Player::new(queue(&s));
    p.tracks.broken = vec!["s0".into(), "s1".into()];
    p.play_from(0);
    assert_eq!(p.stopped_at(), Some(1));
    assert!(!p.playing(), "nothing was opened to play");
    p.tracks.broken.clear();
    p.play_from(1);
    p.run_for(5_000);
    assert_eq!(p.sink.heard_frames as usize, frames(3.0), "a jump that opens the song plays it");
}

#[test]
fn jump_drops_a_failure_found_ahead() {
    let s = songs(5, 12.0);
    let mut p = Player::new(queue(&s));
    p.tracks.broken = vec!["s1".into()];
    p.play_from(0);
    // s0 is read to its end and s1 found broken, not yet reached.
    p.run_for(9_000);
    p.jump(3, 0);
    p.run_for(14_000);
    assert!(!p.app.log.iter().any(|l| l.starts_with("s1 will not play")), "{:?}", p.app.log);
    let after: Vec<usize> = p.changes.iter().map(|c| c.1).skip_while(|&i| i != 3).collect();
    assert_eq!(after, [3, 4], "s4 follows s3");
}

#[test]
fn stopped_song_follows_queue_edits() {
    let s = songs(2, 3.0);
    let mut p = Player::new(queue(&s));
    p.tracks.broken = vec!["s1".into()];
    p.play_from(0);
    assert!(p.run_until(6_000, |p| p.stopped_at().is_some()));
    p.queue.live.insert(0, vec![ItemKey::own("s0")], Hand::No);
    p.queue_changed();
    assert_eq!(p.stopped_at(), Some(2), "play tries the failed song again");
}

#[test]
fn seek_ends_a_stop() {
    let s = songs(2, 3.0);
    let mut p = Player::new(queue(&s));
    p.tracks.broken = vec!["s1".into()];
    p.play_from(0);
    assert!(p.run_until(6_000, |p| p.stopped_at() == Some(1)));
    p.tracks.broken.clear();
    // In the song the seek bar shows: s0, heard to its end.
    p.seek(1_000);
    assert_eq!(p.stopped_at(), None);
    p.resume();
    let heard = p.sink.heard_frames;
    p.run_for(6_000);
    assert_eq!((p.sink.heard_frames - heard) as usize, frames(5.0), "s0 from 1 s, then s1");
}

#[test]
fn repeat_all_and_one_gapless() {
    let s = songs(2, 3.0);
    let mut p = Player::new(queue(&s));
    p.set_repeat(REPEAT_ALL);
    p.play_from(0);
    p.run_for(14_000);
    assert!((p.position_ms() - 2_000).abs() <= STEP, "repeat all at {} ms", p.position_ms());
    let heard = p.sink.heard_samples();
    let round: Vec<i16> = s.concat();
    assert!(heard[..round.len() * 2] == [round.clone(), round.clone()].concat()[..], "a, b, a, b, sample for sample");
    let mut p = Player::new(queue(&s));
    p.set_repeat(REPEAT_ONE);
    p.play_from(1);
    p.run_for(8_000);
    assert!((p.position_ms() - 2_000).abs() <= STEP, "repeat one at {} ms", p.position_ms());
    let heard = p.sink.heard_samples();
    assert!(heard[..s[1].len() * 2] == [s[1].clone(), s[1].clone()].concat()[..], "b, b, sample for sample");
    assert!(p.sink.gaps.is_empty() && p.sink.timestamp_jumps == 0);
}

#[test]
fn pause_at_end_stops_after_the_current_repeat() {
    let s = songs(1, 3.0);
    let mut p = Player::new(queue(&s));
    p.set_repeat(REPEAT_ONE);
    p.play_from(0);
    p.run_for(8_000);
    p.pause_at_end(true);
    assert!(p.run_to_end(12_000));
    assert_eq!(p.sink.heard_frames as usize, frames(9.0), "the timer stops after the third pass");
}

/// The client sets repeat on the queue, then tells the player: a press told late leaves the newer one.
#[test]
fn a_repeat_told_late_keeps_the_queues_newer_one() {
    let s = songs(2, 3.0);
    let mut p = Player::new(queue(&s));
    p.queue.live.set_repeat(REPEAT_ONE);
    p.set_repeat(REPEAT_ALL);
    assert_eq!(p.queue.live.repeat(), REPEAT_ONE);
}

#[test]
fn shuffle_plays_each_song_once() {
    let s = songs(6, 2.0);
    let mut p = Player::shuffled(queue(&s), 42);
    let order: Vec<usize> = p.queue.live.play_order().collect();
    // The same seed is the same order, on every run and every platform.
    assert_eq!(order, vec![2, 5, 1, 4, 3, 0]);
    p.play_from(order[0]);
    assert!(p.run_to_end(30_000));
    assert_eq!(p.changes.iter().map(|c| c.1).collect::<Vec<_>>(), order, "played in the shuffled order");
    let heard = p.sink.heard_samples();
    let joined: Vec<i16> = order.iter().flat_map(|&i| s[i].iter().copied()).collect();
    assert!(heard == joined, "each song once, whole, back to back");
}

#[test]
fn edits_near_current() {
    // An edit while the playing song is opened again to remake its ending: the remake follows the song.
    let s = songs(4, 12.0);
    let mut p = Player::new(queue(&s));
    p.tracks.slow.push("s1".into());
    p.play_from(1);
    // The reader is into s2: s1's ending was made gapless into it.
    assert!(p.run_until(10_000, |p| p.app.log.iter().any(|l| l.contains("sink: s2"))), "{:?}", p.app.log);
    let extra = music(2.0, 200);
    p.tracks.push(track("x", &extra));
    p.tracks.push(track("y", &extra));
    p.queue.live.add(vec![ItemKey::own("x")], Hand::Next);
    p.queue_changed();
    p.replan_ending();
    assert!(p.app.logged("the ending of s1 is made again"), "{:?}", p.app.log);
    p.queue.live.insert(0, vec![ItemKey::own("y")], Hand::No);
    p.queue_changed();
    assert!(p.run_to_end(60_000));
    let heard = p.sink.heard_samples();
    let joined: Vec<i16> = [&s[1], &extra, &s[2], &s[3]].iter().flat_map(|v| v.iter().copied()).collect();
    // Where x replaces the s2 already written, it is blended in.
    let (cut, blend) = (s[1].len(), frames(nori_player::pipeline::BLEND_US as f64 / 1e6) * 2);
    assert_eq!(heard.len(), joined.len());
    assert!(heard[..cut] == joined[..cut] && heard[cut + blend..] == joined[cut + blend..], "s1 whole, then the song added to play next, then the rest");

    // Edit before current keeps player on it.
    let s = songs(4, 12.0);
    let mut p = Player::new(queue(&s));
    p.play_from(1);
    // A second in: the song after it is not being read yet (that starts ten seconds before the end).
    p.run_for(1_500);
    let extra = music(2.0, 200);
    p.tracks.push(track("x", &extra));
    // One song before the one playing, and one straight after it: every index the player holds moves.
    p.queue.live.insert(0, vec![ItemKey::own("y")], Hand::No);
    p.tracks.push(track("y", &extra));
    p.queue.live.add(vec![ItemKey::own("x")], Hand::Next);
    p.queue_changed();
    assert_eq!(p.current_id().map(|k| k.id).as_deref(), Some("s1"), "still on the song playing");
    assert!(p.run_to_end(60_000));
    let heard = p.sink.heard_samples();
    let joined: Vec<i16> = [&s[1], &extra, &s[2], &s[3]].iter().flat_map(|v| v.iter().copied()).collect();
    assert!(heard == joined, "the song playing whole, then the one added to play next, then the rest");
}

#[test]
fn removing_the_song_read_ahead_plays_the_one_after() {
    // The reader is into s2 (s1's ending made gapless into it) when s2 is taken out: s3 follows s1.
    let s = songs(4, 12.0);
    let mut p = Player::new(queue(&s));
    p.play_from(1);
    assert!(p.run_until(10_000, |p| p.app.log.iter().any(|l| l.contains("sink: s2"))), "{:?}", p.app.log);
    p.queue.live.remove(2, 3);
    p.queue_changed();
    p.replan_ending();
    assert!(p.run_to_end(60_000));
    let heard = p.sink.heard_samples();
    let joined: Vec<i16> = [&s[1], &s[3]].iter().flat_map(|v| v.iter().copied()).collect();
    let (cut, blend) = (s[1].len(), frames(nori_player::pipeline::BLEND_US as f64 / 1e6) * 2);
    assert_eq!(heard.len(), joined.len(), "{:?}", p.changes);
    assert!(heard[..cut] == joined[..cut] && heard[cut + blend..] == joined[cut + blend..], "s1 whole, then s3");
}

#[test]
fn shuffle_keeps_current_and_next() {
    let s = songs(6, 2.0);
    let mut p = Player::new(queue(&s));
    p.play_from(2);
    p.run_for(500);
    let extra = music(2.0, 200);
    p.tracks.push(track("x", &extra));
    p.queue.live.add(vec![ItemKey::own("x")], Hand::Next);
    p.queue.live.set_shuffle(true, 7);
    p.queue_changed();
    let order: Vec<&str> = p.queue.live.play_order().map(|i| p.queue.live.ids()[i].id.as_str()).collect();
    assert_eq!(&order[..4], &["s0", "s1", "s2", "x"], "{order:?}");
    assert!(p.next_song());
    assert_eq!(p.current_id().map(|k| k.id).as_deref(), Some("x"), "play next is next, shuffle or not");
}

#[test]
fn new_queue_prefetches_after_its_start() {
    let s = songs(10, 12.0);
    let mut p = Player::new(queue(&s));
    p.play_from(1);
    p.run_for(1_500);
    let new: Vec<Vec<i16>> = (0..4).map(|k| music(12.0, 300 + k)).collect();
    for (k, n) in new.iter().enumerate() {
        p.tracks.push(track(&format!("n{k}"), n));
    }
    p.tracks.ahead.clear();
    p.queue.live.set((0..4).map(|k| ItemKey::own(format!("n{k}"))).collect(), Some(0), false, 0);
    p.queue_changed();
    p.run_for(10);
    assert!(p.tracks.ahead.is_empty(), "the old reader cannot start the new queue's prefetch");
    p.play_from(0);
    p.run_for(10);
    assert_eq!(p.tracks.ahead, ["n1"], "the song after the new queue's start, not after the old place clamped");
}

/// A queue handed over from another device replaces the one here and starts part way in: its next song
/// is asked for once the one started has come, whatever was open here before.
#[test]
fn a_new_queue_fetches_its_next_song_after_the_one_it_starts_at() {
    for before in ["nothing", "paused", "playing", "opening"] {
        let s = songs(3, 12.0);
        let mut p = Player::new(queue(&s));
        if before == "opening" {
            p.tracks.slow.push("s1".into());
            p.play_from(1);
        } else if before != "nothing" {
            p.play_from(0);
            p.run_for(1_500);
        }
        if before == "paused" {
            p.pause();
        }
        let new: Vec<Vec<i16>> = (0..3).map(|k| music(12.0, 300 + k)).collect();
        for (k, n) in new.iter().enumerate() {
            p.tracks.push(track(&format!("n{k}"), n));
        }
        let arrived = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        p.tracks.arriving.push(("n1".into(), arrived.clone()));
        p.tracks.ahead.clear();
        p.queue.live.set((0..3).map(|k| ItemKey::own(format!("n{k}"))).collect(), Some(1), false, 0);
        p.queue_changed();
        p.run_for(10);
        assert!(p.tracks.ahead.is_empty(), "{before} before: fetched ahead before n1 opened");
        p.play_from(1);
        p.run_for(2_000);
        assert!(p.tracks.ahead.is_empty(), "{before} before: fetched ahead while n1 comes in: {:?}", p.tracks.ahead);
        arrived.store(true, std::sync::atomic::Ordering::Release);
        p.run_for(500);
        assert_eq!(p.tracks.ahead, ["n2"], "{before} before");
    }
}

#[test]
fn the_next_song_is_fetched_once_the_one_started_has_its_bytes() {
    // Its first bytes would share the network with the next song's.
    let s = songs(4, 12.0);
    let mut p = Player::new(queue(&s));
    p.tracks.slow.push("s1".into());
    p.play_from(1);
    assert!(p.tracks.ahead.is_empty(), "fetched ahead while s1 opens: {:?}", p.tracks.ahead);
    p.run_for(100);
    assert_eq!(p.tracks.ahead, ["s2"]);
    // Skipped to, s2 opens slowly too.
    p.tracks.slow.push("s2".into());
    assert!(p.next_song());
    assert_eq!(p.tracks.ahead, ["s2"]);
    p.run_for(100);
    assert_eq!(p.tracks.ahead, ["s2", "s3"]);
}

#[test]
fn the_next_song_is_fetched_once_the_one_playing_has_come() {
    // Its bytes still coming in would share the network with the next song's.
    let s = songs(4, 12.0);
    let mut p = Player::new(queue(&s));
    let arrived = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    p.tracks.arriving.push(("s1".into(), arrived.clone()));
    p.play_from(1);
    p.run_for(2_000);
    assert!(p.tracks.ahead.is_empty(), "fetched ahead while s1 comes in: {:?}", p.tracks.ahead);
    arrived.store(true, std::sync::atomic::Ordering::Release);
    p.run_for(500);
    assert_eq!(p.tracks.ahead, ["s2"]);
}

#[test]
fn repeat_changed_while_paused_replaces_the_pending_prefetch() {
    let s = songs(2, 30.0);
    let mut p = Player::new(queue(&s));
    let arrived = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    p.tracks.arriving.push(("s0".into(), arrived.clone()));
    p.play_from(0);
    p.run_for(100);
    p.pause();
    p.set_repeat(REPEAT_ONE);
    arrived.store(true, std::sync::atomic::Ordering::Release);
    p.resume();
    p.run_for(500);
    assert!(p.tracks.ahead.is_empty(), "repeating the current entry needs no prefetch: {:?}", p.tracks.ahead);
    p.set_repeat(nori_player::playlist::REPEAT_OFF);
    p.run_for(500);
    assert_eq!(p.tracks.ahead, ["s1"]);
}

#[test]
fn repeat_changed_after_the_next_stream_was_buffered() {
    let s = songs(2, 12.0);
    for (before, after, next) in [(REPEAT_ALL, REPEAT_ONE, 0), (REPEAT_ONE, REPEAT_OFF, 1)] {
        let mut p = Player::new(queue(&s));
        p.set_repeat(before);
        p.play_from(0);
        assert!(p.run_until(10_000, |p| p.until_next_song_us().is_some()));
        assert_eq!(p.current(), Some(0));
        assert_eq!(p.reading_index(), Some(1 - next));
        p.set_repeat(after);
        assert!(p.run_until(15_000, |p| p.sink.heard_frames >= frames(14.0) as u64));
        let heard = p.sink.heard_samples();
        let blend = frames(nori_player::pipeline::BLEND_US as f64 / 1e6) * 2;
        assert!(heard[..s[0].len()] == s[0][..]);
        assert!(heard[s[0].len() + blend..] == s[next][blend..heard.len() - s[0].len()], "s{next} follows the first pass");
        assert!(p.sink.gaps.is_empty());
    }
}

#[test]
fn repeat_during_a_queue_replacement_does_not_open_the_old_slot() {
    let s = songs(4, 12.0);
    let mut p = Player::new(queue(&s));
    p.play_from(0);
    assert!(p.run_until(10_000, |p| p.until_next_song_us().is_some()));
    assert_eq!(p.reading_index(), Some(1));
    p.queue.live.set(["s2", "s3"].map(ItemKey::own).to_vec(), Some(1), false, 0);
    p.queue_changed();
    p.queue.live.set_repeat(REPEAT_ONE);
    p.set_repeat(REPEAT_ONE);
    assert_eq!(p.reading_index(), Some(1), "the previous reader waits for the controller's jump");
    assert!(!p.app.logged("the ending of s2 is made again"));
}

#[test]
fn repeat_all_turned_off_after_the_reader_wrapped() {
    let s = songs(2, 4.0);
    let mut p = Player::new(queue(&s));
    p.set_repeat(REPEAT_ALL);
    p.play_from(0);
    // Both songs fit in the output buffer. The first is still playing when its second pass starts decoding.
    assert!(p.run_until(2_000, |p| p.until_next_song_us().is_some() && p.reading_index() == Some(0)));
    p.set_repeat(REPEAT_OFF);
    assert!(p.run_to_end(15_000));
    assert!(p.sink.heard_samples() == s.concat(), "each song once, with no return to the first");
}

#[test]
fn turning_repeat_off_before_a_buffered_crossfade_plays_the_whole_ending() {
    let a = music(40.0, 100);
    let mut p = Player::with_prefs(vec![track("a", &a)], crossfade(4));
    p.set_repeat(REPEAT_ONE);
    p.play_from(0);
    assert!(p.run_until(36_000, |p| p.app.logged("mixing: the next track arrived")));
    assert!(!p.mixing(), "the mix into the next pass is still ahead");
    p.set_repeat(REPEAT_OFF);
    assert!(p.run_to_end(20_000));
    let heard = p.sink.heard_samples();
    assert_eq!(heard.len(), a.len());
    let after_blend = frames(36.0 + nori_player::pipeline::BLEND_US as f64 / 1e6) * 2;
    assert!(heard[after_blend..] == a[after_blend..], "a finishes without fading back into its start");
    assert!(p.sink.gaps.is_empty());
}

#[test]
fn repeat_changed_after_the_next_song_failed_to_open() {
    let s = songs(2, 12.0);
    let mut p = Player::new(queue(&s));
    p.tracks.broken.push("s1".into());
    p.play_from(0);
    p.run_for(9_000);
    p.set_repeat(REPEAT_ONE);
    p.run_for(5_000);
    assert!(p.failures.is_empty(), "{:?}", p.failures);
    assert_eq!(p.loops, 1);
}

#[test]
fn shuffled_order_changed_after_the_next_song_failed_to_open() {
    let s = songs(3, 12.0);
    let mut p = Player::shuffled(queue(&s), 42);
    let order: Vec<_> = p.queue.live.play_order().collect();
    p.tracks.broken.push(format!("s{}", order[1]));
    p.play_from(order[0]);
    p.run_for(9_000);
    p.queue.live.move_range(order[1], order[1] + 1, order[2]);
    p.queue_changed();
    p.run_for(5_000);
    assert!(p.failures.is_empty(), "{:?}", p.failures);
    assert_eq!(p.current(), Some(order[2]));
}

#[test]
fn queue_emptied_while_playing() {
    // Another server's profile taken up empties the queue under the song playing: nothing indexes it.
    let s = songs(3, 12.0);
    let mut p = Player::new(queue(&s));
    p.play_from(0);
    p.run_for(1_500);
    p.queue.live.set(Vec::new(), None, false, 0);
    p.queue_changed();
    p.run_for(2_000);
    assert_eq!(p.current_id(), None, "no song of an empty queue");
}
