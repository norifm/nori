//! Both songs of a mix read side by side sound, bit for bit, as when the old one's ending is held whole.

use nori_player::engine::{Plan, Plans};
use nori_player::key::ItemKey;
use nori_player::playlist::Hand;
use nori_player::sim::{Audio, Player, Track};
use nori_player::types::{BassSwap, Bend, Brake, Echo, Glide, HeldBack, InLoop, OutLoop, Part, Rate, Reverb, Roll, TransitionKind, TransitionPlan, Window};

use crate::common::*;

const A_MS: i64 = 30_000;

/// What the held run and the one on decks play: the songs, the plan out of the first, and what happens meanwhile.
struct Case {
    name: &'static str,
    songs: Vec<Track>,
    plan: TransitionPlan,
    gains: [f32; 2],
    during: fn(&mut Player, i64),
    /// The mix has a deck.
    decked: bool,
}

fn plan(out_start_ms: i64, duration_ms: i64) -> TransitionPlan {
    TransitionPlan { out_start_ms, duration_ms, out_fade_end_ms: duration_ms, in_fade_end_ms: duration_ms, ..blind_plan(A_MS, 20_000, 6.0) }
}

fn floats(secs: f64, seed: u64) -> Audio {
    Audio::pcm_float(RATE, 2, &music(secs, seed).iter().map(|&v| f32::from(v) / 32_768.0).collect::<Vec<_>>())
}

fn cases() -> Vec<Case> {
    let pair = || vec![track("a", &music(30.0, 700)), track("b", &music(20.0, 701))];
    let at = |audio| Track::new("a", audio);
    let base = plan(18_000, 10_000);
    let w = |start_ms, end_ms| Window { start_ms, end_ms };
    let rate = |at_ms, speed| Rate { at_ms, speed };
    let mut all = Vec::new();
    let mut add = |name, songs, plan| all.push(Case { name, songs, plan, gains: [1.0; 2], during: |_, _| {}, decked: true });
    add("crossfade", pair(), base.clone());
    add("to the last frame", pair(), plan(20_000, 10_000));
    add("tempo", pair(), TransitionPlan { tempo_ratio: 1.04, tempo_ramp_ms: 3_000, bass_swap: Some(BassSwap { at_ms: 5_000, len_ms: 400, cut_hz: 180.0 }), ..base.clone() });
    add("bend", pair(), TransitionPlan { tempo_ratio: 1.05, bend: Some(Bend { start_ms: 1_000, end_ms: 6_000 }), ..base.clone() });
    add("bend at once", pair(), TransitionPlan { tempo_ratio: 0.96, bend: Some(Bend { start_ms: 0, end_ms: 6_000 }), ..base.clone() });
    add("varispeed bend", pair(), TransitionPlan { keep_pitch: false, tempo_ratio: 1.05, bend: Some(Bend { start_ms: 1_000, end_ms: 6_000 }), ..base.clone() });
    add("glide", pair(), TransitionPlan { out_glide: Some(Glide { window: w(2_000, 7_000), to: 1.4 }), ..base.clone() });
    add("rates", pair(), TransitionPlan { tempo_ratio: 0.97, in_rates: vec![rate(0.0, 0.97), rate(5_000.0, 1.0)], out_rates: vec![rate(0.0, 1.0), rate(1_000.0, 1.0), rate(5_000.0, 1.03), rate(9_000.0, 1.03)], ..base.clone() });
    let room = Reverb { send: w(2_000, 6_000), decay_s: 3.0, wet_db: -4.0, low_cut_hz: 200.0, freeze_ms: 0, fill_break: false, phrase_db: Some(-18.0), landing_db: Some(-16.0) };
    add("reverb wash", pair(), TransitionPlan { kind: TransitionKind::ReverbWash, reverb: Some(room), out_fade_end_ms: 6_000, room_tail_ms: 1_000, ..base.clone() });
    add("echo", pair(), TransitionPlan { echo: Some(Echo { delay_ms: 500, feedback: 0.5, wet_db: -6.0, send: Some(w(3_000, 6_000)), band: None, duck: None }), out_fade_end_ms: 6_000, ..base.clone() });
    add("switch", pair(), TransitionPlan { out_fade_start_ms: 3_990, out_fade_end_ms: 4_000, in_fade_start_ms: 3_990, in_fade_end_ms: 4_000, in_delay_ms: 3_900, duration_ms: 5_000, ..base.clone() });
    add("brake", pair(), TransitionPlan { brake: Some(Brake { start_ms: 4_000, len_ms: 1_500 }), out_fade_start_ms: 6_000, out_fade_end_ms: 7_000, ..base.clone() });
    add("roll", pair(), TransitionPlan { roll: Some(Roll { start_ms: 4_000, end_ms: 6_000, beat_ms: 500.0, incoming: false, solo_finish: false }), ..base.clone() });
    let looped = |at_ms, ms, rounds| TransitionPlan { out_loop: Some(OutLoop { at_ms, ms, rounds }), ..base.clone() };
    add("loop", pair(), looped(0, 2_000, None));
    add("loop, then on", pair(), looped(3_000, 1_000, Some(2)));
    add("loop of a beat", pair(), looped(6_000, 400, Some(5)));
    add("loop under a bend", pair(), TransitionPlan { tempo_ratio: 1.05, bend: Some(Bend { start_ms: 1_000, end_ms: 6_000 }), ..looped(2_000, 1_500, Some(2)) });
    add("bent loop at once", pair(), TransitionPlan { tempo_ratio: 1.05, bend: Some(Bend { start_ms: 0, end_ms: 6_000 }), ..looped(0, 1_500, Some(3)) });
    add("incoming loop", pair(), TransitionPlan { in_loop: Some(InLoop { ms: 2_000, repeats: 2 }), ..base.clone() });
    add("drums held", pair(), TransitionPlan { kind: TransitionKind::FilterRide, held_back: Some(HeldBack { part: Part::Drums, from_ms: 0, at_ms: 5_000, db: -24.0 }), ..base.clone() });
    add("a file that ends short", pair(), plan(24_000, 10_000));
    add("the next song at 48 kHz", vec![track("a", &music(30.0, 700)), Track::new("b", Audio::pcm(48_000, 2, &music(20.0, 701)))], TransitionPlan { tempo_ratio: 1.04, tempo_ramp_ms: 2_000, ..base.clone() });
    add("float", vec![at(floats(30.0, 700)), Track::new("b", floats(20.0, 701))], TransitionPlan { tempo_ratio: 1.05, bend: Some(Bend { start_ms: 1_000, end_ms: 6_000 }), ..base.clone() });
    let mp3 = Audio::mp3(&testdata("tone440.mp3").repeat(20));
    let mp3_ms = mp3.duration_us() / 1000;
    add("mp3", vec![at(mp3), track("b", &music(20.0, 701))], TransitionPlan { out_start_ms: mp3_ms - 8_000, ..plan(0, 7_500) });
    add("the new song shorter than the mix", vec![track("a", &music(30.0, 700)), track("b", &music(4.0, 701)), track("c", &music(8.0, 702))], base.clone());
    add("the new song shorter than the loop", vec![track("a", &music(30.0, 700)), track("b", &music(4.0, 701)), track("c", &music(8.0, 702))], looped(3_000, 1_000, Some(4)));
    // Skipping to within the mix.
    add("sought into", pair(), TransitionPlan { tempo_ratio: 1.05, bend: Some(Bend { start_ms: 1_000, end_ms: 6_000 }), ..base.clone() });
    all.last_mut().unwrap().during = |p, step| if step == 40 { p.seek(20_500) };
    for (name, plan) in [("replay gain", base.clone()), ("replay gain under a bend", TransitionPlan { tempo_ratio: 1.05, bend: Some(Bend { start_ms: 1_000, end_ms: 6_000 }), ..base.clone() })] {
        all.push(Case { name, songs: pair(), plan, gains: [0.6, 0.8], during: |_, _| {}, decked: true });
    }
    all
}

/// Everything heard, and the most of the ending that was at hand while it was mixed.
fn play(c: &Case, held: bool) -> (Vec<u8>, Option<usize>) {
    let mut p = Player::with_prefs(c.songs.clone(), crossfade(6));
    p.tracks.held = held;
    p.engine.plans = Plans::Led(Some((ItemKey::own("a"), Box::new(Plan { incoming_id: ItemKey::own("b"), mixer: c.plan.clone(), awaits_analysis: false, parted: None }))));
    for (id, gain) in ["a", "b"].into_iter().zip(c.gains) {
        p.app.gains.insert(id.into(), gain);
    }
    p.play_from(0);
    let (mut step, mut at_hand) = (0, None);
    assert!(p.run_until(90_000, |p| {
        (c.during)(p, step);
        step += 1;
        let words = p.engine.words();
        if let Some((_, w)) = words.split_once("on its deck with ") {
            at_hand = at_hand.max(w.split(' ').next().and_then(|n| n.parse().ok()));
        }
        p.ended()
    }), "{} ended", c.name);
    assert!(p.sink.gaps.is_empty(), "{}: ran dry {:?}", c.name, p.sink.gaps);
    (p.sink.heard.clone(), at_hand)
}

fn digest(heard: &[u8]) -> u64 {
    heard.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

/// Mixes as the player plans them, and what can come between the ending being held and the next song.
#[test]
fn what_happens_around_a_mix_sounds_the_same_on_decks() {
    let quiet = |id: &str, secs: f64| track(id, &sine(220.0, 0.2, secs));
    let songs = || vec![track("a", &music(40.0, 710)), track("b", &music(30.0, 711)), track("c", &music(20.0, 712))];
    type Story<'a> = (&'a str, bool, Box<dyn Fn(&mut Player) + Sync + 'a>, Box<dyn Fn() -> Vec<Track> + Sync + 'a>);
    let plain = |p: &mut Player| p.play_from(0);
    let stories: Vec<Story> = vec![
        ("planned", true, Box::new(plain), Box::new(songs)),
        ("the old song converted", true, Box::new(plain), Box::new(|| vec![track("a", &music(20.0, 710)), Track::new("b", Audio::pcm(48_000, 2, &music(30.0, 711))), Track::new("c", Audio::pcm(96_000, 2, &music(30.0, 712)))])),
        ("without its singer", true, Box::new(|p: &mut Player| {
            p.app.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 4_000, db: -60.0 });
            p.app.parts = Some((160_000, 163_000));
            p.tracks.apart = Some(true);
            p.replan();
            p.play_from(0);
            p.seek(130_000);
        }), Box::new(move || vec![quiet("a", 180.0), quiet("b", 30.0), quiet("c", 30.0)])),
        ("the next song slow to open", true, Box::new(|p: &mut Player| {
            p.tracks.slow.push("b".into());
            p.play_from(0);
        }), Box::new(songs)),
        ("the next song broken", false, Box::new(|p: &mut Player| {
            p.tracks.broken.push("b".into());
            p.play_from(0);
        }), Box::new(songs)),
        // Its deck is gone by the time the story is told.
        ("skipped out of the mix", false, Box::new(|p: &mut Player| {
            p.play_from(0);
            assert!(p.run_until(60_000, |p| p.mixing()));
            p.run_for(1_000);
            p.next_song();
        }), Box::new(songs)),
        // Still held, one is cut at another moment: the few ms it is joined over sound of what was made so far.
        ("the ending made again in the mix", true, Box::new(|p: &mut Player| {
            p.play_from(0);
            assert!(p.run_until(60_000, |p| p.engine.words().starts_with("mixing")));
            p.app.prefs = crossfade(3);
            p.queue.live.add(vec![ItemKey::own("c")], Hand::Next);
            p.queue_changed();
            p.replan_ending();
        }), Box::new(songs)),
        ("sought back out of the mix", true, Box::new(|p: &mut Player| {
            p.play_from(0);
            assert!(p.run_until(60_000, |p| p.mixing()));
            p.seek(5_000);
        }), Box::new(songs)),
    ];
    let wrong: Vec<String> = par_map(&stories, |(name, decked, story, songs)| {
        let run = |held| {
            let mut p = Player::with_prefs(songs(), crossfade(6));
            p.tracks.held = held;
            story(&mut p);
            let mut on_deck = false;
            assert!(p.run_until(200_000, |p| {
                on_deck |= p.engine.words().contains("on its deck");
                p.ended()
            }), "{name} ended");
            (p.sink.heard.clone(), on_deck, p.sink.gaps.len())
        };
        let ((held, no, gaps), (heard, yes, more)) = (run(true), run(false));
        println!("{name:<36} {:016x} {:016x} {} bytes, on a deck {yes}, gaps {gaps} {more}", digest(&held), digest(&heard), held.len());
        (held != heard || no || yes != *decked || more > gaps).then(|| name.to_string())
    }).into_iter().flatten().collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A song still coming in is held as before, and one that comes late does not stop the one that plays.
#[test]
fn songs_still_coming_in_mix_as_before() {
    for late in ["a", "b"] {
        let run = |held| {
            let mut p = Player::with_prefs(vec![track("a", &music(30.0, 720)), track("b", &music(20.0, 721))], crossfade(6));
            let here = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            p.tracks.held = held;
            p.tracks.arriving.push((late.into(), here.clone()));
            p.play_from(0);
            let mut on_deck = false;
            p.run_until(28_000, |p| {
                on_deck |= p.engine.words().contains("on its deck");
                false
            });
            here.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(p.run_until(60_000, |p| p.ended()));
            (p.sink.heard.clone(), on_deck, p.sink.gaps.len())
        };
        let ((held, _, gaps), (heard, on_deck, more)) = (run(true), run(false));
        assert!(held == heard && gaps == more, "{late} late: {gaps} and {more} gaps");
        assert_eq!(on_deck, late == "b", "{late} late");
    }
}

#[test]
fn a_mix_on_decks_is_the_one_out_of_a_hold() {
    let cases = cases();
    let wrong: Vec<String> = par_map(&cases, |c| {
        let ((held, none), (decked, at_hand)) = (play(c, true), play(c, false));
        println!("{:<36} {:016x} {:016x} {} bytes, {at_hand:?} at hand", c.name, digest(&held), digest(&decked), held.len());
        let first = held.iter().zip(&decked).position(|(a, b)| a != b);
        let same = held == decked && none.is_none() && at_hand.is_some() == c.decked;
        (!same).then(|| format!("{}: from byte {first:?} of {} and {}, {at_hand:?} at hand", c.name, held.len(), decked.len()))
    }).into_iter().flatten().collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}
