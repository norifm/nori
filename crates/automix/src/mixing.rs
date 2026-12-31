//! The AutoMix seams plugins fill ([`Mixing`]): whether two songs mix at all, the plan of a
//! transition, and an analysis refined. Each gets nori's answer and may give its own; nori checks
//! what it gives here and keeps its own answer when it doesn't hold.

use nori_model::ItemKey;
use nori_player::types::{BassSwap, Duck, Sweep, TrackAnalysis, TransitionKind, TransitionPlan, Window};

/// The kinds of transition a plugin may plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proposed {
    Gapless,
    Crossfade,
    BeatMatched,
    EchoOut,
    /// A short fade at the planned point.
    Cut,
}

/// A transition a plugin plans, as the plugin API has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Proposal {
    pub kind: Proposed,
    pub out_start_ms: i64,
    pub duration_ms: i64,
    pub in_start_ms: i64,
    pub tempo_ratio: f64,
    pub bass_swap: bool,
    /// A low-pass sweep over the outgoing song.
    pub filter: bool,
}

/// A plugin's view of a song's analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct Refined {
    pub bpm: f64,
    pub bpm_confidence: f32,
    /// Camelot code, 0 unknown.
    pub key: i32,
    pub intro_end_ms: i64,
    pub outro_start_ms: i64,
    /// Beat times, ms.
    pub beats: Vec<i64>,
    pub lufs: f32,
}

/// Where plugins answer for AutoMix. None everywhere keeps nori's answers.
pub trait Mixing: Send + Sync {
    /// Whether a plugin can change which songs mix.
    fn decides_mixes(&self) -> bool { true }
    /// Whether a plugin can refine a song's measured loudness.
    fn refines_analysis(&self) -> bool { true }
    /// Whether songs `outgoing` and `incoming` mix at all; nori's answer is `nori` (its same-album rule).
    fn mixes(&self, outgoing: &ItemKey, incoming: &ItemKey, nori: bool) -> Option<bool>;
    /// The transition out of `outgoing` into `incoming`, given their analyses and nori's plan.
    fn plan(&self, outgoing: &ItemKey, incoming: &ItemKey, out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, nori: &TransitionPlan) -> Option<Proposal>;
    /// Song `song`'s analysis as a plugin refines it.
    fn refine(&self, song: &ItemKey, analysis: &TrackAnalysis) -> Option<Refined>;
}

/// The fade a cut takes, ms.
pub const CUT_MS: i64 = 30;
/// The shortest and longest overlap a plugin may plan, ms.
const MIN_MS: i64 = 20;
const MAX_MS: i64 = 60_000;

/// What a planned transition kind is to a plugin.
pub fn proposed_kind(kind: TransitionKind) -> Proposed {
    match kind {
        TransitionKind::Gapless => Proposed::Gapless,
        TransitionKind::EqualPowerFade
        | TransitionKind::MixRampFade
        | TransitionKind::FilterRide
        | TransitionKind::FilterOut
        | TransitionKind::Brake
        | TransitionKind::ReverbWash
        | TransitionKind::BeatlessBlend => Proposed::Crossfade,
        TransitionKind::BeatMatched | TransitionKind::LoopRamp => Proposed::BeatMatched,
        TransitionKind::EchoOut => Proposed::EchoOut,
        TransitionKind::Cut => Proposed::Cut,
    }
}

/// `p` as a plan nori can play, out of a song of `out_ms` into one of `in_ms`, its tempo at most
/// `max_tempo_pct` off; nori's plan `nori` lends what the plugin API doesn't say (fades, gains, the
/// echo). None when it doesn't hold: a position outside a song, a length out of bounds, a tempo
/// change too large or where nothing is beat-matched, an echo nori didn't plan.
pub fn adopt(nori: &TransitionPlan, p: Proposal, out_ms: i64, in_ms: i64, max_tempo_pct: f32) -> Option<TransitionPlan> {
    let mut t = nori.clone();
    t.reason = "planned by a plugin".into();
    // A loop, a bend, a duck or beat-by-beat rates nori placed for its own plan don't fit another: the bend's tempo
    // change goes after it.
    t.unbend();
    // The original cues determined where a pitch shift could end before
    // the first word and which part of the ending was safe to slow down.
    t.in_key = None;
    t.out_glide = None;
    t.brake = None;
    t.out_tail = None;
    t.takeover_ms = None;
    t.out_unsung_from_ms = None;
    t.fader_ride = None;
    t.room_tail_ms = 0;
    t.opening = None;
    t.loop_pickup = None;
    (t.out_loop, t.in_loop, t.vocal_duck, t.highs_in, t.held_back) = (None, None, None, None, None);
    t.in_rates.clear();
    t.out_rates.clear();
    if p.kind == Proposed::Gapless {
        t.kind = TransitionKind::Gapless;
        t.in_delay_ms = 0;
        (t.out_start_ms, t.in_start_ms, t.duration_ms, t.tempo_ratio, t.tempo_ramp_beats, t.tempo_ramp_ms) = (out_ms.max(0), 0, 0, 1.0, 0, 0);
        (t.out_fade_start_ms, t.out_fade_end_ms, t.in_fade_start_ms, t.in_fade_end_ms) = (0, 0, 0, 0);
        (t.bass_swap, t.low_pass, t.high_pass, t.echo) = (None, None, None, None);
        (t.in_low_pass, t.in_high_pass, t.mid_dip, t.reverb) = (None, None, None, None);
        (t.out_eq, t.in_eq, t.noise) = (None, None, None);
        return Some(t);
    }
    let d = if p.kind == Proposed::Cut { CUT_MS } else { p.duration_ms };
    let tempo = if p.tempo_ratio.is_finite() { p.tempo_ratio } else { return None };
    let tempo_off = (tempo - 1.0).abs() * 100.0;
    let holds = (MIN_MS..=MAX_MS).contains(&d)
        && p.out_start_ms >= 0
        && p.out_start_ms.checked_add(d).is_some_and(|end| end <= out_ms)
        && p.in_start_ms >= 0
        && p.in_start_ms as f64 + d as f64 * tempo <= in_ms as f64
        && tempo > 0.0
        && tempo_off <= max_tempo_pct.max(0.0) as f64 + 1e-9
        && (tempo == 1.0 || p.kind == Proposed::BeatMatched)
        && (p.kind != Proposed::EchoOut || nori.echo.is_some());
    if !holds {
        return None;
    }
    t.kind = match p.kind {
        Proposed::BeatMatched => TransitionKind::BeatMatched,
        Proposed::EchoOut => TransitionKind::EchoOut,
        Proposed::Cut => TransitionKind::Cut,
        _ => TransitionKind::EqualPowerFade,
    };
    // nori's relative points, stretched to the plugin's length.
    if nori.duration_ms > 0 {
        t.squeeze(d);
    } else {
        t.duration_ms = d;
        (t.out_fade_start_ms, t.out_fade_end_ms, t.in_fade_start_ms, t.in_fade_end_ms) = (0, d, 0, d);
    }
    (t.out_start_ms, t.in_start_ms, t.tempo_ratio) = (p.out_start_ms, p.in_start_ms, tempo);
    if tempo == 1.0 {
        (t.tempo_ramp_beats, t.tempo_ramp_ms) = (0, 0);
    }
    t.bass_swap = p.bass_swap.then(|| match t.bass_swap {
        Some(b) => BassSwap { len_ms: b.len_ms.max(1), ..b },
        None => BassSwap { at_ms: d * 3 / 8, len_ms: (d / 4).max(1), cut_hz: 200.0 },
    });
    t.low_pass = p.filter.then(|| t.low_pass.unwrap_or(Sweep { start_ms: 0, end_ms: d, from_hz: 20_000.0, to_hz: 300.0 }));
    if t.kind != TransitionKind::EchoOut {
        t.echo = None;
    } else if nori.echo.is_some_and(|e| e.send.is_some()) && shares_exit(nori, &t) && !place_echo(nori, &mut t) {
        t.echo = None;
        t.kind = TransitionKind::EqualPowerFade;
        t.reason += ", without the echo: its sound is not at the exit";
    }
    Some(t)
}

/// Whether `t` mixes out of any of the music nori's plan does. A plugin that mixes elsewhere in the song has picked its own
/// exit, and nori's echo is only laid out over it.
fn shares_exit(nori: &TransitionPlan, t: &TransitionPlan) -> bool {
    t.out_start_ms < nori.out_start_ms + nori.duration_ms && nori.out_start_ms < t.out_start_ms + t.duration_ms
}

/// Puts nori's echo into `t`, whose length, cues and faders are the plugin's and whose decks play at their own speed. Its
/// send picks a sound of the outgoing song and its duck a place in the incoming one, so each goes with its song and not with
/// the length. The outgoing song falls from where nori had it fall, to be sent as loud, and is gone when the plugin's
/// length says.
///
/// False, and `t` as it was, where that sound is not whole in the mix, or the outgoing song would be gone before it is
/// sent or play on under more than one repeat longer than planned.
fn place_echo(nori: &TransitionPlan, t: &mut TransitionPlan) -> bool {
    /// The shortest fade over music that goes on, against a click.
    const FADE_MS: i64 = 20;
    let Some((mut echo, send)) = nori.echo.and_then(|e| Some((e, e.send?))) else { return false };
    let delay = echo.delay_ms.max(1);
    // A moment of nori's mix, by the outgoing song's sound there, in the plugin's.
    let moved = |ms: i64| nori.out_start_ms - t.out_start_ms + nori.out_heard_ms(ms as f64).round() as i64;
    let sent = Window { start_ms: moved(send.start_ms), end_ms: moved(send.end_ms) };
    // Through the turn of a loop it is two sounds.
    let read = nori.out_song_ms(send.end_ms as f64) - nori.out_song_ms(send.start_ms as f64);
    let whole = (read - (sent.end_ms - sent.start_ms) as f64).abs() <= 2.0;
    let (fall, gone) = if nori.out_fade_start_ms < 0 || nori.out_fade_end_ms < nori.out_fade_start_ms { (0, nori.duration_ms) } else { (nori.out_fade_start_ms, nori.out_fade_end_ms) };
    let (fall, gone) = (moved(fall), moved(gone));
    let rings = (nori.duration_ms - send.end_ms).min(delay);
    let fits = whole
        && sent.start_ms >= 0
        && sent.end_ms + rings <= t.duration_ms
        && t.out_fade_end_ms >= gone.min(sent.end_ms + FADE_MS)
        && t.out_fade_end_ms <= gone + delay;
    if !fits {
        return false;
    }
    let latest = if t.out_fade_end_ms >= gone { fall } else { t.out_fade_end_ms - FADE_MS };
    t.out_fade_start_ms = fall.min(latest).max(0);
    // With no duck of nori's, one is only needed where the incoming song now enters sooner after the send.
    let duck = echo.duck.unwrap_or(Duck { at_ms: nori.in_delay_ms - delay / 2, len_ms: delay / 2, db: 0.0 });
    // How far into the incoming song it goes down; before its entry, how long before.
    let into = if duck.at_ms < nori.in_delay_ms { duck.at_ms - nori.in_delay_ms } else { nori.in_song_ms(duck.at_ms as f64).round() as i64 };
    // A cue past that place has the repeats down as the song enters.
    let at = t.in_delay_ms + (into + nori.in_start_ms - t.in_start_ms).max(into.min(-duck.len_ms));
    // Repeats that had less time to die away before it are held down by what that comes to.
    let sooner = (duck.at_ms - send.end_ms) - (at - sent.end_ms);
    let louder = 20.0 * echo.feedback.clamp(0.001, 0.9).log10() * sooner.max(0) as f32 / delay as f32;
    let duck = Duck { at_ms: at.max(0), db: (duck.db + louder).max(-48.0), ..duck };
    echo.duck = Some(duck).filter(|d| d.db < 0.0);
    echo.send = Some(sent);
    t.echo = Some(echo);
    true
}

/// `a` as `r` refines it; None when `r` doesn't hold (a tempo, confidence, key, loudness or cue out
/// of range).
pub fn refined(a: &TrackAnalysis, r: &Refined) -> Option<TrackAnalysis> {
    let within = |ms: i64| (0..=a.duration_ms.max(0)).contains(&ms);
    let holds = r.bpm.is_finite()
        && (r.bpm == 0.0 || (40.0..=250.0).contains(&r.bpm))
        && (0.0..=1.0).contains(&r.bpm_confidence)
        && (0..=24).contains(&r.key)
        && within(r.intro_end_ms)
        && within(r.outro_start_ms)
        && r.intro_end_ms <= r.outro_start_ms
        && r.lufs.is_finite()
        && (-70.0..=0.0).contains(&r.lufs);
    if !holds {
        return None;
    }
    let mut t = a.clone();
    (t.bpm, t.bpm_confidence, t.key, t.intro_end_ms, t.outro_start_ms, t.lufs) = (r.bpm, r.bpm_confidence, r.key, r.intro_end_ms, r.outro_start_ms, r.lufs);
    if let (Some(first), true) = (r.beats.iter().copied().filter(|b| *b >= 0).min(), r.bpm > 0.0) {
        t.beat_offset_ms = (first as f64).rem_euclid(60_000.0 / r.bpm);
    }
    Some(t)
}

/// `a`'s beat times, ms, from its grid.
pub fn beat_times(a: &TrackAnalysis) -> Vec<i64> {
    if a.bpm <= 0.0 || !a.bpm.is_finite() {
        return Vec::new();
    }
    let period = 60_000.0 / a.bpm;
    (0..).map(|n| a.beat_offset_ms + n as f64 * period).take_while(|ms| *ms < a.duration_ms as f64).map(|ms| ms.round() as i64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_player::automix::analysis::Analyzer;
    use nori_player::engine::{Host, Plan};
    use nori_player::pipeline::{self, Player, Songs};
    use nori_player::playlist::Playlist;
    use nori_player::sim::{Audio, AudioTrack, Track, Tracks, STEP_MS};
    use nori_player::types::{Bend, Duck, Echo, OutLoop, Window};

    fn nori() -> TransitionPlan {
        let mut t = nori_player::automix::plan::plan(None, None, 200_000, 200_000, &Default::default());
        t.kind = TransitionKind::EqualPowerFade;
        (t.out_start_ms, t.in_start_ms, t.duration_ms) = (190_000, 0, 8_000);
        (t.out_fade_start_ms, t.out_fade_end_ms, t.in_fade_start_ms, t.in_fade_end_ms) = (0, 8_000, 0, 4_000);
        t
    }

    fn proposal(kind: Proposed, out_start_ms: i64, duration_ms: i64, in_start_ms: i64, tempo_ratio: f64) -> Proposal {
        Proposal { kind, out_start_ms, duration_ms, in_start_ms, tempo_ratio, bass_swap: false, filter: false }
    }

    #[test]
    fn a_plugins_plan_is_played_only_when_it_holds() {
        let ok = adopt(&nori(), proposal(Proposed::Crossfade, 180_000, 4_000, 2_000, 1.0), 200_000, 200_000, 6.0).expect("it holds");
        assert_eq!((ok.out_start_ms, ok.duration_ms, ok.in_start_ms), (180_000, 4_000, 2_000));
        assert_eq!((ok.out_fade_end_ms, ok.in_fade_end_ms), (4_000, 2_000), "nori's fades, stretched to its length");
        let cases = [
            ("past the outgoing end", proposal(Proposed::Crossfade, 198_000, 4_000, 0, 1.0)),
            ("invalid outgoing cue", proposal(Proposed::Crossfade, i64::MAX, 4_000, 0, 1.0)),
            ("past the incoming end", proposal(Proposed::Crossfade, 100_000, 4_000, 198_000, 1.0)),
            ("too long", proposal(Proposed::Crossfade, 100_000, 61_000, 0, 1.0)),
            ("too short", proposal(Proposed::Crossfade, 100_000, 5, 0, 1.0)),
            ("a tempo change past the setting", proposal(Proposed::BeatMatched, 100_000, 4_000, 0, 1.1)),
            ("a tempo change without beats matched", proposal(Proposed::Crossfade, 100_000, 4_000, 0, 1.02)),
            ("an echo nori didn't plan", proposal(Proposed::EchoOut, 100_000, 4_000, 0, 1.0)),
            ("no tempo", proposal(Proposed::BeatMatched, 100_000, 4_000, 0, f64::NAN)),
        ];
        for (why, p) in cases {
            assert_eq!(adopt(&nori(), p, 200_000, 200_000, 6.0), None, "{why}");
        }
        let matched = adopt(&nori(), Proposal { bass_swap: true, filter: true, ..proposal(Proposed::BeatMatched, 100_000, 8_000, 0, 1.04) }, 200_000, 200_000, 6.0).unwrap();
        assert_eq!(matched.kind, TransitionKind::BeatMatched);
        assert!(matched.bass_swap.is_some() && matched.low_pass.is_some());
        // nori's loop, bend and beat-by-beat rates are for its own window: the plugin's plays both decks at one tempo,
        // ramping after, and a gapless one at their own.
        let rates = vec![nori_player::types::Rate { at_ms: 0.0, speed: 1.0 }, nori_player::types::Rate { at_ms: 4_000.0, speed: 1.02 }];
        let dj = TransitionPlan {
            in_loop: Some(nori_player::types::InLoop { ms: 2_000, repeats: 2 }),
            loop_pickup: Some(nori_player::types::LoopPickup { cue_ms: 0, slice_ms: 2_000, tempo_ratio: 1.0 }),
            bend: Some(nori_player::types::Bend { start_ms: 4_000, end_ms: 8_000 }), ..nori()
        };
        let p = adopt(&dj, proposal(Proposed::BeatMatched, 100_000, 8_000, 0, 1.04), 200_000, 200_000, 6.0).unwrap();
        assert_eq!((p.in_loop, p.loop_pickup, p.bend, p.tempo_ramp_ms), (None, None, None, 4_000));
        let warped = TransitionPlan { in_rates: rates.clone(), out_rates: rates, in_delay_ms: 1000, ..nori() };
        let p = adopt(&warped, proposal(Proposed::Gapless, 0, 0, 0, 1.0), 200_000, 200_000, 6.0).unwrap();
        assert!(p.in_rates.is_empty() && p.out_rates.is_empty() && p.in_delay_ms == 0, "{p:?}");
        use nori_player::types::{Brake, HeldBack, FaderRide, Glide, KeyShift, MidDip, Reverb, Tail};
        let w = |start_ms, end_ms| Window { start_ms, end_ms };
        let ride = TransitionPlan {
            kind: TransitionKind::FilterRide,
            takeover_ms: Some(3500),
            out_unsung_from_ms: Some(182_000),
            in_key: Some(KeyShift { semitones: 1.0, ramp_ms: 16_000 }),
            held_back: Some(HeldBack { part: nori_player::types::Part::Drums, from_ms: 0, at_ms: 4000, db: -24.0 }),
            out_tail: Some(Tail { db: -12.0, end_ms: 7500 }),
            out_glide: Some(Glide { window: w(3000, 5000), to: 0.95 }),
            ..nori()
        };
        let verse = adopt(&ride, proposal(Proposed::Crossfade, 180_000, 4_000, 20_000, 1.0), 200_000, 200_000, 6.0).unwrap();
        assert_eq!((verse.in_key, verse.held_back, verse.out_tail, verse.out_glide), (None, None, None, None));
        assert_eq!((verse.takeover_ms, verse.out_unsung_from_ms), (None, None));
        let stop = TransitionPlan { kind: TransitionKind::Brake, brake: Some(Brake { start_ms: 1000, len_ms: 2000 }), ..nori() };
        let fade = adopt(&stop, proposal(Proposed::Crossfade, 180_000, 4_000, 0, 1.0), 200_000, 200_000, 6.0).unwrap();
        assert_eq!(fade.brake, None);
        // nori's relative effects keep their place. An echo's delay stays a beat.
        let fx = TransitionPlan {
            kind: TransitionKind::EchoOut,
            room_tail_ms: 1200,
            opening: Some(nori_player::types::Opening::Ramp { from_db: -12.0 }),
            fader_ride: Some(FaderRide { approach: None, outgoing: false, window: w(500, 2_500), db: -6.0 }),
            echo: Some(Echo { delay_ms: 500, feedback: 0.5, wet_db: -6.0, send: Some(w(2_000, 4_000)), band: None, duck: Some(Duck { at_ms: 6_000, len_ms: 400, db: -12.0 }) }),
            in_high_pass: Some(Sweep { start_ms: 0, end_ms: 4_000, from_hz: 1_200.0, to_hz: 20.0 }),
            in_low_pass: Some(Sweep { start_ms: 2_000, end_ms: 8_000, from_hz: 300.0, to_hz: 18_000.0 }),
            mid_dip: Some(MidDip { window: w(2_000, 6_000), db: -6.0, hz: 1_000.0, outgoing: true, incoming: true }),
            reverb: Some(Reverb { send: w(4_000, 8_000), decay_s: 3.0, wet_db: -6.0, phrase_db: None, landing_db: None, freeze_ms: 2_000, fill_break: false, low_cut_hz: 250.0 }),
            ..nori()
        };
        let half = adopt(&fx, proposal(Proposed::EchoOut, 180_000, 4_000, 2_000, 1.0), 200_000, 200_000, 6.0).unwrap();
        assert_eq!(half.fader_ride, None);
        assert_eq!(half.room_tail_ms, 0);
        assert_eq!(half.opening, None);
        let echo = half.echo.unwrap();
        assert_eq!((echo.delay_ms, echo.send, echo.duck.map(|d| (d.at_ms, d.len_ms))), (500, Some(w(1_000, 2_000)), Some((3_000, 200))));
        assert_eq!((half.in_high_pass.map(|s| s.end_ms), half.in_low_pass.map(|s| (s.start_ms, s.end_ms))), (Some(2_000), Some((1_000, 4_000))));
        assert_eq!((half.mid_dip.map(|d| d.window), half.reverb.map(|r| r.send)), (Some(w(1_000, 3_000)), Some(w(2_000, 4_000))));
        assert_eq!(half.reverb.unwrap().freeze_ms, 1_000);
        let cut = adopt(&nori(), proposal(Proposed::Cut, 150_000, 9_999, 0, 1.0), 200_000, 200_000, 6.0).unwrap();
        assert_eq!(cut.duration_ms, CUT_MS);
        let gapless = adopt(&nori(), proposal(Proposed::Gapless, 0, 0, 0, 1.0), 200_000, 200_000, 6.0).unwrap();
        assert_eq!((gapless.kind, gapless.out_start_ms, gapless.duration_ms), (TransitionKind::Gapless, 200_000, 0));
    }

    /// Tones marking places in two songs: Hz, from and until, s. In the old one, past where nori's mix starts: the syllable
    /// before the one the echo is for, that one, and the next bar. In the new one, past nori's cue: its first word.
    const BEFORE: (f64, f64, f64) = (700.0, 5.10, 5.45);
    const CHOSEN: (f64, f64, f64) = (1_100.0, 5.60, 5.90);
    const NEXT_BAR: (f64, f64, f64) = (1_700.0, 6.02, 6.40);
    const WORD: (f64, f64, f64) = (3_100.0, 1.0, 1.30);
    /// Where nori's mix starts in the old song and enters the new one, ms.
    const OUT_MS: i64 = 20_000;
    const IN_MS: i64 = 2_000;
    const RATE: u32 = 44_100;

    /// nori's echo-out: the send closes on the downbeat at 6 s, where the old song falls and the new one enters. Its
    /// repeats are held down by the first word, at 7 s.
    fn echo_out() -> TransitionPlan {
        let mut t = nori();
        (t.kind, t.out_start_ms, t.in_start_ms, t.duration_ms) = (TransitionKind::EchoOut, OUT_MS, IN_MS, 8_500);
        (t.out_fade_start_ms, t.out_fade_end_ms) = (6_000, 6_500);
        (t.in_delay_ms, t.in_fade_start_ms, t.in_fade_end_ms) = (6_000, 6_000, 6_005);
        t.echo = Some(Echo {
            delay_ms: 500, feedback: 0.45, wet_db: -5.0, band: None,
            send: Some(Window { start_ms: 5_500, end_ms: 6_000 }),
            duck: Some(Duck { at_ms: 6_750, len_ms: 250, db: -12.0 }),
        });
        t
    }

    fn echoed(nori: &TransitionPlan, (out_start_ms, duration_ms, in_start_ms): (i64, i64, i64)) -> TransitionPlan {
        adopt(nori, proposal(Proposed::EchoOut, out_start_ms, duration_ms, in_start_ms, 1.0), 40_000, 20_000, 6.0).expect("it holds")
    }

    /// The player's app, with one plan out of `a`.
    struct Planned(TransitionPlan, i64);

    impl Host for Planned {
        fn plan_for(&mut self, outgoing: &ItemKey, _: u64) -> Option<Plan> {
            (outgoing.id == "a").then(|| nori_player::transitions::engine_plan(&self.0, &ItemKey::own("b"))).flatten()
        }
        fn wants_analysis(&mut self, _: &ItemKey) -> Option<u64> {
            None
        }
        fn analysed(&mut self, _: &ItemKey, _: Analyzer, _: usize, _: u64, _: u32) {}
        fn log(&mut self, _: &str) {}
        fn now_ms(&self) -> i64 {
            self.1
        }
    }

    impl pipeline::App for Planned {
        fn clock(&mut self, now_ms: i64) {
            self.1 = now_ms;
        }
        fn auto_mix(&self) -> bool {
            true
        }
        fn window<S: Songs>(&mut self, _: &S, _: &[ItemKey], _: &[u64], _: bool) {}
    }

    /// What the simulated card heard of the marked songs, by the old song's clock: it plays at its own speed.
    struct Heard(Vec<i16>);

    impl Heard {
        fn of(plan: &TransitionPlan) -> Heard {
            let song = |id: &str, secs: usize, channel: usize, from_ms: i64, marks: &[(f64, f64, f64)]| {
                let mut x = vec![0i16; secs * RATE as usize * 2];
                for (f, frame) in x.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let t = f as f64 / RATE as f64 - from_ms as f64 / 1000.0;
                    if let Some(m) = marks.iter().find(|m| (m.1..m.2).contains(&t)) {
                        frame[channel] = (8_000.0 * (std::f64::consts::TAU * m.0 * (t - m.1)).cos()) as i16;
                    }
                }
                Track::new(id, Audio::pcm(RATE, 2, &x))
            };
            let list = vec![song("a", 40, 0, OUT_MS, &[BEFORE, CHOSEN, NEXT_BAR]), song("b", 20, 1, IN_MS, &[WORD])];
            let mut queue = Playlist::default();
            queue.set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
            let mut p = Player::build(Tracks { list, ..Tracks::default() }, queue, Planned(plan.clone(), 0), AudioTrack::new());
            p.play_from(0);
            while !p.ended() && p.now_ms < 90_000 {
                p.sink.advance(STEP_MS * 1000);
                p.turn(p.now_ms + STEP_MS);
            }
            assert!(p.ended() && p.sink.gaps.is_empty(), "{:?}", p.sink.gaps);
            Heard(p.sink.heard_samples())
        }

        /// How loud a tone is between two moments past where nori's mix starts, s; dB against a whole marker, both channels
        /// together, as an echo goes between them.
        fn tone(&self, hz: f64, from: f64, to: f64) -> f64 {
            let at = |t: f64| ((OUT_MS as f64 / 1000.0 + t) * RATE as f64).round() as usize;
            let (mut re, mut im) = (0.0, 0.0);
            for f in at(from)..at(to) {
                let v = self.0.get(f * 2..f * 2 + 2).map_or(0.0, |x| x[0] as f64 + x[1] as f64);
                let (sin, cos) = (std::f64::consts::TAU * hz * f as f64 / RATE as f64).sin_cos();
                (re, im) = (re + v * cos, im + v * sin);
            }
            20.0 * (re.hypot(im) * 2.0 / (at(to) - at(from)) as f64 / 8_000.0).max(1e-5).log10()
        }

        /// The most of a tone in 50 ms anywhere between them.
        fn most(&self, hz: f64, from: f64, to: f64) -> f64 {
            (0..).map(|k| from + k as f64 * 0.05).take_while(|t| *t < to).map(|t| self.tone(hz, t, t + 0.05)).fold(-100.0, f64::max)
        }
    }

    /// A plugin's length and cues move the mix over both songs. The echo still repeats the syllable nori chose and steps
    /// back for the new song's first word, or there is none: never of anything else.
    #[test]
    fn a_plugins_echo_repeats_what_nori_chose_or_nothing() {
        // The plugin's start in the old song, length and cue in the new one, ms; whether the echo fits.
        let cases = [
            ("100 %, nori's own", (20_000, 8_500, 2_000), true),
            ("90 %, same start", (20_000, 7_650, 2_000), false),
            ("90 %, same end", (20_850, 7_650, 2_000), true),
            ("95 %, same start", (20_000, 8_075, 2_000), true),
            ("50 %, same start", (20_000, 4_250, 2_000), false),
            ("50 %, same end", (24_250, 4_250, 2_000), false),
            ("150 %, same start", (20_000, 12_750, 2_000), false),
            ("150 %, same end", (15_750, 12_750, 2_000), false),
            ("150 %, same exit", (17_000, 12_750, 2_000), true),
            ("100 %, 300 ms sooner", (19_700, 8_500, 2_000), true),
            ("100 %, 300 ms later", (20_300, 8_500, 2_000), true),
            ("100 %, 2 s sooner", (18_000, 8_500, 2_000), false),
            ("100 %, 2 s later", (22_000, 8_500, 2_000), false),
            ("100 %, new song cued 500 ms sooner", (20_000, 8_500, 1_500), true),
            ("100 %, new song cued 500 ms later", (20_000, 8_500, 2_500), true),
            ("150 %, same exit, new song cued 500 ms later", (17_000, 12_750, 2_500), true),
        ];
        let mut lines = Vec::new();
        let mut held = true;
        let whole = Heard::of(&echo_out()).tone(CHOSEN.0, 6.12, 6.38);
        for (name, cue, fits) in cases {
            let t = echoed(&echo_out(), cue);
            let h = Heard::of(&t);
            // The first word, on the clocks the plan gives the decks.
            let word = (t.out_start_ms - OUT_MS + t.in_delay_ms + IN_MS - t.in_start_ms) as f64 / 1000.0 + WORD.1;
            let [dry, repeated] = [0.0, 0.5].map(|k| h.tone(CHOSEN.0, CHOSEN.1 + k + 0.02, CHOSEN.2 + k - 0.02));
            let strays = [h.most(BEFORE.0, BEFORE.2 + 0.05, 14.0), h.most(NEXT_BAR.0, NEXT_BAR.2 + 0.1, 14.0)];
            let (sung, under) = (h.tone(WORD.0, word + 0.02, word + 0.28), h.most(CHOSEN.0, word, word + 0.3));
            let down = t.echo.and_then(|e| e.duck).map(|d| (t.out_start_ms - OUT_MS + d.at_ms + d.len_ms) as f64 / 1000.0 - word);
            // The mixer holds two decks that are both up down to one song's power, 3 dB at the most.
            let shared = if word - WORD.1 < CHOSEN.2 && t.in_start_ms == IN_MS { 3.1 } else { 1.0 };
            let ok = (repeated > whole - shared || !fits)
                && (fits || repeated < -40.0)
                && t.echo.is_some() == fits
                && strays.iter().all(|&s| s < -40.0)
                && (dry > -shared || !fits)
                && sung > -3.5
                && under < -28.0
                && down.is_none_or(|d| d < 0.002);
            held &= ok;
            lines.push(format!("{} {name}: the syllable {dry:.1}, repeated {repeated:.1} (nori's {whole:.1}); others repeated {strays:.1?}; first word {sung:.1} at {word:.2}, under it {under:.1}, ducked by {down:.3?} s after it starts", if ok { "  " } else { "!!" }));
        }
        println!("{}", lines.join("\n"));
        assert!(held, "{}", lines.join("\n"));
    }

    /// Where an echo goes when nori's decks were not at their own speed, or it had less to say than an echo-out's. Unchanged
    /// numbers keep it as it was.
    #[test]
    fn a_plugins_echo_goes_by_the_clocks_nori_had() {
        let own = (OUT_MS, 8_500, IN_MS);
        let nori = echo_out();
        let same = echoed(&nori, own);
        assert_eq!((same.kind, same.echo, same.out_fade_start_ms, same.out_fade_end_ms), (nori.kind, nori.echo, 6_000, 6_500));
        // The old song sped up to 1.04 over the first four seconds, so its syllable comes 160 ms later at its own speed.
        let bent = TransitionPlan { tempo_ratio: 1.0 / 1.04, bend: Some(Bend { start_ms: 0, end_ms: 4_000 }), ..nori.clone() };
        let sent = bent.out_heard_ms(5_500.0).round() as i64;
        assert!((5_600..5_700).contains(&sent), "{sent}");
        let t = echoed(&bent, own);
        assert_eq!(t.echo.and_then(|e| e.send).map(|w| w.start_ms), Some(sent));
        // Over the turn of a loop there is no one sound to send; before it there is.
        let looped = |at_ms| TransitionPlan { out_loop: Some(OutLoop { at_ms, ms: 1_000, rounds: Some(1) }), ..nori.clone() };
        assert_eq!(echoed(&looped(4_800), own).echo, None);
        assert_eq!(echoed(&looped(6_000), own).echo, nori.echo);
        // Repeats nori had no reason to hold down are, once the new song comes in sooner after them.
        let bare = TransitionPlan { echo: nori.echo.map(|e| Echo { duck: None, ..e }), ..nori.clone() };
        assert_eq!(echoed(&bare, own).echo, bare.echo);
        let duck = echoed(&bare, (OUT_MS, 8_075, IN_MS)).echo.and_then(|e| e.duck).expect("the new song is 300 ms sooner");
        assert!((duck.at_ms, duck.len_ms) == (5_450, 250) && (-4.3..-4.0).contains(&duck.db), "{duck:?}");
        // A send with no window takes all of the mix, and is as long as it.
        let open = TransitionPlan { echo: nori.echo.map(|e| Echo { send: None, duck: None, ..e }), ..nori };
        assert_eq!(echoed(&open, (OUT_MS, 7_650, IN_MS)).echo, open.echo);
        // Any other kind of mix is scaled as ever.
        let fade = adopt(&open, proposal(Proposed::Crossfade, OUT_MS, 4_250, IN_MS, 1.0), 40_000, 20_000, 6.0).unwrap();
        assert_eq!((fade.echo, fade.out_fade_start_ms, fade.out_fade_end_ms, fade.in_delay_ms), (None, 3_000, 3_250, 3_000));
    }

    #[test]
    fn a_refined_analysis_is_kept_only_when_it_holds() {
        let a = TrackAnalysis { song_id: "a".into(), duration_ms: 200_000, bpm: 120.0, lufs: -12.0, ..Default::default() };
        let r = Refined { bpm: 125.0, bpm_confidence: 0.9, key: 8, intro_end_ms: 16_000, outro_start_ms: 180_000, beats: vec![250, 730], lufs: -9.0 };
        let t = refined(&a, &r).expect("it holds");
        assert_eq!((t.bpm, t.key, t.intro_end_ms, t.lufs), (125.0, 8, 16_000, -9.0));
        assert!((t.beat_offset_ms - 250.0).abs() < 1e-9, "the grid starts at its first beat");
        for bad in [Refined { bpm: 400.0, ..r.clone() }, Refined { key: 30, ..r.clone() }, Refined { outro_start_ms: 300_000, ..r.clone() }, Refined { intro_end_ms: 190_000, ..r.clone() }, Refined { lufs: f32::NAN, ..r.clone() }] {
            assert_eq!(refined(&a, &bad), None, "{bad:?}");
        }
        assert_eq!(beat_times(&TrackAnalysis { bpm: 120.0, beat_offset_ms: 100.0, duration_ms: 1_700, ..Default::default() }), vec![100, 600, 1100, 1600]);
    }
}
