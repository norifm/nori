//! What is told of each transition (`nori_player::played`) against what the simulated card played.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use nori_player::automix::ANALYSIS_VERSION;
use nori_player::engine::{Plan, Plans};
use nori_player::key::ItemKey;
use nori_player::played::{Change, Reached, Record, Source, Trace, Unmixed};
use nori_player::playlist::Hand;
use nori_player::sim::{prefs_off, Audio, Player, Track};
use nori_player::transitions::TransitionPrefs;
use nori_player::types::{BarProfile, Beat, Bend, Edge, HeldBack, InLoop, MixStyle, Part, Reverb, TrackAnalysis, TransitionKind, TransitionPlan, Window};

use crate::common::*;

/// Every song's length, and the crossfade between them, s.
const SONG_S: f64 = 20.0;
const FADE_S: f64 = 4.0;

fn song(id: &str, seed: u64) -> Track {
    track(id, &music(SONG_S, seed))
}

/// Listed longer than its file is by `ms`.
fn short(id: &str, seed: u64, ms: i64) -> Track {
    song(id, seed).listed_as((SONG_S * 1000.0) as i64 + ms)
}

/// Plays `tracks` as `drive` does, and what was told of it. Not told, the same is heard, planned and logged.
fn told(tracks: impl Fn() -> Vec<Track>, prefs: TransitionPrefs, drive: impl Fn(&mut Player)) -> Vec<Record> {
    let run = |trace: Option<Trace>| {
        let mut p = Player::with_prefs(tracks(), prefs);
        p.app.trace = trace;
        drive(&mut p);
        p
    };
    let (mut p, plain) = (run(Some(Trace::default())), run(None));
    let all: Vec<Record> = p.app.trace.take().unwrap().records().cloned().collect();
    for r in &all {
        println!("{r}");
        assert_eq!(r.unexplained(), [""; 0], "{r}");
    }
    assert!(plain.app.trace.is_none());
    p.app.log.retain(|l| !(l.starts_with("mix ") && l.contains("; reached ")));
    assert_eq!(p.app.log, plain.app.log);
    assert_eq!((&p.app.partings, &p.app.ends_by, &p.app.kinds_into), (&plain.app.partings, &plain.app.ends_by, &plain.app.kinds_into));
    assert!(p.sink.heard_samples() == plain.sink.heard_samples() && p.sink.gaps == plain.sink.gaps, "it changed what was heard");
    all
}

/// From the first song, unless it plays already.
fn to_end(p: &mut Player) {
    if p.current().is_none() {
        p.play_from(0);
    }
    assert!(p.run_to_end(400_000), "{:?}", p.app.log);
}

fn played(tracks: impl Fn() -> Vec<Track>) -> Vec<Record> {
    told(tracks, crossfade(FADE_S as i32), to_end)
}

/// The same two songs, each queued twice: every ending is its own record, by queue entry and stream, and says what was
/// planned was played.
#[test]
fn songs_queued_twice_are_told_apart() {
    let queue = || { let (a, b) = (song("a", 1), song("b", 2)); vec![a.clone(), b.clone(), a, b] };
    let all = played(queue);
    let seqs = Player::new(queue()).queue.read(|q| q.seqs().to_vec());
    let mixes = &all[..3];
    for (i, r) in mixes.iter().enumerate() {
        let (plan, late_ms) = r.played.as_ref().unwrap();
        assert_eq!((r.from.seq, r.into.unwrap().seq), (seqs[i], seqs[i + 1]), "{r}");
        assert_eq!((r.reached, r.unmixed, r.flushed, *late_ms), (Reached::HeardOut, None, false, 0), "{r}");
        assert!(r.changes.is_empty() && r.plans.len() == 1, "{r}");
        let answer = r.plans[0].answer.as_ref().unwrap();
        assert_eq!((answer.seq, &answer.chosen), (seqs[i], plan), "{r}");
        let offers = answer.offers.as_ref().unwrap();
        assert!(offers.list.len() == 1 && offers.list[0].chosen && offers.runner_up.is_none(), "{r}");
    }
    let serials: Vec<u64> = mixes.iter().map(|r| r.from.serial).collect();
    assert!(serials.windows(2).all(|w| w[0] < w[1]) && mixes.windows(2).all(|w| w[0].into.unwrap() == w[1].from), "{serials:?}");
    // The last song has nothing to end into.
    assert!(all[3..].iter().all(|r| r.played.is_none() && r.unmixed.is_none()));
}

/// A file that ends in its mix, one that ends before it, and the same song whole again: each with its reason.
#[test]
fn a_file_that_ends_early_says_so() {
    let all = played(|| vec![short("a", 1, 1_500), song("b", 2), short("c", 3, 6_000), short("a", 1, 1_500), song("d", 4)]);
    let drawn = &all[0];
    let (plan, _) = drawn.played.as_ref().unwrap();
    let [change] = &drawn.changes[..] else { panic!("{drawn}") };
    let Change::FileShort { ended_ms, heard_ms } = change.why else { panic!("{drawn}") };
    assert_eq!(((ended_ms - 2_500).abs() <= 1, heard_ms), (true, 4_000), "{drawn}");
    assert!(change.fields.contains(&"duration_ms") && change.fields.contains(&"out_fade_end_ms"), "{drawn}");
    assert_eq!((&change.plan, plan.duration_ms < 4_000, drawn.reached), (plan, true, Reached::HeardOut), "{drawn}");
    // What was chosen stays beside it.
    assert_eq!(drawn.plans[0].answer.as_ref().unwrap().chosen.duration_ms, 4_000);
    assert!(all[1].changes.is_empty() && all[1].reached == Reached::HeardOut, "{}", all[1]);
    assert_eq!((all[2].unmixed, all[2].played.is_none(), all[2].reached), (Some(Unmixed::NothingHeld), true, Reached::Nothing), "{}", all[2]);
    // The first song again: the same change, told of this entry.
    assert!(all[3].from.seq != drawn.from.seq && all[3].changes == drawn.changes && all[3].reached == Reached::HeardOut, "{}", all[3]);
}

/// Seeks into a mix, whose loop is dropped, then back out of it and through it whole.
#[test]
fn a_mix_come_into_late_or_left_says_so() {
    let all = told(three, crossfade(FADE_S as i32), |p| {
        p.app.in_loop = Some(InLoop { ms: 500, repeats: 1 });
        p.play_from(0);
        p.run_for(2_000);
        p.seek(17_500);
        assert!(p.run_until(20_000, |p| p.mixing()));
        p.run_for(200);
        // Back to the start of the old song, its mix half heard, and then to its end once more.
        p.seek(1_000);
        p.run_for(1_000);
        p.seek(14_000);
        to_end(p);
    });
    let entry = all[0].from.seq;
    let of: Vec<&Record> = all.iter().filter(|r| r.from.seq == entry).collect();
    let mixed: Vec<&&Record> = of.iter().filter(|r| r.played.is_some()).collect();
    assert_eq!(mixed.len(), 2);
    assert!((1_400..=1_700).contains(&mixed[0].played.as_ref().unwrap().1), "{}", mixed[0]);
    assert_eq!((mixed[0].reached, mixed[0].flushed), (Reached::Heard, true), "{}", mixed[0]);
    assert_eq!((mixed[1].played.as_ref().unwrap().1, mixed[1].reached, mixed[1].flushed), (0, Reached::HeardOut, false), "{}", mixed[1]);
    let changes = |r: &Record| r.changes.iter().map(|c| (c.why, c.fields.clone())).collect::<Vec<_>>();
    assert_eq!((changes(mixed[0]), changes(mixed[1])), (vec![(Change::Joined, vec!["in_loop"])], vec![]));
    // Sought back into, it is the same stream still, and what it goes over to a new one.
    assert_eq!(mixed[0].from, mixed[1].from);
    assert!(mixed[0].into.unwrap().serial < mixed[1].into.unwrap().serial);
}

/// The song after it can't be played, or does not come: its ending was held for a mix and let go.
#[test]
fn an_ending_let_go_says_so() {
    for (late, why) in [(false, Unmixed::SourceEnded), (true, Unmixed::Starved)] {
        let all = told(|| vec![song("a", 1), song("b", 2)], crossfade(FADE_S as i32), |p| {
            if late { p.tracks.never.push("b".into()) } else { p.tracks.broken.push("b".into()) }
            p.play_from(0);
            p.run_for(40_000);
        });
        let [r] = &all[..] else { panic!("{all:?}") };
        assert_eq!((r.unmixed, r.played.is_none(), r.reached, r.into), (Some(why), true, Reached::Nothing, None), "{r}");
    }
}

/// Come into late while the next song is on its way, then left before that came: the mix played whole after it is its own.
#[test]
fn a_held_ending_left_says_so() {
    let all = told(three, crossfade(FADE_S as i32), |p| {
        p.tracks.never.push("b".into());
        p.app.in_loop = Some(InLoop { ms: 500, repeats: 1 });
        p.play_from(0);
        p.run_for(1_000);
        p.seek(17_500);
        p.run_for(300);
        assert!(p.engine.holding());
        p.tracks.never.clear();
        p.seek(10_000);
        to_end(p);
    });
    let [left, whole, ..] = &all[..] else { panic!("{all:?}") };
    assert_eq!((left.from, left.flushed, left.played.is_none(), left.reached), (whole.from, true, true, Reached::Nothing), "{left}");
    assert_eq!(left.changes.iter().map(|c| c.why).collect::<Vec<_>>(), [Change::Joined]);
    assert!(whole.changes.is_empty() && whole.played.as_ref().unwrap().0.in_loop.is_some() && whole.reached == Reached::HeardOut, "{whole}");
}

/// Skipped in its mix, another song queued next once the mix was made, and transitions turned off before it.
#[test]
fn a_mix_given_up_or_made_again_says_so() {
    let skipped = told(three, crossfade(FADE_S as i32), |p| {
        p.play_from(0);
        assert!(p.run_until(20_000, |p| p.mixing()));
        p.next_song();
        to_end(p);
    });
    assert!(skipped[0].flushed && skipped[0].reached == Reached::Heard, "{}", skipped[0]);

    let requeued = told(three, crossfade(FADE_S as i32), |p| {
        p.play_from(0);
        assert!(p.run_until(20_000, |p| p.app.logged("mixing: the next track arrived")));
        assert!(!p.mixing());
        p.queue.live.add(vec![ItemKey::own("c")], Hand::Next);
        p.queue_changed();
        p.replan_ending();
        to_end(p);
    });
    let of: Vec<&Record> = requeued.iter().filter(|r| r.from.seq == requeued[0].from.seq).collect();
    assert_eq!((of[0].reached, of[0].flushed, of.last().unwrap().reached), (Reached::Made, true, Reached::HeardOut), "{of:?}");
    assert_ne!(of[0].into.unwrap().seq, of.last().unwrap().into.unwrap().seq);

    let off = told(three, crossfade(FADE_S as i32), |p| {
        p.play_from(0);
        p.run_for(5_000);
        p.set_prefs(prefs_off());
        to_end(p);
    });
    let [planned, gapless] = &off[0].plans[..] else { panic!("{}", off[0]) };
    assert!(planned.plan.is_some() && gapless.plan.is_none() && off[0].played.is_none() && off[0].unmixed.is_none(), "{}", off[0]);
}

fn three() -> Vec<Track> {
    vec![song("a", 1), song("b", 2), song("c", 3)]
}

/// A leader's plan out of `from` into `to`, 4 s from 12 s on: no planner here chose it.
fn led(p: &mut Player, from: &str, to: &str, edit: impl Fn(&mut TransitionPlan)) {
    let mut mixer = TransitionPlan { out_start_ms: 12_000, ..blind_plan(20_000, 20_000, FADE_S as f32) };
    edit(&mut mixer);
    p.engine.plans = Plans::Led(Some((ItemKey::own(from), Box::new(Plan { incoming_id: ItemKey::own(to), mixer, awaits_analysis: false, parted: None }))));
    p.replan();
}

/// The only change to the first ending mixed, its fields, and that it was heard whole.
fn one_change(all: &[Record]) -> (Change, Vec<&'static str>) {
    let r = all.iter().find(|r| r.played.is_some()).unwrap();
    let [change] = &r.changes[..] else { panic!("{r}") };
    assert_eq!((&change.plan, r.reached, r.unmixed), (&r.played.as_ref().unwrap().0, Reached::HeardOut, None), "{r}");
    assert!(r.plans.iter().all(|t| t.answer.is_none()), "nothing was offered here: {r}");
    (change.why, change.fields.clone())
}

#[test]
fn a_leaders_plan_come_too_late_says_so() {
    let all = told(|| vec![track("a", &music(60.0, 1)), song("b", 2)], crossfade(FADE_S as i32), |p| {
        p.engine.plans = Plans::Led(None);
        p.play_from(0);
        assert!(p.run_until(20_000, |p| p.sink.heard_frames > frames(11.5) as u64));
        // The output holds some seconds: read is a place inside this mix.
        led(p, "a", "b", |m| *m = TransitionPlan { out_start_ms: 12_000, ..blind_plan(60_000, 20_000, 12.0) });
        to_end(p);
    });
    assert_eq!((all[0].unmixed, all[0].played.is_none(), all[0].reached), (Some(Unmixed::LeaderLate), true, Reached::Nothing), "{}", all[0]);
}

/// Bit-perfect output turned on while an ending is held: the next song comes at its own rate, and nothing can be mixed.
#[test]
fn a_song_of_another_format_says_so() {
    let tracks = || vec![song("a", 1), Track::new("b", Audio::pcm(48_000, 2, &music(SONG_S, 2)))];
    let all = told(tracks, crossfade(FADE_S as i32), |p| {
        let here = Arc::new(AtomicBool::new(false));
        p.tracks.arriving.push(("b".into(), here.clone()));
        // Read beside the next song, the ending would be in the mix at once.
        p.tracks.held = true;
        p.play_from(0);
        assert!(p.run_until(20_000, |p| p.engine.holding()));
        p.engine.lock_rate = false;
        here.store(true, Ordering::Release);
        to_end(p);
    });
    assert_eq!((all[0].unmixed, all[0].played.is_none(), all[0].reached), (Some(Unmixed::Format), true, Reached::Nothing), "{}", all[0]);
}

/// The old song's file ends once the next one is up: only its fade in the room ends sooner.
#[test]
fn a_wash_cut_short_says_so() {
    let all = told(|| vec![track("a", &music(15.869, 1)).listed_as(20_000), song("b", 2)], crossfade(FADE_S as i32), |p| {
        led(p, "a", "b", |m| {
            m.kind = TransitionKind::ReverbWash;
            (m.duration_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (9_223, 2_444, 4_723);
            (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_424, 2_424, 2_444);
            let send = Window { start_ms: 0, end_ms: 4_723 };
            m.reverb = Some(Reverb { send, decay_s: 9.0, wet_db: 0.0, low_cut_hz: 250.0, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: false });
        });
        to_end(p);
    });
    let (why, fields) = one_change(&all);
    let Change::FadeShort { ended_ms, heard_ms } = why else { panic!("{why:?}") };
    assert!((3_868..=3_869).contains(&ended_ms) && heard_ms >= 4_723, "{why:?}");
    assert_eq!(fields, ["out_fade_end_ms", "reverb"]);
}

/// Jumped to while the output is at another rate, the song has its mix planned before the output follows: it is bent as
/// planned, with nothing to tell (`Change::Unstretched` is tested in the engine, as no playback gets there).
#[test]
fn a_bend_planned_before_the_output_changes_rate_is_kept() {
    let other = |id: &str, seed| Track::new(id, Audio::pcm(48_000, 2, &cached_at_48(seed)));
    let all = told(|| vec![song("a", 1), other("b", 2), other("c", 3)], prefs_off(), |p| {
        led(p, "b", "c", |m| {
            m.kind = TransitionKind::BeatMatched;
            (m.tempo_ratio, m.bend) = (1.03, Some(Bend { start_ms: 0, end_ms: 2_000 }));
        });
        p.play_from(0);
        p.run_for(2_000);
        p.play_from(1);
        to_end(p);
    });
    let r = all.iter().find(|r| r.played.is_some()).unwrap();
    assert!(r.changes.is_empty() && r.played.as_ref().unwrap().0.bend.is_some() && r.reached == Reached::HeardOut, "{r}");
}

fn cached_at_48(seed: u64) -> Vec<i16> {
    let mut x = music(22.0, seed);
    x.truncate(48_000 * SONG_S as usize * 2);
    x
}

/// "a", three minutes long, into "b" whose singer waits: from 174 s on, or better from 160 s on, where "a" goes without its
/// singer from 163 s. Its offers, that alternate and what was played stay apart.
#[test]
fn singers_taken_out_or_turned_down_say_so() {
    let quiet = |secs: f64| sine(220.0, 0.2, secs);
    let tracks = || vec![track("a", &quiet(180.0)), track("b", &quiet(30.0))];
    let run = |at_hand: bool| told(tracks, crossfade(6), |p| {
        p.app.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 4_000, db: -60.0 });
        p.app.parts = Some((160_000, 163_000));
        p.tracks.apart = Some(at_hand);
        p.play_from(0);
        p.seek(120_000);
        to_end(p);
    });
    for at_hand in [true, false] {
        let all = run(at_hand);
        let r = all.iter().find(|r| r.played.is_some()).unwrap();
        let start = |p: &TransitionPlan| p.out_start_ms;
        let main = r.plans.iter().find(|t| t.plan.as_ref().is_some_and(|p| p.parted.is_some())).unwrap();
        let (plan, answer) = (main.plan.as_ref().unwrap(), main.answer.as_ref().unwrap());
        assert_eq!((start(&plan.mixer), start(plan.parted.as_ref().unwrap())), (174_000, 160_000), "{r}");
        let offers = answer.offers.as_ref().unwrap();
        assert!(start(&answer.chosen) == 174_000 && offers.list.iter().all(|o| o.out_start_ms == 174_000) && offers.runner_up.is_none(), "{r}");
        let last = r.plans.last().unwrap().plan.as_ref().unwrap();
        let heard = &r.played.as_ref().unwrap().0;
        assert!(last.parted.is_none() && start(&last.mixer) == start(heard) && r.reached == Reached::HeardOut, "{r}");
        assert_eq!((start(heard), heard.out_unsung_from_ms), if at_hand { (160_000, Some(163_000)) } else { (174_000, None) }, "{r}");
        let changes: Vec<_> = r.changes.iter().map(|c| (c.why, c.fields.clone())).collect();
        assert_eq!(changes, if at_hand { vec![(Change::SingerOut, vec!["held_back"])] } else { vec![] }, "{r}");
    }
    // A leader's plan has no other to take instead.
    let all = told(three, crossfade(FADE_S as i32), |p| {
        led(p, "a", "b", |m| m.out_unsung_from_ms = Some(13_000));
        to_end(p);
    });
    assert_eq!(one_change(&all), (Change::SingerDown, vec!["out_eq", "out_unsung_from_ms"]));
}

const LONG_MS: i64 = 120_000;

/// The measurements of a song with a beat at its end, and of one that opens on a pad for two bars before its own.
fn measured() -> (TrackAnalysis, TrackAnalysis) {
    const BAR: i64 = 1_395;
    let n = Edge::LEVELS;
    let edge = |from: usize| {
        let mut parts = vec![120; 4 * n];
        parts[from..2 * n].fill(32);
        Edge { levels: vec![28; n], bass_percent: vec![30; n], mids: vec![34; n], highs: vec![40; n], parts, ..Edge::default() }
    };
    let full = BarProfile { pulse: 0.9, ..BarProfile::default() };
    let record = TrackAnalysis {
        analysis_version: ANALYSIS_VERSION, duration_ms: LONG_MS, silence_end_ms: LONG_MS, mixramp_end_ms: LONG_MS, lufs: -12.0, beats_per_bar: 4,
        ..TrackAnalysis::default()
    };
    let a = TrackAnalysis {
        tail: Some(edge(0)), bpm: 95.0, outro_bpm: 95.0, outro_bars: vec![BarProfile { start_ms: LONG_MS - BAR, ..full }], ..record.clone()
    };
    let mut head = edge(13);
    head.parts[2 * n..3 * n].fill(32);
    let b = TrackAnalysis {
        head: Some(head), drop_ms: 2 * BAR, bpm: 172.0, intro_bpm: 172.0,
        intro_beats: (0..=16).map(|i| Beat { at_ms: i * BAR / 4, sure: true, downbeat: i % 4 == 0 }).collect(),
        intro_bars: (0..=4).map(|i| BarProfile { start_ms: i * BAR, low_db: if i < 2 { -10.0 } else { 0.0 }, pulse: if i < 2 { 0.0 } else { 0.9 }, ..full }).collect(),
        ..record
    };
    (a, b)
}

/// A pair the DJ had several mixes for: how each was judged, and the one that came second. The measurements came late, so
/// the plan made without them is told too; and once they are lost again, that one would come too late.
#[test]
fn a_measured_pair_tells_what_was_offered() {
    let style = MixStyle::Dj;
    let prefs = TransitionPrefs { auto_mix: true, auto_mix_max_s: style.longest_s(), max_tempo_change_pct: style.tempo_pct(), style, ..prefs_off() };
    let long = |id: &str, seed| Track::new(id, Audio::looped(RATE, 2, &music(1.0, seed), frames(LONG_MS as f64 / 1000.0) as u64));
    let all = told(|| vec![long("a", 1), long("b", 2)], prefs, |p| {
        p.app.measure_ahead = false;
        p.app.analyses.clear();
        p.play_from(0);
        p.run_for(2_000);
        let (a, b) = measured();
        p.app.analyses.extend([("a".into(), a), ("b".into(), b)]);
        p.replan_ending();
        assert!(p.run_until(LONG_MS, |p| p.current() == Some(0) && p.now_ms > 110_000));
        p.app.analyses.clear();
        p.replan_ending();
        to_end(p);
    });
    let r = &all[0];
    let [blind, pad, late, kept] = &r.plans[..] else { panic!("{r}") };
    assert_eq!((blind.kept, pad.kept, late.kept, kept.kept), (false, false, false, true), "{r}");
    assert_eq!(kept.plan, pad.plan);
    assert_eq!((&r.played.as_ref().unwrap().0, r.reached), (&pad.plan.as_ref().unwrap().mixer, Reached::HeardOut), "{r}");
    let offers = pad.answer.as_ref().unwrap().offers.as_ref().unwrap();
    let told: Vec<_> = offers.list.iter().map(|o| (o.source, o.kind, o.chosen)).collect();
    assert_eq!(told, [
        (Source::First, TransitionKind::ReverbWash, false), (Source::Phrases, TransitionKind::BeatlessBlend, true), (Source::Phrases, TransitionKind::BeatlessBlend, false),
    ]);
    // All three were allowed: the lowest rank is played, and the next one is the runner-up.
    let ranks: Vec<_> = offers.list.iter().map(|o| o.rank.unwrap()).collect();
    assert!(offers.list.iter().all(|o| o.vetoes.is_empty()) && ranks[1] < ranks[2] && ranks[2] < ranks[0], "{ranks:?}");
    assert_eq!(offers.runner_up.as_ref().unwrap().out_start_ms, offers.list[2].out_start_ms);
}
