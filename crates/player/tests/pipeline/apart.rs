//! The next song's singer taken out of its opening ahead of the mix that needs it.

use nori_player::key::ItemKey;
use nori_player::playlist::Hand;
use nori_player::sim::{prefs_off, Player};
use nori_player::stage::{Slot, StageSpec};
use nori_player::transitions::Parting;
use nori_player::types::{HeldBack, Part};

use crate::common::*;

const WITHOUT: &str = "comes without its singer";
const DOWN: &str = "singer is turned down";

/// "a", three minutes long, into "b" over six seconds, whose singer waits for four.
fn player(done: Option<bool>) -> Player {
    let mut p = Player::with_prefs(quiet_tracks(), crossfade(6));
    p.app.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 4_000, db: -60.0 });
    p.tracks.apart = done;
    p.replan();
    p
}

#[test]
fn only_a_mix_that_is_near_has_it_done_and_once() {
    let mut p = player(Some(true));
    p.play_from(0);
    p.run_for(20_000);
    assert!(p.tracks.asked_apart.is_empty(), "nearly three minutes ahead");
    p.seek(100_000);
    p.run_for(20_000);
    p.seek(150_000);
    p.run_for(5_000);
    assert_eq!(p.tracks.asked_apart, ["b"]);
    // Another song follows now, whose opening is another.
    p.queue.live.add(vec![ItemKey::own("c")], Hand::Next);
    p.queue_changed();
    p.run_for(1_000);
    assert_eq!(p.tracks.asked_apart, ["b", "c"]);
    assert!(p.run_until(60_000, |p| p.mixing()));
    assert!(p.app.logged(WITHOUT) && !p.app.logged(DOWN), "{:?}", p.app.log);
}

#[test]
fn a_mix_plays_on_without_it() {
    // Never done with, and never begun: its bytes are not here.
    for done in [Some(false), None] {
        let mut p = player(done);
        p.play_from(0);
        p.seek(150_000);
        assert!(p.run_until(60_000, |p| p.mixing()));
        assert!(p.app.logged(DOWN) && !p.app.logged(WITHOUT), "{:?}", p.app.log);
        assert!(p.run_to_end(120_000));
    }
}

#[test]
fn no_mix_asks_for_nothing() {
    let mut p = player(Some(true));
    p.app.alternate_opening = true;
    p.set_prefs(prefs_off());
    p.play_from(0);
    p.seek(150_000);
    assert!(p.run_to_end(120_000));
    assert!(p.app.openings.is_empty());
    assert!(p.tracks.asked_apart.is_empty(), "transitions are off");
    let mut p = player(Some(true));
    p.app.held_back = None;
    p.replan();
    p.play_from(0);
    p.seek(150_000);
    p.run_for(10_000);
    assert!(p.tracks.asked_apart.is_empty());
}

/// A player let go of leaves nothing at work, and one that plays on has it done again.
#[test]
fn nobody_works_on_for_a_player_let_go_of() {
    let mut p = player(Some(false));
    p.play_from(0);
    p.seek(150_000);
    p.run_for(1_000);
    let wanted = |p: &Player| p.tracks.kept_apart.iter().filter(|w| w.strong_count() > 0).count();
    assert_eq!((p.tracks.kept_apart.len(), wanted(&p)), (1, 1));
    let (index, ms) = p.release().expect("it was playing");
    assert_eq!(wanted(&p), 0);
    p.jump(index, ms);
    p.run_for(1_000);
    assert_eq!((p.tracks.kept_apart.len(), wanted(&p)), (2, 1));
    let kept = p.tracks.kept_apart.clone();
    drop(p);
    assert!(kept.iter().all(|w| w.strong_count() == 0));
}

/// Its bytes ran out, then the song's download comes in.
#[test]
fn another_copy_of_the_song_is_another_try() {
    let mut p = player(Some(true));
    p.app.alternate_opening = true;
    p.tracks.broken.push("b".into());
    p.play_from(0);
    p.seek(150_000);
    p.run_for(5_000);
    assert_eq!(p.tracks.asked_apart, ["b"], "not over and over from the same bytes");
    p.tracks.broken.clear();
    p.tracks.copy = Some("downloaded".into());
    assert!(p.run_until(60_000, |p| p.mixing()));
    assert_eq!(p.tracks.asked_apart, ["b", "b"]);
    assert!(p.app.openings.is_empty());
    assert!(p.app.logged(WITHOUT), "{:?}", p.app.log);
}

const PARTED: &str = "the old song plays on without its singer";

/// "a", three minutes long, into "b" from 174 s on, or better from 160 s on where it goes without its singer from 163 s.
fn parting(done: Option<bool>) -> Player {
    let mut p = player(done);
    p.app.parts = Some((160_000, 163_000));
    p.replan();
    p
}

/// Where the seek bar shows the mix out of the first song as `p` plays on, each place once.
fn shown(p: &mut Player, ms: i64) -> Vec<Option<i64>> {
    let mut all = Vec::new();
    for _ in 0..ms / 500 {
        let now = p.mix_out(0).map(|m| m.start_ms);
        if all.last() != Some(&now) {
            all.push(now);
        }
        if p.mixing() {
            break;
        }
        p.run_for(500);
    }
    all
}

#[test]
fn the_old_song_plays_on_without_its_singer_once_that_is_at_hand() {
    let mut p = parting(Some(true));
    p.play_from(0);
    p.run_for(1_000);
    assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(160_000), "settled without a seek");
    assert_eq!(p.tracks.asked_apart, ["a"], "only the ending affects the choice");
    assert_eq!(shown(&mut p, 200_000), [Some(160_000)], "the marker stays put");
    assert_eq!(p.tracks.asked_apart[..2], ["a", "b"], "the ending first: the opening hangs on it");
    assert_eq!(p.app.partings.iter().find(|x| x.1 != Parting::Open), Some(&(p.app.seqs[0], Parting::Ready)));
    assert!(p.app.logged(PARTED) && p.app.logged(WITHOUT), "{:?}", p.app.log);
    assert!(p.run_to_end(120_000));
}

/// Two would sing at once: the mix is planned as if there were no such thing, well before it begins.
#[test]
fn an_ending_not_at_hand_in_time_leaves_the_mix_as_it_was() {
    for done in [Some(false), None] {
        let mut p = parting(done);
        p.play_from(0);
        p.seek(120_000);
        p.run_for(9_000);
        assert_eq!(p.mix_out(0), None);
        assert_eq!(shown(&mut p, 100_000), [None, Some(174_000)]);
        assert!(p.app.partings.iter().map(|x| x.1).filter(|x| *x != Parting::Open).eq([Parting::Refused]), "{:?}", p.app.partings);
        assert!(!p.app.logged(PARTED) && !p.app.logged("old song's singer"), "{:?}", p.app.log);
        assert!(p.run_to_end(120_000));
    }
    // One worked at in vain is known at once.
    let mut p = parting(Some(true));
    p.play_from(0);
    p.seek(20_000);
    // The playback reader is open, but the separate read of the ending fails.
    p.tracks.broken.push("a".into());
    p.run_for(1_000);
    assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(174_000), "{:?} {:?}", p.app.partings, p.tracks.asked_apart);
}

/// A big song's loader rests with part of it still to come: the ending is had once the rest is here, not only near the mix.
#[test]
fn an_ending_whose_bytes_come_later_is_had_well_before_the_mix() {
    let mut p = parting(None);
    p.play_from(0);
    p.run_for(3_000);
    assert_eq!(p.mix_out(0), None);
    p.tracks.apart = Some(true);
    p.run_for(15_000);
    assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(160_000), "two minutes and more ahead");
    assert_eq!(p.tracks.asked_apart, ["a"]);
}

#[test]
fn a_seek_finds_the_ending_or_goes_without() {
    // Too near for it to be worked out, then back.
    let mut p = parting(Some(true));
    p.play_from(0);
    p.seek(140_000);
    p.run_for(1_000);
    assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(174_000));
    p.seek(60_000);
    p.run_for(2_000);
    assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(160_000));
    // At hand by now, wherever in the mix one lands.
    p.seek(162_000);
    assert!(p.run_until(20_000, |p| p.mixing()));
    assert!(p.app.logged(PARTED), "{:?}", p.app.log);
    assert_eq!(p.tracks.asked_apart.iter().filter(|a| *a == "a").count(), 1);
}

/// Let go of in a long pause it is worked out again, and a skip gives it up.
#[test]
fn an_ending_let_go_of_is_not_counted_on() {
    let mut p = parting(Some(true));
    p.play_from(0);
    p.seek(100_000);
    p.run_for(3_000);
    assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(160_000));
    let (index, ms) = p.release().unwrap();
    p.tracks.apart = Some(false);
    p.jump(index, ms);
    assert!(p.run_until(100_000, |p| p.mixing()));
    assert!(!p.app.logged(PARTED), "{:?}", p.app.log);
    let mut p = parting(Some(false));
    p.play_from(0);
    p.seek(100_000);
    p.run_for(3_000);
    assert!(p.tracks.asked_apart == ["a"] && p.tracks.kept_apart[0].strong_count() > 0);
    p.next_song();
    p.run_for(1_000);
    assert_eq!(p.tracks.kept_apart[0].strong_count(), 0);
}

#[test]
fn a_song_that_repeats_ends_without_its_singer_each_time() {
    let mut p = parting(Some(true));
    p.set_repeat(nori_player::playlist::REPEAT_ONE);
    p.play_from(0);
    for _ in 0..2 {
        p.app.log.clear();
        p.seek(60_000);
        assert!(p.run_until(130_000, |p| p.mixing()));
        assert!(p.app.logged(PARTED), "{:?}", p.app.log);
        assert!(p.run_until(30_000, |p| !p.mixing()));
    }
    // The same recording queued twice.
    let mut p = parting(Some(true));
    p.queue.live.add(vec![ItemKey::own("a")], Hand::Next);
    p.queue_changed();
    p.play_from(0);
    for _ in 0..2 {
        p.app.log.clear();
        assert!(p.run_until(200_000, |p| p.mixing()));
        assert!(p.app.logged(PARTED), "{:?}", p.app.log);
        assert!(p.run_until(30_000, |p| !p.mixing()));
    }
}

/// A plugin's song stage changes the samples a passage would be mixed with: before it is worked out, or after.
#[test]
fn a_song_stage_leaves_the_singers_in() {
    let stage = || vec![StageSpec { maker: std::sync::Arc::new(crate::stages::MakesTremolo), slot: Slot::Song, rows: vec![0.5] }];
    for at_hand in [false, true] {
        let mut p = parting(Some(true));
        p.app.alternate_opening = true;
        p.play_from(0);
        p.seek(30_000);
        if at_hand {
            p.run_for(20_000);
            assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(160_000));
        }
        p.set_song_stages(stage());
        p.run_for(20_000);
        assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(174_000));
        assert_eq!(p.app.partings.last().unwrap().1, Parting::Refused);
        assert!(p.run_until(160_000, |p| p.mixing()));
        assert!(p.app.openings.is_empty());
        assert!(!p.app.logged(PARTED) && !p.app.logged(WITHOUT), "{:?}", p.app.log);
    }
}

const HOLDS: &str = "holding the ending";

/// The song ends alone although its ending was held for a mix: it is not left without its singer.
#[test]
fn a_song_nothing_follows_after_all_keeps_its_singer() {
    for case in ["paused at its end before", "paused at its end in the hold", "the next song fails", "the next song is late"] {
        let mut p = parting(Some(true));
        p.play_from(0);
        p.seek(60_000);
        p.run_for(5_000);
        assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(160_000));
        match case {
            "paused at its end before" => p.pause_at_end(true),
            "the next song fails" => p.tracks.broken.extend(["b".into(), "c".into()]),
            "the next song is late" => p.tracks.never.push("b".into()),
            _ => {}
        }
        assert!(p.run_until(120_000, |p| p.app.logged(HOLDS)), "{case}");
        if case == "paused at its end in the hold" {
            p.pause_at_end(true);
        }
        p.run_for(60_000);
        if case.starts_with("the next song") {
            assert_eq!(p.app.log.iter().filter(|l| l.contains(HOLDS)).count(), 1, "{case}: waited for again {:?}", p.app.log);
        }
        // Without its singer this song is all but silent. Waiting for a late song may leave a gap.
        let heard = p.sink.heard_samples();
        let sounds = heard.chunks(frames(0.05) * 2).filter(|c| c.iter().any(|s| s.unsigned_abs() > 6_000)).count();
        assert!(sounds > 119 * 20, "{case}: {} s {:?}", sounds as f64 / 20.0, p.app.log);
    }
}

/// Taken back in time, the ending is had without its singer again.
#[test]
fn a_song_that_is_followed_again_parts_again() {
    let mut p = parting(Some(true));
    p.play_from(0);
    p.seek(60_000);
    p.run_for(5_000);
    p.pause_at_end(true);
    p.run_for(1_000);
    assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(174_000));
    p.pause_at_end(false);
    p.run_for(1_000);
    assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(160_000));
}

/// A seek whose place is an estimate reads other samples than the passage was made from.
#[test]
fn an_ending_is_not_played_with_a_song_out_of_step() {
    for to in [100_000, 159_000] {
        let mut p = parting(Some(true));
        p.play_from(0);
        p.seek(60_000);
        p.run_for(5_000);
        assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(160_000));
        p.tracks.coarse = true;
        p.seek(to);
        assert!(p.run_until(90_000, |p| p.mixing()));
        assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(174_000));
        assert!(!p.app.logged(PARTED) && !p.app.logged("old song's singer"), "{:?}", p.app.log);
    }
}

/// Another song follows once the ending is held: the mix into that one, which begins sooner, is settled as it is made again.
#[test]
fn an_ending_made_again_for_another_song_is_settled() {
    let mut p = parting(Some(true));
    p.app.parts = Some((173_000, 175_000));
    p.play_from(0);
    p.seek(60_000);
    assert!(p.run_until(120_000, |p| p.app.logged(HOLDS)));
    assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(173_000));
    p.app.prefs = crossfade(10);
    p.app.parts = Some((171_000, 173_000));
    p.queue.live.add(vec![ItemKey::own("c")], Hand::Next);
    p.queue_changed();
    p.replan_ending();
    assert!(p.run_until(60_000, |p| p.mixing()));
    assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(170_000), "{:?}", p.app.log);
    assert!(!p.app.logged("late hold"), "{:?}", p.app.log);
}

/// Its passage is let go of once the next song is read, long before the mix is heard: nothing is made again for that.
#[test]
fn an_ending_made_without_its_singer_stays_as_it_is() {
    let mut p = parting(Some(true));
    p.play_from(0);
    p.seek(60_000);
    assert!(p.run_until(120_000, |p| p.app.logged(PARTED)));
    p.run_for(500);
    assert!(!p.mixing());
    p.replan_ending();
    assert!(!p.app.logged("is made again"), "{:?}", p.app.log);
    assert_eq!(p.mix_out(0).map(|m| m.start_ms), Some(160_000));
}

/// A missing opening is dealt with exactly once, with the source that will
/// actually play. Without an alternative the voice-band filter stays active.
#[test]
fn the_opening_is_decided_with_the_next_reader() {
    let mut heard = [0.0; 3];
    for (i, (waits, other)) in [(true, true), (true, false), (false, false)].into_iter().enumerate() {
        let mut p = Player::with_prefs(vec![track("a", &sine(3_000.0, 0.02, 60.0)), track("b", &sine(1_000.0, 0.2, 30.0))], crossfade(12));
        p.tracks.apart = Some(false);
        p.app.held_back = waits.then_some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 11_000, db: -60.0 });
        p.app.alternate_opening = other;
        p.replan();
        p.play_from(0);
        p.seek(40_000);
        assert!(p.run_until(20_000, |p| p.mixing()));
        p.run_for(8_000);
        assert_eq!(p.app.openings.len(), usize::from(waits), "{:?}", p.app.log);
        assert_eq!(p.app.logged(DOWN), waits && !other, "{:?}", p.app.log);
        let x = left(&p.sink.heard_samples());
        heard[i] = level_at(&x[x.len() - RATE as usize..], 1_000.0, RATE.into());
    }
    let down = db(heard[1] / heard[2]);
    assert!((-7.5..-6.0).contains(&down), "turned down by {down:.1} dB");
    assert!((heard[0] / heard[2] - 1.0).abs() < 0.01);
}

#[test]
fn a_late_or_inexact_seek_or_prepared_singer_keeps_the_mix() {
    for (done, start, coarse) in [(true, 150_000, false), (false, 175_000, false), (false, 150_000, true)] {
        let mut p = player(Some(done));
        p.tracks.coarse = coarse;
        p.app.alternate_opening = true;
        p.play_from(0);
        p.seek(start);
        assert!(p.run_until(40_000, |p| p.mixing()));
        assert!(p.app.openings.is_empty(), "{:?}", p.app.log);
        assert_eq!(p.app.logged(WITHOUT), done);
        assert_eq!(p.app.logged(DOWN), !done);
    }
}

#[test]
fn a_new_copy_of_the_same_song_uses_the_new_queue_entry() {
    let mut p = player(None);
    p.app.alternate_opening = true;
    p.play_from(0);
    p.seek(150_000);
    p.run_for(1_000);
    let old = p.queue.live.seqs()[1];
    p.queue.live.add(vec![ItemKey::own("b")], Hand::Next);
    p.queue_changed();
    let pair = (p.queue.live.seqs()[0], p.queue.live.seqs()[1]);
    assert_ne!(pair.1, old);
    assert!(p.run_until(40_000, |p| p.mixing()));
    assert_eq!(p.app.openings, [pair]);
}

/// A lead-in followed by a loop starts on the same timeline as the loop.
/// Otherwise starting to read the first round jumps the bar backwards by all the repeats.
#[test]
fn the_silent_lead_and_repeated_opening_share_a_clock() {
    let mut p = Player::with_prefs(vec![track("a", &sine(330.0, 0.1, 100.0)), track("b", &sine(440.0, 0.1, 100.0))], crossfade(12));
    p.app.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 24_000, db: -60.0 });
    p.app.in_loop = Some(nori_player::types::InLoop { ms: 4_360, repeats: 2 });
    p.app.alternate_opening = true;
    p.play_from(0);
    p.seek(55_000);
    let mut last = None;
    let mut switched = false;
    assert!(p.run_until(60_000, |p| {
        let bar = p.bar();
        let now = (bar.index.or(p.current()), bar.ms);
        if let Some((index, ms)) = last {
            if index == now.0 {
                assert!((-2..=30).contains(&(now.1 - ms)), "{last:?} to {now:?}");
            } else if index == Some(0) && now.0 == Some(1) {
                switched = true;
            }
        }
        last = Some(now);
        switched && !p.mixing()
    }));
    assert_eq!(p.app.openings.len(), 1);
}
