//! A beat-matched AutoMix plays the incoming song 4 % fast and ramps it back after. Whatever happens
//! meanwhile (seek, skip, pause), the song must end up at its own pitch, measured from a tone. The
//! songs are 44.1 and 48 kHz, so the incoming one is resampled.

use nori_player::key::ItemKey;
use crate::common;

use std::time::Duration;

use common::card::{Card, Pull};
use common::planned::{Planned, WavFiles};
use common::{Stepper, Virtual};
use nori_engine::{Config, Engine, SharedQueue};
use nori_player::automix::plan;
use nori_player::engine::Plan;
use nori_player::sim;
use nori_player::types::AutoMixSettings;

const HZ: f64 = 1000.0;

/// `secs` of a sine at [`HZ`] as a WAV file at `rate`.
fn wav(rate: u32, secs: f64) -> Vec<u8> {
    common::wav(rate, &common::sine(rate, HZ, secs, 8000.0))
}

/// `a` at 44.1 kHz (it opens the output), `b` and `c` at 48 kHz.
fn songs() -> WavFiles {
    WavFiles::new("tempo", [("a", 44_100, 15.0), ("b", 48_000, 30.0), ("c", 48_000, 30.0)].map(|(id, rate, secs)| (id, wav(rate, secs), secs)))
}

/// A 3 s mix out of `a` at 8 s into `b` played 4 % fast (pitch not kept), ramped back over a second.
fn beat_matched() -> Plan {
    let s = AutoMixSettings { max_transition_s: 3.0, ..Default::default() };
    let mut t = plan::plan(None, None, 15_000, 30_000, &s);
    (t.out_start_ms, t.in_start_ms, t.tempo_ratio, t.keep_pitch, t.tempo_ramp_ms) = (8_000, 0, 1.04, false, 1_000);
    Plan { incoming_id: ItemKey::own("b"), mixer: t, awaits_analysis: false, parted: None }
}

struct Rig {
    engine: common::Running,
    time: Stepper<Pull>,
    card: Card,
}

impl Rig {
    /// Plays `a`, `b`, `c` until the mix out of `a` is heard.
    fn in_the_mix() -> Rig {
        let queue = SharedQueue::default();
        queue.0.lock().set(vec![ItemKey::own("a"), ItemKey::own("b"), ItemKey::own("c")], Some(0), false, 0);
        let card = Card::new();
        let clock = Virtual::default();
        let mut app = sim::App::new();
        app.prefs = sim::prefs_off();
        let engine = common::Running(Engine::start_on(songs(), Planned(app, beat_matched), queue, Box::new(card.clone()), None, Config::default(), clock.clone(), |_| {}));
        engine.queue_changed();
        engine.play_at(0, 0);
        let rig = Rig { engine, time: Stepper::new(clock, card.pull.clone()), card };
        assert!(rig.until(30, |r| r.engine.status().mixing), "the mix is heard");
        rig
    }

    fn until(&self, secs: u64, mut done: impl FnMut(&Rig) -> bool) -> bool {
        self.time.until(Duration::from_secs(secs), || done(self))
    }

    fn run(&self, ms: u64) {
        self.time.run(Duration::from_millis(ms));
    }

    fn assert_own_pitch(&self, what: &str) {
        let hz = self.card.last_second_hz();
        assert!((hz - HZ).abs() < 3.0, "{what}: the song plays at {hz} Hz, not {HZ} (x{:.4})", hz / HZ);
    }
}

#[test]
fn mix_plays_incoming_at_mix_tempo() {
    let rig = Rig::in_the_mix();
    rig.run(1_800);
    assert!(rig.engine.status().mixing);
    let hz = rig.card.last_second_hz();
    assert!(hz > HZ * 1.01, "the tempo is matched: {hz} Hz");
}

#[test]
fn tempo_restored() {
    let rig = Rig::in_the_mix();
    rig.run(8_000);
    assert!(!rig.engine.status().mixing);
    rig.assert_own_pitch("after the mix and the ramp");

    // Seek in mix restores tempo.
    let rig = Rig::in_the_mix();
    rig.run(1_000);
    rig.engine.seek(25_000);
    rig.run(3_000);
    rig.assert_own_pitch("after a seek in the mix");

    // Seek in tempo ramp restores tempo.
    let rig = Rig::in_the_mix();
    assert!(rig.until(30, |r| !r.engine.status().mixing), "the mix ends");
    // Inside the second-long ramp.
    rig.run(300);
    rig.engine.seek(20_000);
    rig.run(3_000);
    rig.assert_own_pitch("after a seek in the ramp");
    rig.engine.seek(27_000);
    rig.run(2_000);
    rig.assert_own_pitch("after a second seek, near the end");

    // Skip in mix restores tempo.
    let rig = Rig::in_the_mix();
    rig.run(1_000);
    rig.engine.next();
    rig.run(3_000);
    rig.assert_own_pitch("the song skipped to");
    rig.engine.previous();
    rig.run(3_000);
    rig.assert_own_pitch("the song skipped back to");

    // Pause in mix keeps tempo.
    let rig = Rig::in_the_mix();
    rig.run(1_000);
    rig.engine.pause();
    rig.run(3_000);
    rig.engine.play();
    rig.run(8_000);
    rig.assert_own_pitch("after a pause in the mix");
}

