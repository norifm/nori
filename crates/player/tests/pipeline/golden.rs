//! Fingerprints of fixed input through the player; update them only with an intended change.

use nori_player::dsp::Band;
use nori_player::types::EqKind;
use nori_player::sim::{Audio, Player, Sound, Track};

use crate::common::*;

/// Level and peak of what was heard, dB below full scale: what a changed fingerprint changed.
fn shape(s: &[i16]) -> (f64, f64) {
    let x = left(s);
    (db(rms(&x)), db(x.iter().fold(0.0, |m: f64, v| m.max(v.abs()))))
}

#[test]
fn golden_whole_chain() {
    // Three songs, six-second crossfades, an equalizer curve pushed into the limiter, played to the end.
    let songs: Vec<Track> = (0..3).map(|k| track(&format!("s{k}"), &music(20.0, 300 + k))).collect();
    let mut p = Player::with_prefs(songs, crossfade(6));
    let bands = vec![
        Band { kind: EqKind::LowShelf, freq: 120.0, gain_db: 5.0, q: 0.7, channel: 0 },
        Band { kind: EqKind::Peaking, freq: 2500.0, gain_db: -3.0, q: 1.2, channel: 0 },
        Band { kind: EqKind::HighShelf, freq: 8000.0, gain_db: 4.0, q: 0.7, channel: 0 },
    ];
    p.set_sound(Sound { bands, preamp_db: 6.0, limiter: true, ..Sound::default() });
    p.play_from(0);
    assert!(p.run_to_end(80_000));
    let heard = p.sink.heard_samples();
    // The limiter delays everything by its look-ahead (5 ms, 220 frames), and at the end of the queue
    // silence pushed through it brings the last of the music out, so the whole of it is heard, later.
    assert_eq!(heard.len(), (frames(60.0 - 12.0) + 220) * 2, "three songs less two overlaps, and the look-ahead");
    let (level, peak) = shape(&heard);
    assert!((level + 9.63).abs() < 0.01 && (peak + 1.0).abs() < 0.01, "level {level:.2} dB, peak {peak:.2} dB");
    assert_eq!(fingerprint(&heard), 13_371_696_487_758_857_419, "level {level:.2} dB, peak {peak:.2} dB");
}

#[test]
fn golden_decoders() {
    let mp3 = Audio::mp3(&testdata("tone440.mp3")).decode_all();
    let opus = Audio::opus(&testdata("tone440.opus")).decode_all();
    assert_eq!((mp3.len(), opus.len()), (91_102, 97_296));
    assert_eq!(fingerprint(&mp3), 11_834_309_614_667_511_277);

    // Audio::decode_all with opus-rs 0.1.42 on Linux, stored as little-endian i16.
    // Platform math libraries round a few samples differently (16 on macOS).
    let reference = testdata("tone440.opus.pcm");
    assert_eq!(reference.len(), opus.len() * 2);
    let mut rounded = 0;
    for (i, (sample, bytes)) in opus.iter().zip(reference.as_chunks::<2>().0).enumerate() {
        let expected = i16::from_le_bytes(*bytes);
        let difference = sample.abs_diff(expected);
        assert!(difference <= 1, "Opus sample {i} was {sample}, expected {expected}");
        rounded += usize::from(difference != 0);
    }
    assert!(rounded <= opus.len() / 1000, "{rounded} Opus samples changed");
}
