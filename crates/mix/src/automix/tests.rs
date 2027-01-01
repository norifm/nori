//! Whole-pipeline tests on synthetic tracks with a known tempo, downbeat, key and structure.

use super::structure::camelot;
use super::*;
use super::eval::{grid, precision, Song, Style, DRUMS, FULL, KEYS};
use super::synth::*;
use super::eval::Rng;
use crate::pcm::Encoding;

fn octave_ok(got: f64, want: f64, tol: f64) -> bool {
    [0.5, 1.0, 2.0].iter().any(|k| (got / (want * k) - 1.0).abs() < tol)
}

/// `f` over every case, one thread each, results in case order (rendering and analysis dominate test time).
fn each<C: Sync, R: Send>(cases: &[C], f: impl Fn(&C) -> R + Sync) -> Vec<R> {
    std::thread::scope(|s| cases.iter().map(|c| s.spawn(|| f(c))).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap()).collect())
}

/// However an ending falls on its bars, the last one kept lies in the music: one past its end hid them all from a song
/// counted in two.
#[test]
fn the_last_bar_of_an_ending_is_one_of_its_own() {
    for meter in 2..=5 {
        for phase in 0..meter {
            for end in 0..200 {
                let grid = Grid { bpm: 119.0, offset_ms: 126.4, downbeat_phase: phase as i32, ..Grid::default() };
                let (beat, music) = (60.0 / 119.0, (0.1, 230.0 + 0.01 * end as f64));
                let last = edge_bar(&grid, meter, music, false);
                assert!(last + 0.5 * meter as f64 * beat <= music.1 && last + 2.0 * meter as f64 * beat > music.1, "{meter} {phase} {end}: {last}");
                let n = ((last - 0.1264) / beat).round() as i64;
                assert_eq!((n - phase).rem_euclid(meter), 0);
                let first = edge_bar(&grid, meter, music, true);
                assert!(first >= music.0 && first < music.0 + meter as f64 * beat + 1e-9);
            }
        }
    }
}

/// Click tracks at 90/120/128/174 BPM, straight, swung and noisy.
#[test]
fn tempo_accuracy() {
    let mut cases = Vec::new();
    for bpm in [90.0, 120.0, 128.0, 174.0] {
        cases.push((bpm, "plain", Synth::new(bpm)));
        cases.push((bpm, "swing", Synth { offbeat: 0.67, ..Synth::new(bpm) }));
        cases.push((bpm, "noise", Synth { noise: 0.15, ..Synth::new(bpm) }));
        cases.push((bpm, "swing+noise+chords", Synth { offbeat: 0.67, noise: 0.1, chords: vec![(0, false), (5, false)], ..Synth::new(bpm) }));
    }
    let got = each(&cases, |(_, _, synth)| analyse("t", &synth.render(), synth.rate));
    let (mut acc1, mut acc2, mut wrong) = (0, 0, Vec::new());
    for ((bpm, name, _), a) in cases.iter().zip(&got) {
        let t = &a.track;
        let err = (t.bpm / bpm - 1.0) * 100.0;
        let row = format!("{bpm:>5} {name:<20} bpm {:>7.2} ({err:+.2} %) raw {:>7.2} conf {:.2} stab {:.2} downbeat {} ({:.2})", t.bpm, a.tempo.raw_bpm, t.bpm_confidence, t.stability, t.downbeat_phase, t.downbeat_confidence);
        println!("{row}");
        acc1 += usize::from((t.bpm / bpm - 1.0).abs() < 0.04);
        acc2 += usize::from(octave_ok(t.bpm, *bpm, 0.04));
        if !octave_ok(t.bpm, *bpm, 0.01) || t.bpm_confidence < 0.5 || t.stability < 0.6 {
            wrong.push(row);
        }
    }
    let n = cases.len();
    println!("Acc1 {acc1}/{n}, Acc2 {acc2}/{n}");
    assert!(wrong.is_empty(), "off by more than 1 % (octaves allowed), confidence under 0.5 or stability under 0.6:\n{}", wrong.join("\n"));
    assert!(acc1 >= n - 2, "Acc1 {acc1}/{n}");
}

#[test]
fn grid_is_precise() {
    let bpms = [90.0, 123.0, 128.0, 140.5];
    let got = each(&bpms, |&bpm| {
        let s = Synth { secs: 90.0, ..Synth::new(bpm) };
        analyse("t", &s.render(), s.rate).track.bpm
    });
    for (bpm, got) in bpms.iter().zip(got) {
        assert!((got - bpm).abs() < 0.05, "{bpm} BPM read as {got}");
    }

    // `offset + n * period` within a few ms of every true beat.
    let cases: Vec<(f64, f64)> = [90.0, 128.0, 174.0].into_iter().flat_map(|bpm| [(bpm, 0.1), (bpm, 0.33)]).collect();
    let synth = |&(bpm, first): &(f64, f64)| Synth { first_beat: first, lead_silence: 1.5, ..Synth::new(bpm) };
    let got = each(&cases, |c| {
        let s = synth(c);
        analyse("t", &s.render(), s.rate).track
    });
    for (c, t) in cases.iter().zip(got) {
        let (bpm, first) = *c;
        let period = 60_000.0 / t.bpm;
        let mut worst = 0f64;
        let mut mean = 0f64;
        let truth = synth(c).beats();
        for b in &truth {
            let ms = b * 1000.0;
            let n = ((ms - t.beat_offset_ms) / period).round();
            let d = ms - (t.beat_offset_ms + n * period);
            worst = worst.max(d.abs());
            mean += d;
        }
        mean /= truth.len() as f64;
        println!("{bpm} first {first}: grid error mean {mean:+.2} ms, worst {worst:.2} ms");
        assert!(worst < 8.0, "{bpm}/{first}: grid is {worst} ms off (mean {mean})");
        assert!(t.beat_offset_ms >= 0.0 && t.beat_offset_ms < period, "{bpm}/{first}: offset {} ms outside one beat of {period} ms", t.beat_offset_ms);
    }
}

#[test]
fn downbeats_follow_the_kick() {
    let phases = [0, 1, 2, 3];
    let synth = |phase: usize| Synth { downbeat: phase, chords: vec![(0, false), (7, false), (9, true), (5, false)], ..Synth::new(124.0) };
    let got = each(&phases, |&phase| {
        let s = synth(phase);
        analyse("t", &s.render(), s.rate).track
    });
    for (phase, t) in phases.into_iter().zip(got) {
        let period = 60_000.0 / t.bpm;
        let first_grid = ((synth(phase).first_beat * 1000.0 - t.beat_offset_ms) / period).round() as i64;
        let want = (phase as i64 + first_grid).rem_euclid(4) as i32;
        assert_eq!(t.downbeat_phase, want, "kick on beat {phase}");
        assert!(t.downbeat_confidence >= 0.5, "kick on beat {phase}: confidence {}", t.downbeat_confidence);
    }
}

#[test]
fn non_music_is_measured() {
    let rate = 44100;
    let mut rng = Rng(12345);
    let x: Vec<f32> = (0..rate * 60).map(|_| (0.3 * rng.signed()) as f32).collect();
    let t = analyse("n", &x, rate as u32).track;
    println!("noise: bpm {:.1} conf {:.2} stab {:.2} key {} ({:.2}) downbeat conf {:.2}", t.bpm, t.bpm_confidence, t.stability, t.key, t.key_confidence, t.downbeat_confidence);
    assert!(t.bpm_confidence < 0.3, "noise got a confident tempo: {}", t.bpm_confidence);
    assert!(t.key_confidence < 0.2, "noise got a confident key: {}", t.key_confidence);
    let p = plan::plan(Some(&t), Some(&t), 60_000, 60_000, &crate::types::AutoMixSettings::default());
    assert_ne!(p.kind, crate::types::TransitionKind::BeatMatched);

    // Brown noise with slow swells.
    let mut y = 0f64;
    let x: Vec<f32> = (0..rate * 60)
        .map(|i| {
            y = 0.995 * y + 0.05 * rng.signed();
            (y * (0.6 + 0.4 * (i as f64 / rate as f64 * 0.37).sin())) as f32
        })
        .collect();
    let t = analyse("n", &x, rate as u32).track;
    assert!(t.bpm_confidence < 0.3, "brown noise: {}", t.bpm_confidence);

    // Beatless tone is measured.
    let x: Vec<f32> = (0..44100 * 5).map(|i| (2.0 * std::f64::consts::PI * 997.0 * i as f64 / 44100.0).sin() as f32).collect();
    let t = analyse("tone", &x, 44100).track;
    assert!((t.lufs + 3.01).abs() < 0.1, "lufs {}", t.lufs);

    // Silence and trims.
    let t = analyse("s", &vec![0f32; 44100 * 20], 44100).track;
    assert_eq!((t.bpm, t.bpm_confidence, t.lufs, t.key), (0.0, 0.0, -70.0, 0));
    assert_eq!((t.silence_start_ms, t.silence_end_ms), (0, 0));
    assert_eq!(t.duration_ms, 20_000);

    let s = Synth { lead_silence: 3.0, tail_silence: 5.0, ..Synth::new(120.0) };
    let t = analyse("t", &s.render(), s.rate).track;
    assert!((t.silence_start_ms - 3200).abs() <= 100, "lead {}", t.silence_start_ms); // first hat at 3.25 s
    assert!((t.silence_end_ms - 63_000).abs() <= 200, "tail {}", t.silence_end_ms);
    assert!(t.mixramp_start_ms >= t.silence_start_ms && t.mixramp_start_ms < t.silence_start_ms + 1000, "{t:?}");
    assert!(t.mixramp_end_ms <= t.silence_end_ms && t.mixramp_end_ms > t.silence_end_ms - 1000, "{t:?}");
    assert!(t.lufs > -30.0 && t.lufs < -5.0, "lufs {}", t.lufs);
    assert!((t.bpm - 120.0).abs() < 0.1);
}

#[test]
fn windows_measure_tone() {
    let chords = analyse("t", &Synth { chords: vec![(0, false), (5, false)], ..Synth::new(128.0) }.render(), 44100).track;
    let drums = analyse("t", &Synth::new(128.0).render(), 44100).track;
    assert!((chords.outro_centroid / drums.outro_centroid).log2().abs() > 0.5, "{} vs {}", chords.outro_centroid, drums.outro_centroid);
    assert!(chords.intro_centroid > 0.0 && drums.intro_centroid > 0.0);
    for bars in [&chords.intro_bars, &chords.outro_bars] {
        let heard: Vec<_> = bars.iter().map(|b| b.chord).collect();
        assert!(heard.contains(&1) && heard.contains(&6), "{heard:?}");
        assert!(heard.iter().all(|c| matches!(c, 0 | 1 | 6)), "{heard:?}");
    }
    assert!(drums.intro_bars.iter().chain(&drums.outro_bars).all(|b| b.chord == 0));
    let silent = analyse("s", &vec![0f32; 44100 * 20], 44100).track;
    assert_eq!((silent.outro_centroid, silent.intro_centroid, silent.vocal_end_ms), (0.0, 0.0, 0));
}

#[test]
fn input_form_changes_nothing() {
    let got = each(&[22050, 32000, 44100, 48000, 96000], |&rate| {
        let s = Synth { rate, chords: vec![(9, true), (2, true)], ..Synth::new(126.0) };
        let t = analyse("t", &s.render(), rate).track;
        (rate, t.bpm, t.beat_offset_ms, t.key)
    });
    for (rate, bpm, offset, key) in &got {
        assert!((bpm - 126.0).abs() < 0.1, "{rate}: {bpm}");
        assert!((offset - got[2].2).abs() < 6.0, "{rate}: offset {offset} vs {}", got[2].2);
        assert_eq!(*key, got[2].3, "{rate}");
    }

    // Streaming matches whole.
    let s = Synth { chords: vec![(0, false), (5, false)], ..Synth::new(128.0) };
    let x = s.render();
    let whole = analyse("t", &x, s.rate).track;
    let mut a = analysis::Analyzer::new(s.rate, 0);
    let mut i = 0;
    let mut step = 1;
    while i < x.len() {
        let n = step.min(x.len() - i);
        a.feed(&x[i..i + n]);
        i += n;
        step = step * 7 % 4093 + 1;
    }
    let streamed = finish("t", &a.take_features()).track;
    assert_eq!(TrackAnalysis { analysed_ms: 0, ..whole }, TrackAnalysis { analysed_ms: 0, ..streamed });

    // Interleaved stereo 16-bit.
    let pcm: Vec<i16> = x.iter().flat_map(|v| {
        let s = (v * 32767.0) as i16;
        [s, s]
    }).collect();
    a.feed_interleaved(&pcm, 2, |v| v as f32 / 32768.0);
    let t = finish("t", &a.take_features()).track;
    assert!((t.bpm - 128.0).abs() < 0.05);

    // Decoder bytes, 16-bit stereo or float mono, analyse like f32 samples.
    let s = Synth { rate: 48000, chords: vec![(9, true), (4, false)], ..Synth::new(96.0) };
    let x = s.render();
    let reference = analyse("t", &x, s.rate).track;
    let stereo16: Vec<u8> = x.iter().flat_map(|v| {
        let b = ((v * 32767.0).round() as i16).to_le_bytes();
        [b[0], b[1], b[0], b[1]]
    }).collect();
    let t = analyse_bytes("t", &stereo16, 48000, 2, Encoding::Pcm16).track;
    assert!((t.bpm - reference.bpm).abs() < 0.01 && t.key == reference.key, "{t:?}");
    assert!((t.beat_offset_ms - reference.beat_offset_ms).abs() < 1.0);
    assert_eq!(t.duration_ms, reference.duration_ms);
    let mono: Vec<u8> = x.iter().flat_map(|v| v.to_le_bytes()).collect();
    let t = analyse_bytes("t", &mono, 48000, 1, Encoding::Float).track;
    assert_eq!(TrackAnalysis { analysed_ms: 0, ..t }, TrackAnalysis { analysed_ms: 0, ..reference });
    // Garbage in: no panic.
    let t = analyse_bytes("t", &[1, 2, 3], 0, 0, Encoding::Pcm16).track;
    assert!(t.bpm == 0.0 && t.duration_ms <= 1, "{t:?}");
}

#[test]
fn keys_are_read() {
    let cases = [
        (vec![(0, false), (5, false), (7, false), (0, false)], Some(camelot(0, false))), // C F G C
        (vec![(9, true), (2, true), (4, false), (9, true)], Some(camelot(9, true))),     // Am Dm E Am
        (vec![(7, false), (0, false), (2, false), (7, false)], Some(camelot(7, false))), // G C D G
        (vec![(2, true), (7, true), (9, false), (2, true)], Some(camelot(2, true))),     // Dm Gm A Dm
        (vec![], None),                                                                  // drums only
    ];
    let got = each(&cases, |(chords, _)| {
        let s = Synth { chords: chords.clone(), ..Synth::new(110.0) };
        analyse("t", &s.render(), s.rate).track
    });
    for ((_, want), t) in cases.iter().zip(got) {
        match want {
            Some(want) => {
                println!("key want {} got {} ({:.2})", structure::camelot_name(*want), structure::camelot_name(t.key), t.key_confidence);
                assert_eq!(t.key, *want, "want {} got {}", structure::camelot_name(*want), structure::camelot_name(t.key));
                assert!(t.key_confidence >= 0.3, "{}: confidence {}", structure::camelot_name(*want), t.key_confidence);
            }
            None => assert!(t.key_confidence < 0.3, "drums got key confidence {}", t.key_confidence),
        }
    }

    // A band tuned ±40 cents keeps its key: the tuning is measured and removed first.
    for (cents, tonic, minor) in [(40.0, 7, true), (-40.0, 2, false), (0.0, 9, true)] {
        let song = Song { cents, progression: 1, sections: vec![(4, KEYS), (16, FULL)], ..Song::new("detuned", Style::Backbeat, 120.0, tonic, minor) };
        let (x, truth) = song.render();
        let mut an = analysis::Analyzer::new(song.rate, 0);
        an.feed(&x);
        let f = an.take_features();
        let tune = structure::tuning(&f) * 100.0;
        let t = finish("t", &f).track;
        println!("{cents:+} cents: measured {tune:+.1}, key {} (want {})", structure::camelot_name(t.key), structure::camelot_name(truth.key));
        assert!((tune - cents).abs() < 8.0, "{cents}: tuning {tune}");
        assert_eq!(t.key, truth.key, "{cents}: {}", structure::camelot_name(t.key));
        assert!(t.key_confidence >= 0.4, "{cents}: confidence {}", t.key_confidence);
    }
}

#[test]
fn drifting_tempo_is_unstable() {
    let s = Synth { secs: 120.0, end_bpm: 132.0, ..Synth::new(120.0) };
    let t = analyse("t", &s.render(), s.rate).track;
    println!("drift: bpm {:.2} conf {:.2} stability {:.2}", t.bpm, t.bpm_confidence, t.stability);
    assert!(t.stability < 0.6, "stability {}", t.stability);
}

#[test]
fn sections_are_found() {
    // 16 bars of hats, the full groove, 16 bars of hats.
    let s = Synth { secs: 150.0, intro_bars: 16, outro_bars: 16, chords: vec![(0, false), (5, false)], ..Synth::new(128.0) };
    let t = analyse("t", &s.render(), s.rate).track;
    let bar = 4.0 * 60_000.0 / 128.0;
    let intro_want = (s.first_beat * 1000.0) + 16.0 * bar;
    let bars = s.beats().len() / 4;
    let outro_want = (s.first_beat * 1000.0) + (bars - 16) as f64 * bar;
    println!("intro {} (want {intro_want:.0}), outro {} (want {outro_want:.0})", t.intro_end_ms, t.outro_start_ms);
    assert!((t.intro_end_ms as f64 - intro_want).abs() < 60.0, "intro {}", t.intro_end_ms);
    assert!((t.outro_start_ms as f64 - outro_want).abs() < 60.0, "outro {}", t.outro_start_ms);

    // A steady track: no intro; the outro cue on an 8-bar line at least 16 bars before the end.
    let s = Synth { secs: 120.0, ..Synth::new(128.0) };
    let t = analyse("t", &s.render(), s.rate).track;
    assert!(t.intro_end_ms <= t.silence_start_ms + 1, "{t:?}");
    let from_first = (t.outro_start_ms as f64 - s.first_beat * 1000.0) / bar;
    assert!((from_first / 8.0 - (from_first / 8.0).round()).abs() < 0.02, "on an 8-bar line: {from_first}");
    assert!(t.silence_end_ms as f64 - t.outro_start_ms as f64 >= 16.0 * bar - 100.0);

    // House with 16-bar drum intro and outro, marked by tonal energy, not level. A beatless pad intro ends where the
    // beat starts.
    let song = Song { sections: vec![(16, DRUMS), (32, FULL), (16, DRUMS)], ..Song::new("house", Style::House, 124.0, 9, true) };
    let (x, truth) = song.render();
    let t = analyse("t", &x, song.rate).track;
    let beat = 60.0 / 124.0;
    let (intro, outro) = (t.intro_end_ms as f64 / 1000.0, t.outro_start_ms as f64 / 1000.0);
    println!("intro {intro:.2} (want {:.2}), outro {outro:.2} (want {:.2})", truth.intro_end, truth.outro_start.unwrap());
    assert!((intro - truth.intro_end).abs() <= beat, "intro {intro}");
    assert!((outro - truth.outro_start.unwrap()).abs() <= beat, "outro {outro}");

    let song = Song { ambient_s: 30.0, sections: vec![(32, FULL)], ..Song::new("pad", Style::House, 122.0, 3, false) };
    let (x, truth) = song.render();
    let t = analyse("t", &x, song.rate).track;
    let intro = t.intro_end_ms as f64 / 1000.0;
    assert!((intro - truth.intro_end).abs() <= 60.0 / 122.0, "intro {intro}, the beat starts at {}", truth.intro_end);
}

#[test]
fn syncopation_reads_the_beat() {
    // Grooves whose strongest lag is not the beat (drum and bass, dotted-eighth funk): autocorrelation alone read
    // 116 and 139 BPM.
    let grooves = [
        (Song { sections: vec![(28, FULL)], ..Song::new("dnb", Style::DnB, 174.0, 0, true) }, 174.0),
        (Song { sections: vec![(20, FULL)], ..Song::new("funk", Style::Funk, 104.0, 10, false) }, 104.0),
    ];
    for (name, bpm, conf, want) in each(&grooves, |(song, want)| {
        let (x, _) = song.render();
        let t = analyse("t", &x, song.rate).track;
        (song.name, t.bpm, t.bpm_confidence, *want)
    }) {
        println!("{name}: {bpm:.2} BPM (conf {conf:.2})");
        assert!(octave_ok(bpm, want, 0.01), "{name}: {bpm}");
    }

    // A steady syncopated groove is trusted at both ends. Regression: its five-sixteenths lag counted as a rival
    // tempo and dropped confidence to 0.44.
    use super::plan::{MIN_BPM_CONFIDENCE, MIN_STABILITY};
    for (bpm, swing, t) in each(&[(125.0, 0.66), (128.0, 0.5), (130.0, 0.58)], |&(bpm, swing)| {
        let song = Song { swing, sections: vec![(8, DRUMS), (24, FULL), (8, FULL)], ..Song::new("broken", Style::Broken, bpm, 4, false) };
        let (x, _) = song.render();
        (bpm, swing, analyse("t", &x, song.rate).track)
    }) {
        for (end, got, conf, stab) in [
            ("whole", t.bpm, t.bpm_confidence, t.stability),
            ("intro", t.intro_bpm, t.intro_bpm_confidence, t.intro_stability),
            ("outro", t.outro_bpm, t.outro_bpm_confidence, t.outro_stability),
        ] {
            println!("{bpm} swing {swing} {end}: {got:.2} BPM (conf {conf:.2}, stab {stab:.2})");
            assert!(octave_ok(got, bpm, 0.01), "{bpm} {end}: {got}");
            assert!(conf >= MIN_BPM_CONFIDENCE && stab >= MIN_STABILITY, "{bpm} {end}: conf {conf} stab {stab}");
        }
    }
}

#[test]
fn waltz_has_three_beats() {
    let song = Song { sections: vec![(24, FULL)], ..Song::new("waltz", Style::Waltz, 150.0, 5, false) };
    let (x, truth) = song.render();
    let t = analyse("t", &x, song.rate).track;
    assert_eq!(t.beats_per_bar, 3, "{t:?}");
    let (_, downbeats) = grid(&t, truth.beats[4], truth.music.1 - 1.0);
    assert!(precision(&truth.downbeats, &downbeats) >= 0.9, "downbeats {downbeats:?}");
    let four = analyse("t", &Synth { chords: vec![(0, false), (5, false)], ..Synth::new(126.0) }.render(), 44100).track;
    assert_eq!(four.beats_per_bar, 4);
}

/// Half-time: bars start on the kick, not on the snare's beat three.
#[test]
fn half_time_bars_start_on_the_kick() {
    let song = Song { sections: vec![(24, FULL)], ..Song::new("halftime", Style::HalfTime, 140.0, 5, true) };
    let (x, truth) = song.render();
    let t = analyse("t", &x, song.rate).track;
    let (_, downbeats) = grid(&t, truth.beats[4], truth.music.1 - 1.0);
    println!("{:.2} BPM, downbeats {:?}", t.bpm, &downbeats[..4.min(downbeats.len())]);
    assert!(precision(&truth.downbeats, &downbeats) >= 0.9, "{:.2} BPM phase {}", t.bpm, t.downbeat_phase);
}

#[test]
fn plan_from_real_analyses() {
    let a = analyse("a", &Synth { secs: 120.0, ..Synth::new(128.0) }.render(), 44100).track;
    let b = analyse("b", &Synth { secs: 120.0, ..Synth::new(125.0) }.render(), 44100).track;
    let p = plan::plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &crate::types::AutoMixSettings::default());
    assert_eq!(p.kind, crate::types::TransitionKind::BeatMatched, "{}", p.reason);
    assert!((p.tempo_ratio - a.bpm / b.bpm).abs() < 1e-6);
}


#[test]
fn a_pulsing_lead_needs_shared_pitch_motion_to_count_as_singing() {
    use std::f64::consts::TAU;

    let rate = 22_050;
    let mut analyzer = analysis::Analyzer::new(rate, 0);
    // Same melody and envelope with and without vibrato, then a bass
    // solo with the same bends but little energy in the upper harmonics.
    // Reuse the analyzer so one recording's bends cannot carry over.
    for (vibrato, bass) in [(true, false), (false, false), (true, true)] {
        let mut phase = 0.0;
        let mut x = Vec::new();
        for i in 0..rate * 16 {
            let t = i as f64 / rate as f64;
            let freq = [196., 220., 247., 294.][(2.0 * t) as usize % 4];
            let bend = if vibrato { 0.02 * (TAU * 5.5 * t).sin() } else { 0.0 };
            phase += TAU * freq * (1.0 + bend) / rate as f64;
            let env = (0.5 + 0.5 * (TAU * 4.0 * t).cos()).powi(2);
            let note = (1..=10).map(|k| {
                let k = k as f64;
                (k * phase).sin() / if bass { k * k } else { k }
            }).sum::<f64>();
            x.push((0.4 * env * note) as f32);
        }
        analyzer.feed(&x);
        let f = analyzer.take_features();
        // All pass the original word detector. Lyrics can still use
        // the unmodified activity curve even on a pitch-corrected lead.
        assert!(vocal_span(&f, 2.0, (0.0, 16.0)).is_some());
        let mut track = finish("lead", &f).track;
        assert_eq!(track.vocal_end_ms > 0, vibrato && !bass);
        track.apply_vocals(VocalPhrases::Timed(vec![VocalSpan { start_ms: 500, end_ms: 14_500 }]));
        assert_eq!((track.vocal_start_ms, track.vocal_end_ms), (500, 14_500));
    }
}

#[test]
fn vowels_can_change_on_a_single_pitch() {
    use std::f64::consts::TAU;

    let rate = 22_050;
    let mut analyzer = analysis::Analyzer::new(rate, 0);
    // Keep pitch, attacks and harmonic frequencies identical. Move the
    // two resonances between syllables, then hold them fixed.
    for changing in [true, false] {
        let mut x = Vec::new();
        for i in 0..rate * 16 {
            let t = i as f64 / rate as f64;
            let syllable = if changing { (4.0 * t) as usize % 4 } else { 0 };
            let low = [550., 810., 410., 690.][syllable];
            let high = [1050., 1240., 2600., 1870.][syllable];
            let env = (0.5 + 0.5 * (TAU * 4.0 * t).cos()).powi(2);
            let mut note = 0.0;
            for k in 1..=12 {
                let hz = 220.0_f64 * k as f64;
                let formant = |center: f64, width: f64| (-((hz - center) / width).powi(2)).exp();
                note += (0.03 + formant(low, 180.) + 0.55 * formant(high, 240.)) * (TAU * hz * t).sin();
            }
            x.push((0.2 * env * note) as f32);
        }
        analyzer.feed(&x);
        let f = analyzer.take_features();
        assert!(vocal_span(&f, 2.0, (0.0, 16.0)).is_some());
        assert_eq!(finish("vowel", &f).track.vocal_end_ms > 0, changing);
    }
}

#[test]
fn a_sustained_solo_with_vibrato_leaves_room_for_the_next_singer() {
    use std::f64::consts::TAU;

    let rate = 22_050;
    let mut analyzer = analysis::Analyzer::new(rate, 0);
    let mut phase = 0.0;
    let mut x = Vec::new();
    for i in 0..rate * 16 {
        let t = i as f64 / rate as f64;
        phase += TAU * 220.0 * (1.0 + 0.022 * (TAU * 5.5 * t).sin()) / rate as f64;
        let note = (1..=10)
            .map(|k| (k as f64 * phase).sin() / k as f64)
            .sum::<f64>();
        x.push(((0.3 + 0.1 * (5.0 * t).sin()) * note) as f32);
    }
    analyzer.feed(&x);
    let f = analyzer.take_features();
    assert!(vocal_span(&f, 2.0, (0.0, 16.0)).is_some());
    assert_eq!(finish("solo", &f).track.vocal_end_ms, 0);
}

#[test]
fn neural_refinement_uses_the_same_onsets_as_full_analysis() {
    for rate in [16_000, 22_050, 44_100, 48_000, 96_000] {
        let mut x: Vec<_> = (0..rate * 2 + 19).map(|i| (i as f32 * 0.13).sin() * ((i % 3751) < 251) as u8 as f32).collect();
        x[173] = f32::NAN;
        let mut a = analysis::Analyzer::new(rate, 0);
        for chunk in x.chunks(381) {
            a.feed(chunk);
        }
        let f = a.take_features();
        assert_eq!(analysis::Analyzer::onsets(rate, &x), (f.onset, f.fps, f.t0));
    }
}

/// Features carrying only a voice curve, ten frames a second, for `secs`.
fn voice_features(voice: Vec<f32>, secs: f64) -> analysis::Features {
    analysis::Features {
        fps: 50.0,
        t0: -0.04,
        onset: Vec::new(),
        low_onset: Vec::new(),
        power: Vec::new(),
        low_power: Vec::new(),
        vocal: Vec::new(),
        centroid: Vec::new(),
        timbre: Vec::new(),
        chroma: Vec::new(),
        chroma_t0: 0.0,
        chroma_step: 0.0,
        pitch: Vec::new(),
        tuning_cs: (0.0, 0.0),
        tuning_weight: 0.0,
        blocks_k: Vec::new(),
        blocks_raw: Vec::new(),
        overview: Vec::new(),
        duration_s: secs,
        voice,
        voice_loudness: Vec::new(),
        instrumental: false,
        lead: None,
        head: None,
        tail: None,
    }
}

/// The singing ends with its last word and starts with its first, not on a bar line: a last word 1.3 s into a bar
/// otherwise unsung is kept, and singing that stops 1.4 s into a bar sung enough to count ends there.
#[test]
fn singing_ends_on_its_last_word() {
    let frames = |b: &[(f32, usize)]| -> Vec<f32> { b.iter().flat_map(|&(v, n)| std::iter::repeat_n(v, n)).collect() };
    for (last, end) in [(frames(&[(10.0, 13), (1.0, 7)]), 1.3), (frames(&[(10.0, 14), (4.0, 6)]), 1.4)] {
        let mut voice = frames(&[(1.5, 80), (10.0, 400)]);
        voice.extend(last);
        voice.extend(frames(&[(1.0, 40)]));
        let secs = voice.len() as f64 / 10.0;
        let (_, to) = vocal_span(&voice_features(voice, secs), 2.0, (0.0, secs)).expect("sung");
        assert!((to - (48.0 + end)).abs() <= 0.15, "ends at {to:.2}, not {:.2}", 48.0 + end);
    }
}

#[test]
fn a_held_line_can_outlast_the_estimated_lyric_ending() {
    let measured = TrackAnalysis {
        duration_ms: 180_000, vocal_start_ms: 10_000, vocal_end_ms: 151_000,
        exit_ms: 154_000, mixramp_end_ms: 158_000, ..Default::default()
    };
    let lines = vec![VocalSpan { start_ms: 10_000, end_ms: 12_000 }, VocalSpan { start_ms: 144_000, end_ms: 149_000 }];
    let mut a = measured.clone();
    a.apply_vocals(VocalPhrases::LineStarts(lines.clone()));
    assert!(a.vocal_end_ms > a.exit_ms && a.vocal_end_ms <= a.mixramp_end_ms);
    assert_eq!(a.vocals.last().unwrap().end_ms, a.vocal_end_ms);
    let mut timed = measured;
    timed.apply_vocals(VocalPhrases::Timed(lines));
    assert_eq!(timed.vocal_end_ms, 149_000);
}

#[test]
fn short_words_on_successive_bars_extend_the_vocal_span() {
    // At ten frames a second, each quiet line has two 600 ms words a bar apart.
    let mut voice = vec![1.0; 600];
    voice[140..460].fill(10.0);
    for start in [20, 60, 80, 500, 520] {
        voice[start..start + 6].fill(10.0);
    }
    let f = voice_features(voice, 60.0);
    let (from, to) = vocal_span(&f, 2.0, (0.0, 60.0)).expect("sung");
    assert!((from - 6.0).abs() < 0.3, "the first line starts at {from}, the shout was at 2 s");
    assert!((to - 52.6).abs() < 0.3, "the last word ends at {to}");
}

#[test]
fn a_pickup_and_a_last_answer_can_stand_alone() {
    // At 10 Hz a 400 ms pickup carries too little of a bar. A last answer
    // follows a two-bar rest. Both stand out in the center of the stereo mix.
    let mut voice = vec![1.0; 600];
    voice[30..480].fill(10.0);
    voice[4..8].fill(15.0);
    voice[520..529].fill(11.0);
    voice[552..560].fill(15.0);
    let mut f = voice_features(voice, 60.0);
    f.voice_loudness = vec![-55.0; 600];
    f.voice_loudness[4..8].fill(-20.0);
    f.voice_loudness[30..480].fill(-23.0);
    f.voice_loudness[520..529].fill(-26.0);
    let (from, to) = vocal_span(&f, 2.0, (0.0, 60.0)).expect("sung");
    assert!((from - 0.4).abs() <= 0.15, "pickup at {from}");
    assert!((to - 52.9).abs() <= 0.15, "last answer at {to}");
}

/// A loud band keeps the voice curve up between lines, and the closing lines are sung quieter than the big chorus
/// before them (as in "Itch"): the singing still ends with them, not with that chorus. It starts with the first
/// verse, not with a shout in the intro.
#[test]
fn singing_spans_its_lines_over_a_loud_band() {
    // Two-second bars at ten voice frames a second: an intro with one shout (12), verses (9.5), choruses (16),
    // closing lines (10.5) and two bars of ringing guitar (1).
    let mut bars = vec![1.5f32, 12.0, 1.5, 1.5];
    for _ in 0..3 {
        bars.extend([9.5; 8]);
        bars.extend([16.0; 8]);
    }
    bars.extend([10.5; 10]);
    bars.extend([1.0; 2]);
    let voice: Vec<f32> = bars.iter().flat_map(|&b| [b; 20]).collect();
    let secs = bars.len() as f64 * 2.0;
    let f = voice_features(voice, secs);
    let span = vocal_span(&f, 2.0, (0.0, secs));
    assert_eq!(span, Some((8.0, secs - 4.0)), "the first verse after four bars of intro, the closing lines two bars before the music ends");
}

#[test]
fn stereo_levels_keep_wide_notes_that_cancel_in_the_mono_analysis() {
    let mut analyzer = Analyzer::new(8000, 2000);
    let samples: Vec<_> = (0..16_000).flat_map(|i| {
        let amplitude = if i < 8000 { 0.5 } else { 0.25 };
        [amplitude, -amplitude]
    }).collect();
    for chunk in samples.chunks(494) {
        analyzer.feed_interleaved(chunk, 2, |v| v);
    }
    let f = analyzer.take_features();
    assert!(f.blocks_raw.iter().all(|v| *v == 0.0));
    let peaks = &f.overview;
    assert_eq!((peaks[128], peaks[896]), (180, 128));
    let expected = [12, 12, 12, 12, 12, 24, 24, 24, 24, 24];
    let head = f.head.unwrap();
    assert_eq!(head.levels, expected);
    assert_eq!((head.waveform[10] >> 3, head.waveform[90] >> 3), (28, 25));
    assert_eq!(head.bass_percent, [u8::MAX; 10]);
    assert_eq!(f.tail.unwrap().levels, expected);
    analyzer.feed(&[0.0; 8000]);
    assert_eq!(analyzer.take_features().head.unwrap().levels, [240; 5]);
}

#[test]
fn measure_bass_at_the_swap_even_when_the_song_opens_on_a_high_note() {
    let mut analyzer = Analyzer::new(8000, 4000);
    let wave: Vec<_> = (0..32_000).map(|i| {
        let hz = if i < 16_000 { 1200.0 } else { 80.0 };
        (i as f32 * hz * std::f32::consts::TAU / 8000.0).sin() * 0.3
    }).collect();
    analyzer.feed(&wave);
    let f = analyzer.take_features();
    let head = f.head.unwrap();
    assert_eq!(head.bass_percent.len(), head.levels.len());
    assert!(head.bass_percent[5] < 5);
    assert!(head.bass_percent[15] > 95);
    // An ending is measured too, in playback order.
    let tail = f.tail.unwrap();
    assert_eq!(tail.bass_percent.len(), tail.levels.len());
    assert!(tail.bass_percent[5] < 5 && tail.bass_percent[15] > 95);
}

#[test]
fn edge_bands_above_nyquist_are_silent() {
    let pcm: Vec<f32> = (0..8_000).map(|i| if i % 2 == 0 { 0.1 } else { -0.1 }).collect();
    let head = analyse("low rate", &pcm, 8_000).track.head.expect("a measured opening");
    assert!(head.bands.last().is_some_and(|db| *db < -100.0), "the 4.8–9.6 kHz band is outside this file");
}

/// A file's edges are its first and last 200 ms: a pad cut in two runs on across the cut, a drum hit on it
/// included; followed by silence, or faded out, it does not.
#[test]
fn edges_say_where_files_run_on() {
    let rate = 44_100usize;
    let tau = std::f32::consts::TAU;
    let pad = |i: usize, hz: f32| {
        let phase = i as f32 * hz * tau / rate as f32;
        (phase * 4.0).sin() * 0.1 + phase.sin() * 0.05
    };
    let n = rate * 12;
    let first: Vec<f32> = (0..n).map(|i| pad(i, 110.0)).collect();
    let hit = |k: usize| if k < 2_000 { (1.0 - k as f32 / 2_000.0) * 0.6 * ((k * 7_919 % 97) as f32 / 97.0 - 0.5) } else { 0.0 };
    let second: Vec<f32> = (n..2 * n).map(|i| pad(i, 110.0) + hit(i - n)).collect();
    let next = analyse("b", &second, rate as u32).track;
    let runs_on = |x: &[f32]| {
        let a = analyse("a", x, rate as u32).track;
        plan::runs_on(Some(&a), Some(&next), a.duration_ms, next.duration_ms)
    };
    assert!(runs_on(&first), "cut in two, it runs on");
    let other: Vec<f32> = (0..n).map(|i| pad(i, 123.47)).collect();
    assert!(!runs_on(&other), "similar levels can hide a change of note");
    let silent: Vec<f32> = first.iter().copied().chain(std::iter::repeat_n(0.0, rate)).collect();
    let fade = 4 * rate;
    let faded: Vec<f32> = first.iter().enumerate().map(|(i, v)| v * ((n - i) as f32 / fade as f32).min(1.0)).collect();
    assert!(!runs_on(&silent) && !runs_on(&faded), "a silent ending or a fade does not run on");
}

/// Bars that come round in fours repeat four bars on, as their next four do; chords cycling in fives do not, their
/// harmony moved on at every bar four later.
#[test]
fn bars_repeat_as_their_music_comes_round() {
    let chords = |n: usize| [(0, false), (5, false), (7, false), (9, true), (2, true)][..n].to_vec();
    let mean = |n: usize| {
        let a = analyse("r", &Synth { chords: chords(n), secs: 90.0, ..Synth::new(120.0) }.render(), 44100).track;
        let r: Vec<f32> = a.outro_bars.iter().chain(&a.intro_bars).filter_map(|b| b.repeat4).collect();
        assert!(r.len() >= 32, "{n} chords: repeats measured: {}", r.len());
        r.iter().sum::<f32>() / r.len() as f32
    };
    let (fours, fives) = (mean(4), mean(5));
    assert!(fours > 0.95 && fives < 0.7, "four chords come round {fours:.2}, five do not {fives:.2}");
}

/// Onsets with an attack of its size at each time, drawn a few frames wide.
fn attacks(hits: &[(f64, f32)], fps: f64) -> Vec<f32> {
    let mut onset = vec![0.01f32; (20.0 * fps) as usize];
    for &(t, size) in hits {
        let c = t * fps;
        let from = c as usize - 3;
        for (j, v) in (from..).zip(&mut onset[from..from + 8]) {
            *v += size * (-0.5 * ((j as f64 - c) / 0.6).powi(2)).exp() as f32;
        }
    }
    onset
}

/// A beat with a second attack near it stays on the stronger one and stays sure, a flam and a near tie alike: one beat fewer
/// to be sure of can lose a sparse coda or move a mix past the drop.
#[test]
fn a_second_attack_near_a_beat_leaves_it_sure() {
    let fps = 22_050.0 / 256.0;
    // Attacks on whole frames, so that how a frame falls on one does not change its height.
    let beats: Vec<f64> = (1..38).map(|k| (43 * k) as f64 / fps).collect();
    for (second, side) in [(0.5, 1.0), (0.5, -1.0), (0.85, 1.0), (0.85, -1.0)] {
        let mut played = beats.clone();
        played[20] -= side * 2.0 / fps;
        let mut hits: Vec<(f64, f32)> = played.iter().map(|&t| (t, 1.0)).collect();
        hits.push((beats[20] + side * 2.0 / fps, second));
        let found = super::refine(&beats, &attacks(&hits, fps), fps, 0.0);
        assert!(found.iter().zip(&played).all(|(r, t)| r.1 && (r.0 - t).abs() < 0.002), "{second} {side}: {:?}", found[20]);
    }
}

/// Swung beats, a late first downbeat, a stop and a jump in tempo keep every attack where it was played.
#[test]
fn clear_attacks_are_kept_through_swing_stops_and_tempo_jumps() {
    let fps = 22_050.0 / 256.0;
    let mut played = vec![1.031];
    for k in 1..34 {
        let t: f64 = played[played.len() - 1];
        played.push(t + match k { 12 => 1.9, 13..=22 => 0.41, _ => 0.52 });
    }
    // The off-beat eighths, swung to two thirds and as loud as the beats.
    let mut hits: Vec<(f64, f32)> = played.iter().map(|&t| (t, 1.0)).collect();
    hits.extend(played.windows(2).map(|w| (w[0] + (w[1] - w[0]) * 0.66, 1.0)));
    let heard: Vec<f64> = played.iter().enumerate().map(|(i, t)| t + [0.012, -0.015, 0.006][i % 3]).collect();
    let found = super::refine(&heard, &attacks(&hits, fps), fps, 0.0);
    assert!(found.iter().zip(&played).all(|(r, t)| r.1 && (r.0 - t).abs() < 0.002), "{found:?}");
}
