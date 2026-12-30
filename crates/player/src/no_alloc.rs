//! Steady-state playback must not allocate on the audio thread. The test binary counts allocations
//! per thread; each per-buffer path runs past a warm-up and must then make none.

use crate::apart::Spans;
use crate::automix::analysis::Analyzer;
use crate::automix::plan;
use crate::dsp::{Band, Equalizer};
use crate::engine::{Downstream, Heard, Host, Plan, StreamFormat, TransitionEngine};
use crate::heard::{HeardTracker, PlayerNow};
use crate::pcm::{Encoding, Format};
use crate::silence::SilenceSkipper;
use crate::speed::SpeedPitch;
use crate::types::{AutoMixSettings, TransitionPlan};

nori_testdir::count_allocations!();

#[test]
fn moving_one_song_in_an_unshared_queue_needs_no_scratch_space() {
    let mut list = crate::playlist::Playlist::default();
    list.set(vec![crate::key::ItemKey::own("repeat"); 4096], Some(3), false, 0);
    let current = list.seqs()[3];
    let count = allocations(|| list.move_range(2, 3, 10));
    assert_eq!(list.current(), Some(2));
    assert_eq!(list.seqs()[2], current);
    assert_eq!(count, 0);
}

/// Allocations of `f` over `chunk`-sized pieces of `data`, after the first 16.
fn steady<T>(data: &[T], chunk: usize, mut f: impl FnMut(&[T])) -> u64 {
    assert!(data.len() > chunk * 16, "no buffers after warm-up");
    data.chunks(chunk).enumerate().map(|(i, c)| allocations(|| f(c)) * (i >= 16) as u64).sum()
}

const RATE: u32 = 44_100;
const FMT: Format = Format { rate: RATE, channels: 2, encoding: Encoding::Pcm16 };
const CHUNK: usize = 4608;

fn tone(secs: f64, hz: f64) -> Vec<u8> {
    tone_at(RATE, secs, hz)
}

fn tone_at(rate: u32, secs: f64, hz: f64) -> Vec<u8> {
    (0..(rate as f64 * secs) as usize)
        .flat_map(|i| {
            let v = ((i as f64 / rate as f64 * hz * std::f64::consts::TAU).sin() * 9000.0) as i16;
            [v, v]
        })
        .flat_map(|v| v.to_le_bytes())
        .collect()
}

/// Takes everything, with a playhead 2 s behind what was written.
struct Sink {
    bytes: usize,
}

impl Downstream for Sink {
    fn configure(&mut self, _: Format) {}
    fn handle_buffer(&mut self, data: &[u8], from: usize, _: i64) -> (bool, usize) {
        self.bytes += data.len() - from;
        (true, data.len() - from)
    }
    fn handle_discontinuity(&mut self) {}
    fn position_us(&mut self, _: bool) -> Option<i64> {
        Some((FMT.us(self.bytes) - 2_000_000).max(0))
    }
}

struct App {
    plan: Option<Plan>,
    analyse: bool,
}

impl Host for App {
    fn plan_for(&mut self, _: &crate::key::ItemKey, _: u64) -> Option<Plan> {
        self.plan.clone()
    }
    fn wants_analysis(&mut self, _: &crate::key::ItemKey) -> Option<u64> {
        self.analyse.then_some(0)
    }
    fn analysed(&mut self, _: &crate::key::ItemKey, _: Analyzer, _: usize, _: u64, _: u32) {}
    fn now_ms(&self) -> i64 {
        0
    }
}

fn stream(id: &str, f: Format) -> StreamFormat {
    StreamFormat { id: crate::engine::StreamId { song: crate::key::ItemKey::own(id), seq: id.as_bytes()[0] as u64, serial: id.as_bytes()[0] as u64 }, format: f }
}

/// Feeds `data` from `from_us`; total allocations after the first `warm` buffers.
fn feed(e: &mut TransitionEngine, d: &mut Sink, h: &mut App, data: &[u8], from_us: i64, warm: usize) -> u64 {
    allocating(e, d, h, data, FMT, from_us, warm).iter().map(|&(_, a)| a).sum()
}

/// (buffer index, allocations) of the buffers after the first `warm` that allocated.
fn allocating(e: &mut TransitionEngine, d: &mut Sink, h: &mut App, data: &[u8], input: Format, from_us: i64, warm: usize) -> Vec<(usize, u64)> {
    assert!(data.len() > CHUNK * warm, "no buffers after warm-up");
    let mut found = Vec::new();
    for (i, c) in data.chunks(CHUNK).enumerate() {
        let pts = from_us + input.us(i * CHUNK);
        let a = allocations(|| {
            assert_eq!(e.handle_buffer(d, h, c, pts), (true, c.len()), "buffer {i}");
            e.position_us(d, h, false);
        });
        if i >= warm && a > 0 {
            found.push((i, a));
        }
    }
    found
}

#[test]
fn pass_through() {
    // With a gain the buffer is scaled in a pooled copy.
    for (analyse, gain) in [(false, 1.0), (true, 1.0), (false, 0.5), (true, 0.5)] {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Sink { bytes: 0 }, App { plan: None, analyse });
        e.configure(&mut d, &mut h, stream("a", FMT));
        e.set_gain(gain);
        let song = tone(20.0, 440.0);
        assert_eq!(feed(&mut e, &mut d, &mut h, &song, 0, 8), 0, "analysing: {analyse}, at {gain}");
        assert_eq!(d.bytes, song.len(), "the whole song reached the output");
    }
}

#[test]
fn rate_conversion() {
    let (mut e, mut d, mut h) = (TransitionEngine::new(), Sink { bytes: 0 }, App { plan: None, analyse: false });
    e.configure(&mut d, &mut h, stream("a", FMT));
    feed(&mut e, &mut d, &mut h, &tone(0.5, 440.0), 0, 0);
    let input = Format { rate: 48_000, ..FMT };
    e.configure(&mut d, &mut h, stream("b", input));
    e.handle_discontinuity(&mut d, &mut h);
    let before = d.bytes;
    let song = tone_at(input.rate, 10.0, 300.0);
    let found = allocating(&mut e, &mut d, &mut h, &song, input, 1_000_000, 8);
    assert!(found.is_empty(), "allocating buffers {found:?}");
    let frames = (d.bytes - before) / FMT.frame_bytes();
    assert!(frames.abs_diff(441_000) < 160, "10 s at 44.1 kHz, less converter lookahead: {frames} frames");
}

/// A 6 s transition out of a minute's song at 4 s.
fn short_plan() -> TransitionPlan {
    let s = AutoMixSettings { max_transition_s: 6.0, ..Default::default() };
    let mut t = plan::plan(None, None, 60_000, 60_000, &s);
    (t.out_start_ms, t.tempo_ratio, t.keep_pitch) = (4_000, 1.0, true);
    t
}

/// "b" without its singer, where `t` has one wait.
fn unsung(t: &TransitionPlan, f: Format) -> Option<std::sync::Arc<crate::apart::Passage>> {
    t.held_back.filter(|h| h.part == crate::types::Part::Voice).map(|_| crate::apart::Passage::silent(Spans::of(t), f.rate, f.channels))
}

/// Song "a" held at gain `a` up to `t`, then "b" mixed in at gain `b`: the allocations while holding (after 16
/// buffers) and switching to "b", and the mixing buffers after the first `warm` that allocated.
fn hold_and_mix(t: &TransitionPlan, a: f32, b: f32, warm: usize) -> (u64, u64, Vec<(usize, u64)>) {
    let p = Plan { incoming_id: crate::key::ItemKey::own("b"), mixer: t.clone(), awaits_analysis: false, parted: None };
    let (mut e, mut d, mut h) = (TransitionEngine::new(), Sink { bytes: 0 }, App { plan: Some(p), analyse: false });
    e.configure(&mut d, &mut h, stream("a", FMT));
    e.set_gain(a);
    e.set_ending(Spans::ending(t).map(|s| crate::apart::Passage::silent(Some(s), RATE, 2)));
    feed(&mut e, &mut d, &mut h, &tone(4.0, 440.0), 0, 0);
    let held = feed(&mut e, &mut d, &mut h, &tone(6.0, 440.0), 4_000_000, 16);
    assert!(e.holding(), "the ending must be held during the allocation check");
    assert_eq!(d.bytes, FMT.bytes(4_000_000), "only the intro played before the mix");
    let passage = unsung(t, FMT);
    let switch = allocations(|| {
        e.set_unsung(passage);
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
    });
    assert!(!e.holding() && matches!(e.made(u64::from(b'a')), Some(Some(_))), "the held ending must be mixed");
    e.set_gain(b);
    (held, switch, allocating(&mut e, &mut d, &mut h, &tone(12.0, 330.0), FMT, 10_000_000, warm))
}

/// The engine sizes the effects when the plan arrives. Count through the first output block,
/// including when the drum separator needs several input blocks to get there.
#[test]
fn transition_effects_are_prepared_with_the_plan() {
    use crate::types::{Echo, Reverb, Window};
    let plain = short_plan();
    let echo = Some(Echo { delay_ms: 500, feedback: 0.5, wet_db: -6.0, send: None, band: None, duck: None });
    let reverb = Some(Reverb { send: Window { start_ms: 0, end_ms: 3_000 }, decay_s: 2.0, wet_db: -6.0, phrase_db: Some(-18.0), landing_db: Some(-16.0), freeze_ms: 0, fill_break: true, low_cut_hz: 200.0 });
    let effects = |part| TransitionPlan { echo, reverb, held_back: Some(crate::types::HeldBack { part, from_ms: 0, at_ms: 4_000, db: -24.0 }), ..plain.clone() };
    let at_start = |t: &TransitionPlan| {
        let (_, switch, mixed) = hold_and_mix(t, 1.0, 1.0, 0);
        switch + mixed.iter().filter(|&&(i, _)| i < 8).map(|&(_, a)| a).sum::<u64>()
    };
    for part in [crate::types::Part::Drums, crate::types::Part::Voice] {
        assert_eq!(at_start(&effects(part)), at_start(&plain), "{part:?}");
    }
}

/// A song jumped to while the output is at another rate has its next mix prepared with its first buffer, once the output
/// has its format: from then on nothing more is allocated, up to the bent mix's first blocks, than for the first song.
#[test]
fn a_bend_is_prepared_as_the_output_changes_rate() {
    let f48 = Format { rate: 48_000, ..FMT };
    for keep_pitch in [false, true] {
        let bend = Some(crate::types::Bend { start_ms: 500, end_ms: 4_000 });
        let mixer = TransitionPlan { keep_pitch, tempo_ratio: 1.03, bend, ..short_plan() };
        let run = |jumped: bool| {
            let (mut e, mut d) = (TransitionEngine::new(), Sink { bytes: 0 });
            let mut h = App { plan: None, analyse: false };
            e.follow_rate = true;
            if jumped {
                e.configure(&mut d, &mut h, stream("a", FMT));
                feed(&mut e, &mut d, &mut h, &tone(1.0, 440.0), 0, 0);
                e.flush(&mut h);
                d.bytes = 0;
            }
            h.plan = Some(Plan { incoming_id: crate::key::ItemKey::own("c"), mixer: mixer.clone(), awaits_analysis: false, parted: None });
            e.configure(&mut d, &mut h, stream("b", f48));
            e.replan(&mut h, 0, None);
            let before_mix = allocating(&mut e, &mut d, &mut h, &tone_at(48_000, 10.2, 440.0), f48, 0, 1).iter().map(|&(_, a)| a).sum::<u64>();
            assert!(e.holding(), "jumped {jumped}: {}", e.words());
            let switch = allocations(|| {
                e.configure(&mut d, &mut h, stream("c", f48));
                e.handle_discontinuity(&mut d, &mut h);
            });
            let mixed = allocating(&mut e, &mut d, &mut h, &tone_at(48_000, 1.0, 330.0), f48, 10_200_000, 0).iter().map(|&(_, a)| a).sum::<u64>();
            [before_mix, switch, mixed]
        };
        let (first, jumped) = (run(false), run(true));
        assert!(jumped.iter().zip(&first).all(|(j, f)| j <= f), "keep_pitch {keep_pitch}: {jumped:?} allocations before, at and in the mix, not {first:?}");
    }
}

/// A mix's buffers are there from a little before it until it is made, not for the rest of either song.
#[test]
fn a_mix_holds_its_memory_only_around_it() {
    use crate::types::{Echo, Reverb, Window};
    let f = Format { rate: 48_000, channels: 2, encoding: Encoding::Float };
    let mixer = TransitionPlan {
        out_start_ms: 100_000,
        tempo_ratio: 1.03,
        bend: Some(crate::types::Bend { start_ms: 500, end_ms: 4_000 }),
        echo: Some(Echo { delay_ms: 500, feedback: 0.5, wet_db: -6.0, send: None, band: None, duck: None }),
        reverb: Some(Reverb { send: Window { start_ms: 0, end_ms: 3_000 }, decay_s: 2.0, wet_db: -6.0, phrase_db: Some(-18.0), landing_db: Some(-16.0), freeze_ms: 0, fill_break: true, low_cut_hz: 200.0 }),
        held_back: Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 4_000, db: -24.0 }),
        ..short_plan()
    };
    let p = Plan { incoming_id: crate::key::ItemKey::own("b"), mixer, awaits_analysis: false, parted: None };
    let (mut e, mut d, mut h) = (TransitionEngine::new(), Sink { bytes: 0 }, App { plan: Some(p), analyse: false });
    let before = live_bytes();
    let block = [0; CHUNK];
    let mut play = |e: &mut TransitionEngine, from_ms: i64, to_ms: i64| {
        for at in (from_ms * 1000..to_ms * 1000).step_by(f.us(CHUNK) as usize) {
            e.handle_buffer(&mut d, &mut h, &block, at);
        }
        live_bytes() - before
    };
    e.configure(&mut Sink { bytes: 0 }, &mut App { plan: None, analyse: false }, stream("a", f));
    let alone = play(&mut e, 0, 1_000);
    let near = play(&mut e, 91_000, 100_000);
    play(&mut e, 100_000, 107_000);
    assert!(e.holding(), "{}", e.words());
    let (mut quiet, mut app) = (Sink { bytes: 0 }, App { plan: None, analyse: false });
    e.configure(&mut quiet, &mut app, stream("b", f));
    e.handle_discontinuity(&mut quiet, &mut app);
    e.set_output_stream_offset_us(107_000_000);
    let after = play(&mut e, 107_000, 127_000);
    println!("a mix's memory: {} KB before it is near, {} KB near it, {} KB after it", alone / 1024, near / 1024, after / 1024);
    assert!(near > 2_000_000 && alone < 200_000 && after < 400_000, "{alone} bytes alone, {near} near the mix, {after} after it");
}

/// A song of `left` more bytes of a tone, on a deck.
struct Playing {
    block: Vec<u8>,
    at: usize,
    left: usize,
    from_us: i64,
}

impl crate::engine::Outgoing for Playing {
    fn read(&mut self) -> Option<(&[u8], i64)> {
        let n = self.left.min(self.block.len());
        let us = self.from_us + FMT.us(self.at);
        (self.at, self.left) = (self.at + n, self.left - n);
        (n > 0).then_some((&self.block[..n], us))
    }
}

/// Both songs of a mix read side by side: nothing more is allocated than for an ending held whole, and only a little of
/// it is held.
#[test]
fn a_mix_on_decks_allocates_nothing_and_holds_little() {
    let bent = TransitionPlan { tempo_ratio: 1.03, bend: Some(crate::types::Bend { start_ms: 500, end_ms: 4_000 }), ..short_plan() };
    let looped = TransitionPlan { out_loop: Some(crate::types::OutLoop { at_ms: 1_000, ms: 1_000, rounds: Some(2) }), ..short_plan() };
    // A mix of half a minute has the most to hold.
    let long = TransitionPlan { out_start_ms: 4_000, duration_ms: 30_000, out_fade_end_ms: 30_000, in_fade_end_ms: 30_000, ..short_plan() };
    for (name, t, gain) in [("plain", short_plan(), 1.0), ("at a gain", short_plan(), 0.5), ("bent", bent, 1.0), ("looped", looped, 1.0), ("long", long, 1.0)] {
        let secs = t.duration_ms as usize / 1000;
        let [on_deck, whole] = [true, false].map(|decks| {
            let (song, incoming) = (tone(4.0, 440.0), tone(secs as f64 + 4.0, 330.0));
            let before = live_bytes();
            let p = Plan { incoming_id: crate::key::ItemKey::own("b"), mixer: t.clone(), awaits_analysis: false, parted: None };
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Sink { bytes: 0 }, App { plan: Some(p), analyse: false });
            e.configure(&mut d, &mut h, stream("a", FMT));
            e.set_gain(gain);
            e.set_decks(decks);
            feed(&mut e, &mut d, &mut h, &song, 0, 0);
            e.handle_buffer(&mut d, &mut h, &song[..CHUNK], 4_000_000);
            assert_eq!(e.wants_deck(), decks, "{name}: {}", e.words());
            let (at_us, end_us) = (4_000_000 + FMT.us(CHUNK), (4 + secs as i64) * 1_000_000);
            let mut rest = Playing { block: song[..CHUNK].to_vec(), at: 0, left: FMT.bytes(end_us - at_us), from_us: at_us };
            if decks {
                assert!(e.fits_deck(at_us, end_us, FMT), "{name}");
                e.set_deck(Box::new(rest), at_us, end_us);
            } else {
                while let Some((b, us)) = crate::engine::Outgoing::read(&mut rest) {
                    e.handle_buffer(&mut d, &mut h, b, us);
                }
            }
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            e.set_gain(gain);
            let (mut found, mut held) = (Vec::new(), 0);
            for (i, c) in incoming.chunks(CHUNK).enumerate() {
                let n = allocations(|| { e.handle_buffer(&mut d, &mut h, c, 4_000_000 + FMT.us(i * CHUNK)); });
                if n > 0 {
                    found.push((i, n));
                }
                held = held.max(live_bytes() - before);
            }
            println!("{name}, decks {decks}: {} KB more in the mix, allocating buffers {found:?}", held / 1024);
            (found, held)
        });
        assert_eq!(on_deck.0, whole.0, "{name}: allocating buffers");
        // A stretcher alone has near 2 MB of tables.
        assert!((name == "bent" || on_deck.1 < 1 << 20) && on_deck.1 < whole.1, "{name}: {} bytes more in a mix, {} with its ending held", on_deck.1, whole.1);
    }
}

#[test]
fn releasing_a_high_rate_hold_uses_prepared_buffers() {
    // Input blocks until the drums have been read far enough ahead; the singer is out of the song before it comes.
    for (part, reads) in [(crate::types::Part::Drums, 16), (crate::types::Part::Voice, 0)] {
        release_a_high_rate_hold(part, reads);
    }
}

fn release_a_high_rate_hold(part: crate::types::Part, reads: usize) {
    let f = Format { rate: 192_000, channels: 2, encoding: Encoding::Float };
    let mixer = TransitionPlan {
        kind: crate::types::TransitionKind::FilterRide,
        held_back: Some(crate::types::HeldBack { part, from_ms: 0, at_ms: 350, db: -24.0 }),
        ..short_plan()
    };
    let p = Plan { incoming_id: crate::key::ItemKey::own("b"), mixer, awaits_analysis: false, parted: None };
    let (mut e, mut d, mut h) = (TransitionEngine::new(), Sink { bytes: 0 }, App { plan: Some(p), analyse: false });
    e.configure(&mut d, &mut h, stream("a", f));
    let block = [0; CHUNK];
    for i in 0..f.bytes(6_000_000).div_ceil(CHUNK) {
        e.handle_buffer(&mut d, &mut h, &block, 4_000_000 + f.us(i * CHUNK));
    }
    assert!(e.holding(), "{}", e.words());
    let before = d.bytes;
    e.configure(&mut d, &mut h, stream("b", f));
    e.set_unsung(unsung(&h.plan.as_ref().unwrap().mixer, f));
    e.handle_discontinuity(&mut d, &mut h);
    e.set_gain(0.75);
    for i in 0..f.bytes(4_000_000).div_ceil(CHUNK) {
        let n = allocations(|| { e.handle_buffer(&mut d, &mut h, &block, 10_000_000 + f.us(i * CHUNK)); });
        if i + 1 == reads {
            assert_eq!(d.bytes, before, "{part:?} didn't read ahead");
        }
        if i >= reads {
            assert_eq!(n, 0, "{part:?}: input block {i}");
        }
    }
    assert!(d.bytes >= before + f.bytes(590_000));
}

#[test]
fn holding_and_mixing() {
    // Equal gains, and each song at its own gain.
    let mut late = short_plan();
    late.fader_ride = Some(crate::types::FaderRide {
        outgoing: false,
        approach: Some(crate::types::Window { start_ms: 5000, end_ms: 5500 }),
        window: crate::types::Window { start_ms: 5900, end_ms: 7500 },
        db: -6.0,
    });
    late.reverb = Some(crate::types::Reverb {
        send: crate::types::Window { start_ms: 0, end_ms: 4500 }, decay_s: 6.0, wet_db: 0.0, low_cut_hz: 180.0,
        freeze_ms: 0, fill_break: true, phrase_db: Some(-20.0), landing_db: Some(-20.0),
    });
    late.room_tail_ms = 1800;
    late.kind = crate::types::TransitionKind::MixRampFade;
    let held = |part| TransitionPlan {
        kind: crate::types::TransitionKind::FilterRide,
        held_back: Some(crate::types::HeldBack { part, from_ms: 0, at_ms: 4_000, db: -24.0 }),
        ..short_plan()
    };
    let (drums, singer) = (held(crate::types::Part::Drums), held(crate::types::Part::Voice));
    let parted = TransitionPlan { out_unsung_from_ms: Some(5_000), ..singer.clone() };
    for (t, a, b) in [(parted.clone(), 1.0, 1.0), (parted, 0.5, 0.8), (short_plan(), 1.0, 1.0), (short_plan(), 0.5, 0.8), (late, 0.5, 0.8), (drums, 0.5, 0.8), (singer, 0.5, 0.8)] {
        let (held, _, mixed) = hold_and_mix(&t, a, b, 16);
        assert_eq!(held, 0, "holding");
        // The buffer the mix ends in may allocate a few times, once per transition.
        let end = (t.duration_ms as usize * RATE as usize / 1000 * FMT.frame_bytes()) / CHUNK;
        assert!(mixed.iter().all(|&(i, a)| i.abs_diff(end) <= 1 && a <= 8), "allocating buffers {mixed:?}, the mix ends in {end}");
    }
}

#[test]
fn repeated_pickup_uses_only_the_prepared_loop_and_blocks() {
    let mut m = short_plan();
    m.kind = crate::types::TransitionKind::BeatMatched;
    m.in_loop = Some(crate::types::InLoop { ms: 1_800, repeats: 2 });
    let plain = hold_and_mix(&m, 1.0, 1.0, 0);
    m.loop_pickup = Some(crate::types::LoopPickup { cue_ms: m.in_start_ms, slice_ms: 1_800, tempo_ratio: 1.0 });
    let protected = hold_and_mix(&m, 1.0, 1.0, 0);
    assert_eq!(protected, plain);
    let end = FMT.bytes(2_400_000) / CHUNK;
    assert!(protected.2.iter().all(|&(i, _)| i.abs_diff(end) <= 1), "{protected:?}");

    // A short read also goes through the pool, including the first
    // partial pass that must be returned before the reader wakes.
    let p = Plan { incoming_id: crate::key::ItemKey::own("b"), mixer: m, awaits_analysis: false, parted: None };
    let (mut e, mut d, mut h) = (TransitionEngine::new(), Sink { bytes: 0 }, App { plan: Some(p), analyse: false });
    e.configure(&mut d, &mut h, stream("a", FMT));
    feed(&mut e, &mut d, &mut h, &tone(10.0, 440.0), 0, 0);
    e.configure(&mut d, &mut h, stream("b", FMT));
    e.handle_discontinuity(&mut d, &mut h);
    feed(&mut e, &mut d, &mut h, &tone(1.81, 330.0), 10_000_000, 0);
    assert!(e.pickup_pending());
    assert_eq!(allocations(|| assert!(e.finish_pickup(&mut d, &mut h, crate::played::PickupFallback::ReaderPending))), 0);
    // The usual peak guard holds the final partial decoder buffer.
    assert_eq!(d.bytes, FMT.bytes(4_000_000) + FMT.bytes(1_800_000) / CHUNK * CHUNK);
}

/// Every transition effect at once: once the plan is prepared, configuring and mixing it allocate nothing.
#[test]
fn transition_effects() {
    use crate::automix::mixer::Mixer;
    use crate::types::{Band, BassSwap, Duck, Echo, FaderRide, MidDip, Reverb, Sweep, Window};
    let mut t = plan::plan(None, None, 60_000, 60_000, &AutoMixSettings::default());
    let w = |start_ms, end_ms| Window { start_ms, end_ms };
    t.duration_ms = 8_000;
    (t.out_fade_start_ms, t.out_fade_end_ms, t.in_fade_start_ms, t.in_fade_end_ms) = (0, 8_000, 0, 8_000);
    t.fader_ride = Some(FaderRide { approach: Some(w(100, 400)), outgoing: false, window: w(500, 2_500), db: -6.0 });
    t.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 500, cut_hz: 200.0 });
    t.low_pass = Some(Sweep { start_ms: 0, end_ms: 6_000, from_hz: 7_000.0, to_hz: 300.0 });
    t.in_high_pass = Some(Sweep { start_ms: 0, end_ms: 4_000, from_hz: 1_200.0, to_hz: 20.0 });
    t.in_low_pass = Some(Sweep { start_ms: 1_000, end_ms: 3_000, from_hz: 300.0, to_hz: 18_000.0 });
    t.mid_dip = Some(MidDip { window: w(1_000, 7_000), db: -6.0, hz: 1_000.0, outgoing: true, incoming: true });
    let hand = |start_ms, end_ms| Some(crate::types::BandMove { window: w(start_ms, end_ms), db: -48.0 });
    t.out_eq = Some(crate::types::DeckEq { low: hand(5_000, 5_500), mid: hand(3_000, 5_000), high: hand(1_000, 3_000) });
    t.in_eq = t.out_eq;
    t.noise = Some(crate::types::NoiseSweep { window: w(2_000, 6_000), from_hz: 300.0, to_hz: 9_000.0, db: -14.0 });
    let duck = Some(Duck { at_ms: 6_000, len_ms: 500, db: -12.0 });
    t.echo = Some(Echo { delay_ms: 500, feedback: 0.5, wet_db: -6.0, send: Some(w(2_000, 5_000)), band: Some(Band { low_hz: 250.0, high_hz: 3_500.0 }), duck });
    t.reverb = Some(Reverb { send: w(3_000, 6_000), decay_s: 2.0, wet_db: -6.0, phrase_db: Some(-18.0), landing_db: Some(-18.0), freeze_ms: 0, fill_break: true, low_cut_hz: 250.0 });
    t.room_tail_ms = 1000;
    t.brake = Some(crate::types::Brake { start_ms: 6_000, len_ms: 1_500 });
    t.roll = Some(crate::types::Roll { start_ms: 1_000, end_ms: 5_000, beat_ms: 500.0, incoming: false, solo_finish: true });
    t.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 5_000, db: -24.0 });
    let mut m = Mixer::new(RATE, 2);
    m.prepare(&t);
    let (inc, mut out) = (tone(8.0, 330.0), tone(8.0, 440.0));
    let n = allocations(|| {
        m.configure(&t);
        for (i, o) in out.chunks_mut(CHUNK).enumerate() {
            m.process_bytes(o, &inc[i * CHUNK..], Encoding::Pcm16);
        }
        let mut release = m.release(FMT).unwrap();
        assert!(!release.apply(&mut out, FMT, Some(&mut m)));
        let room = t.reverb.as_mut().unwrap();
        room.fill_break = false;
        room.freeze_ms = 1_000;
        m.configure(&t);
        for (i, o) in out.chunks_mut(CHUNK).enumerate() {
            m.process_bytes(o, &inc[i * CHUNK..], Encoding::Pcm16);
        }
    });
    assert!(m.done());
    assert_eq!(n, 0);
}

#[test]
fn parametric_equalizer() {
    let mut eq = Equalizer::new(RATE, 2);
    let bands = [Band { kind: crate::types::EqKind::Peaking, freq: 1000.0, gain_db: 4.0, q: 1.0, channel: 0 }, Band { kind: crate::types::EqKind::LowShelf, freq: 90.0, gain_db: 3.0, q: 0.7, channel: 0 }];
    eq.configure(&bands, -3.0, -6.0);
    eq.configure_output(0.1, false, -1.0, 120.0, 5.0);
    let x: Vec<i16> = tone(2.0, 440.0).as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c)).collect();
    let mut y = vec![0i16; CHUNK / 2];
    assert_eq!(steady(&x, CHUNK / 2, |c| eq.process_i16(c, &mut y[..c.len()])), 0);
}

#[test]
fn graphic_equalizer_and_effects() {
    let mut eq = Equalizer::new(RATE, 2);
    eq.configure_graphic(&[3.0, 5.0, 2.0, 0.0, -2.0, -4.0, 0.0, 2.0, 4.0, 6.0, 3.0, 1.0, 0.0, -1.0, 2.0], -6.0, 3.0);
    let fx = crate::dsp::Effects { compressor: Some(crate::compressor::CompressorPreset::Car.settings()), virtualizer: 0.7, boost_db: 4.0 };
    eq.configure_effects(&fx);
    eq.configure_output(0.0, true, -1.0, 120.0, 5.0);
    let x: Vec<i16> = tone(4.0, 440.0).as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c)).collect();
    let mut y = vec![0i16; CHUNK / 2];
    assert_eq!(steady(&x, CHUNK / 2, |c| eq.process_i16(c, &mut y[..c.len()])), 0, "16-bit, dithered");
    let xf: Vec<f32> = x.iter().map(|v| *v as f32 / 32768.0).collect();
    let mut yf = vec![0f32; CHUNK / 2];
    assert_eq!(steady(&xf, CHUNK / 2, |c| eq.process_f32(c, &mut yf[..c.len()])), 0, "float");
}

/// The whole chain to the output's rate, in every depth: through each of its stages, a pause included.
#[test]
fn a_running_chain() {
    use crate::pcm::{Depth, Output};
    use crate::sink::{ChainSettings, Sound};
    let x = tone(12.0, 440.0);
    // Half a second of silence every two.
    let x: Vec<u8> = x.iter().enumerate().map(|(i, &b)| if i / (RATE as usize * 2) % 4 == 3 { 0 } else { b }).collect();
    let bands = vec![Band { kind: crate::types::EqKind::Peaking, freq: 1000.0, gain_db: 4.0, q: 1.0, channel: 0 }];
    let effects = crate::dsp::Effects { compressor: Some(crate::compressor::CompressorPreset::Car.settings()), virtualizer: 0.7, boost_db: 4.0 };
    let all = ChainSettings { sound: Sound { bands, effects, limiter: true, ..Sound::default() }, speed: 1.25, pitch: 1.1, skip_silence: true, ..ChainSettings::default() };
    for (name, s) in [("plain", ChainSettings::default()), ("sound", ChainSettings { speed: 1.0, pitch: 1.0, skip_silence: false, ..all.clone() }), ("all", all)] {
        for (rate, depth) in [(48_000, Depth::Bits16), (48_000, Depth::Bits24), (48_000, Depth::Float), (RATE, Depth::Bits24)] {
            let song = crate::stage::no_facts();
            let mut chain = crate::render::Chain::new(FMT, Output { rate, channels: 2, depth }, &s, &song, &mut Default::default()).unwrap();
            let mut out = Vec::with_capacity(1 << 20);
            // The buffers have grown once a few pauses have been and gone.
            let n: u64 = x.chunks(CHUNK).enumerate().map(|(i, c)| {
                out.clear();
                allocations(|| chain.run(c, 0.8, &song, &mut out)) * (i * CHUNK / 4 > 6 * RATE as usize) as u64
            }).sum();
            assert_eq!(n, 0, "{name} to {rate} Hz, {depth:?}");
        }
    }
}

#[test]
fn speed_and_silence_skipping() {
    let x = tone(20.0, 440.0);
    let mut out = Vec::with_capacity(1 << 17);
    let mut sp = SpeedPitch::new(RATE, 2);
    sp.set(1.25, 1.1);
    sp.flush();
    let float = |x: &[u8]| -> Vec<u8> { x.as_chunks::<2>().0.iter().flat_map(|c| (i16::from_le_bytes(*c) as f32 / 32768.0).to_le_bytes()).collect() };
    let mut run = |f: &mut dyn FnMut(&[u8], &mut Vec<u8>), data: &[u8], chunk: usize| {
        steady(data, chunk, |c| {
            f(c, &mut out);
            out.clear();
        })
    };
    assert_eq!(run(&mut |c, o| sp.process(c, o), &float(&x), CHUNK * 2), 0, "speed and pitch");
    let quiet: Vec<u8> = x.iter().enumerate().map(|(i, &b)| if (i / 40_000) % 3 == 0 { 0 } else { b }).collect();
    let mut si = SilenceSkipper::new(RATE, 2, false);
    assert_eq!(run(&mut |c, o| si.process(c, o), &quiet, CHUNK), 0, "silence skipping");
    let mut si = SilenceSkipper::new(RATE, 2, true);
    assert_eq!(run(&mut |c, o| si.process(c, o), &float(&quiet), CHUNK * 2), 0, "float silence skipping");
}

#[test]
fn analysis() {
    let x: Vec<f32> = tone(30.0, 440.0).as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c) as f32 / 32768.0).collect();
    // Mono-alike and panned (the side feeds the vocal curve).
    let panned: Vec<f32> = x.iter().enumerate().map(|(i, v)| if i % 2 == 0 { *v } else { *v * 0.5 }).collect();
    for x in [&x, &panned] {
        let mut a = Analyzer::new(RATE, 30_000);
        assert_eq!(steady(x, CHUNK / 2, |c| a.feed_interleaved(c, 2, |v| v)), 0);
    }
}

#[test]
fn heard_tracker() {
    let mut t = HeardTracker::new();
    let find = |s: crate::heard::StreamAt| Some(if s == crate::heard::StreamAt::Serial(1) { (0, 200_000) } else { (1, 180_000) });
    let h = Heard { id: Some(1), us: 190_000_000, at_ms: 0, until_us: 194_000_000, mixing: false, next_from_us: 5_000_000, next_rate: 1.0, from: Some(1), audible_us: 194_000_000 };
    t.at(&h, PlayerNow { now_ms: 0, playing: true, on: Some(2), position_ms: 0 }, &find);
    // 8 s of frames across the takeover (4 s in).
    let n = allocations(|| {
        for ms in (16..8_000).step_by(16) {
            t.at(&h, PlayerNow { now_ms: ms, playing: true, on: Some(2), position_ms: ms }, &find);
        }
    });
    assert_eq!(n, 0);
}

/// Asked every frame / every 16 ms.
#[test]
fn playhead_and_fade_tick() {
    use crate::heard::{Playhead, Seen};
    let mut t = HeardTracker::new();
    t.set_queue([(crate::key::ItemKey::own("a"), 200_000), (crate::key::ItemKey::own("b"), 180_000)]);
    let mut p = Playhead::new();
    let mut sum = 0i64;
    let mut vol = 0f32;
    let n = allocations(|| {
        for ms in (16..8_000).step_by(16) {
            let index = if ms > 4_000 { Some(1) } else { Some(0) };
            sum += p.show(&t, Seen { index, ms, changed: false }, Some(0), ms);
            sum += p.run_on(ms, true);
            vol += crate::transport::fade_step(1.0, 0.0, 16, ms, 600).0;
        }
    });
    assert_eq!(n, 0);
    assert!(sum > 0 && vol > 0.0);
}

#[test]
fn decoding_does_not_allocate() {
    use crate::decode::{Codec, Decoder};
    let file = |name: &str| std::fs::read(format!("{}/testdata/{name}", std::env::var("CARGO_MANIFEST_DIR").unwrap())).unwrap();
    let (setup, opus) = crate::sim::ogg_opus(&file("tone440.opus"));
    let cases = [
        (Decoder::new(Codec::Mp3, 44_100, 2, None, true).unwrap(), crate::sim::mp3_frames(&file("tone440.mp3")).into_iter().map(<[u8]>::to_vec).collect()),
        (Decoder::new(Codec::Opus, 48_000, 2, Some(&setup), false).unwrap(), opus),
    ];
    for (mut d, packets) in cases {
        for p in &packets[..4] {
            d.decode_lent(p).unwrap();
        }
        let n = allocations(|| {
            for p in &packets[4..] {
                d.decode_lent(p).unwrap();
            }
        });
        assert_eq!(n, 0, "{:?}", d.codec());
    }
}
