use super::*;
use crate::compressor::CompressorPreset;
use crate::dsp::{Band, Effects};
use crate::pcm::Depth;
use crate::sink::Sound;
use crate::stage::no_facts;
use crate::types::EqKind;

const SONG: Format = Format { rate: 44_100, channels: 2, encoding: Encoding::Pcm16 };
const SAME: Output = Output { rate: 44_100, channels: 2, depth: Depth::Float };
const PHONE: Output = Output { rate: 48_000, channels: 2, depth: Depth::Float };
/// Frames of a decoder's buffer (MP3).
const PIECE: usize = 1152;

/// Something like music at `rate`: a bass and two notes, a beat of noise, louder and quieter bars, and a
/// pause of 0.6 s at 3 s if `paused`.
fn music(rate: u32, secs: f64, paused: bool) -> Vec<u8> {
    let mut seed = 7u32;
    (0..(rate as f64 * secs) as usize)
        .flat_map(|i| {
            let t = i as f64 / rate as f64;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 16) as f64 / 32_768.0 - 1.0;
            let bar = [0.9, 0.25, 0.6, 1.0][(t / 1.7) as usize % 4];
            let tone = |hz: f64| (t * hz * std::f64::consts::TAU).sin();
            let beat = (-(t * 2.0).fract() * 14.0).exp() * noise;
            let key = 1.0 + ((t / 0.8) as usize % 5) as f64 * 0.12;
            let on = !paused || !(3.0..3.6).contains(&t);
            [0.3, 0.2].map(|w| if on { ((0.3 * tone(55.0 * key) + w * tone(220.0 * key) + 0.15 * tone(1_730.0 * key) + 0.25 * beat) * bar * 30_000.0) as i16 } else { 0 })
        })
        .flat_map(i16::to_le_bytes)
        .collect()
}

/// `input` whole through a chain, with the places it was at after each piece.
fn whole(from: Format, to: Output, s: &ChainSettings, gain: f32, input: &[u8]) -> (Vec<u8>, Vec<Place>) {
    let mut chain = Chain::new(from, to, s, &no_facts(), &mut Tables::default()).unwrap();
    let (mut out, mut places) = (Vec::new(), vec![chain.place()]);
    for piece in input.chunks(PIECE * from.frame_bytes()) {
        chain.run(piece, gain, &no_facts(), &mut out);
        places.push(chain.place());
    }
    chain.end(&mut out);
    (out, places)
}

/// From frame `at` on, made by a new chain with `s`, the input given from no earlier than `kept_from`.
#[expect(clippy::too_many_arguments, reason = "what a chain made again needs")]
fn again(from: Format, to: Output, s: &ChainSettings, gain: f32, input: &[u8], places: &[Place], at: u64, kept_from: u64) -> Vec<u8> {
    let place = places.iter().rfind(|p| p.serves(at, from.rate, to.rate)).unwrap();
    let mut chain = Chain::again(from, to, s, &no_facts(), place, at, kept_from, &mut Tables::default()).unwrap();
    assert_eq!(chain.next_output(), at);
    let (fb, mut out) = (from.frame_bytes(), Vec::new());
    let first = chain.next_input() as usize;
    // The same pieces, but for the first begun inside one.
    let whole = first.next_multiple_of(PIECE).min(input.len() / fb);
    for piece in std::iter::once(&input[first * fb..whole * fb]).chain(input[whole * fb..].chunks(PIECE * fb)) {
        chain.run(piece, gain, &no_facts(), &mut out);
    }
    chain.end(&mut out);
    out
}

fn floats(b: &[u8]) -> Vec<f64> {
    b.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b) as f64).collect()
}

fn db(x: impl Iterator<Item = f64>, n: usize) -> f64 {
    10.0 * (x.map(|v| v * v).sum::<f64>() / n.max(1) as f64).max(1e-30).log10()
}

/// What is left of `want` less `got`, against `want`, dB.
fn residual_db(want: &[u8], got: &[u8]) -> f64 {
    let (want, got) = (floats(want), floats(got));
    assert_eq!(want.len(), got.len(), "as long");
    db(want.iter().zip(&got).map(|(a, b)| a - b), want.len()) - db(want.iter().copied(), want.len())
}

fn with_sound(sound: Sound) -> ChainSettings {
    ChainSettings { sound, keep_eq: true, ..ChainSettings::default() }
}

fn bands() -> Vec<Band> {
    (0..10).map(|k| Band { kind: EqKind::Peaking, freq: 31.25 * 2f64.powi(k), gain_db: if k % 2 == 0 { 3.0 } else { -4.0 }, q: 1.4, channel: 0 }).collect()
}

fn effects(effects: Effects) -> ChainSettings {
    with_sound(Sound { effects, ..Sound::default() })
}

/// Each stage alone and all together, their rate the output's or not.
fn cases() -> Vec<(&'static str, ChainSettings, f64)> {
    let compressor = |p: CompressorPreset| effects(Effects { compressor: Some(p.settings()), ..Effects::default() });
    let all = Sound { bands: bands(), effects: Effects { compressor: Some(CompressorPreset::Car.settings()), virtualizer: 0.6, boost_db: 4.0 }, limiter: true, crossfeed_db: 4.0, ..Sound::default() };
    vec![
        ("nothing", ChainSettings::default(), -200.0),
        ("equalizer", with_sound(Sound { bands: bands(), ..Sound::default() }), -120.0),
        ("narrow bass", with_sound(Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 25.0, gain_db: 9.0, q: 8.0, channel: 0 }], ..Sound::default() }), -100.0),
        ("compressor", compressor(CompressorPreset::Light), -70.0),
        ("compressor, car", compressor(CompressorPreset::Car), -70.0),
        ("spatial", effects(Effects { virtualizer: 0.8, ..Effects::default() }), -120.0),
        ("crossfeed", with_sound(Sound { crossfeed_db: 5.0, ..Sound::default() }), -120.0),
        ("limiter", effects(Effects { boost_db: 9.0, ..Effects::default() }), -70.0),
        ("speed 1.25", ChainSettings { speed: 1.25, ..ChainSettings::default() }, -200.0),
        ("speed 0.8", ChainSettings { speed: 0.8, ..ChainSettings::default() }, -200.0),
        ("speed 2.5", ChainSettings { speed: 2.5, ..ChainSettings::default() }, -200.0),
        ("pitch 1.1", ChainSettings { pitch: 1.1, ..ChainSettings::default() }, -200.0),
        ("speed and pitch", ChainSettings { speed: 1.3, pitch: 0.9, ..ChainSettings::default() }, -200.0),
        ("silence", ChainSettings { skip_silence: true, ..ChainSettings::default() }, -200.0),
        ("silence, speed", ChainSettings { skip_silence: true, speed: 1.4, ..ChainSettings::default() }, -200.0),
        ("everything", ChainSettings { speed: 1.2, pitch: 1.05, skip_silence: true, ..with_sound(all) }, -60.0),
    ]
}

#[test]
fn a_new_chain_goes_on_as_the_old_one() {
    let input = music(SONG.rate, 9.0, true);
    for to in [SAME, PHONE] {
        for (name, s, at_most) in cases() {
            let (want, places) = whole(SONG, to, &s, 0.8, &input);
            let fb = to.frame_bytes();
            for secs in [0.0, 0.3, 3.2, 5.0123] {
                let at = (secs * to.rate as f64) as u64;
                if at as usize * fb >= want.len() {
                    continue; // Played faster, it is over by then.
                }
                let got = again(SONG, to, &s, 0.8, &input, &places, at, 0);
                let left = residual_db(&want[at as usize * fb..], &got);
                println!("{name:<16} {} Hz from {secs:.1} s: {left:.0} dB", to.rate);
                assert!(left <= at_most, "{name} at {} Hz from {secs} s: {left:.1} dB left", to.rate);
            }
        }
    }
}

/// The setting that is new is heard as if it had always been on, though the places are of another chain.
#[test]
fn a_changed_setting_as_if_it_had_always_been() {
    let input = music(SONG.rate, 6.0, false);
    let (_, places) = whole(SONG, PHONE, &ChainSettings::default(), 1.0, &input);
    let s = cases().into_iter().find(|c| c.0 == "equalizer").unwrap().1;
    let (want, _) = whole(SONG, PHONE, &s, 1.0, &input);
    for at in [1u64, 100_000, 150_001] {
        let left = residual_db(&want[at as usize * 8..], &again(SONG, PHONE, &s, 1.0, &input, &places, at, 0));
        assert!(left < -120.0, "from {at}: {left} dB");
    }
    // With less of the tape left than it would like, it is still close.
    let left = residual_db(&want[100_000 * 8..], &again(SONG, PHONE, &s, 1.0, &input, &places, 100_000, 91_875 - 22_050));
    assert!(left < -90.0, "half a second to warm up in: {left} dB");
    let place = places.last().unwrap();
    assert!(Chain::again(SONG, PHONE, &s, &no_facts(), place, u64::MAX, place.input() + 1, &mut Tables::default()).is_none(), "the tape is gone");
}

/// A tape that holds one second before the frame: no stage is far off, whatever it asked for.
#[test]
fn a_second_is_nearly_enough_for_all() {
    let input = music(SONG.rate, 9.0, false);
    for (name, s, _) in cases() {
        let (want, places) = whole(SONG, PHONE, &s, 0.8, &input);
        let at = 150_000;
        let place = places.iter().rfind(|p| p.serves(at, SONG.rate, PHONE.rate)).unwrap();
        let left = residual_db(&want[at as usize * 8..], &again(SONG, PHONE, &s, 0.8, &input, &places, at, place.input() - 44_100));
        println!("{name:<16} after 1 s: {left:.0} dB");
        assert!(left < -60.0, "{name}: {left:.1} dB left");
    }
}

/// Another speed starts where the ear is: the music up to there is the old, and it goes on from there.
#[test]
fn another_speed_goes_on_from_the_same_music() {
    let input = music(SONG.rate, 8.0, false);
    let at = 3 * SONG.rate as u64;
    for (old, new) in [(1.0, 1.5), (1.5, 1.0), (1.5, 0.75)] {
        let at_speed = |speed| ChainSettings { speed, ..ChainSettings::default() };
        let (was, places) = whole(SONG, SAME, &at_speed(old), 1.0, &input);
        let got = again(SONG, SAME, &at_speed(new), 1.0, &input, &places, at, 0);
        let (first, there) = (floats(&got[..8]), floats(&was[at as usize * 8..][..8]));
        assert!(first.iter().zip(&there).all(|(a, b)| (a - b).abs() < 0.01), "{old} to {new}: no jump from {there:?} to {first:?}");
        let secs = got.len() as f64 / 8.0 / SONG.rate as f64;
        let want = (8.0 - 3.0 * old as f64) / new as f64;
        assert!((secs - want).abs() < 0.05, "{old} to {new}: {secs} s, not {want}");
    }
}

#[test]
fn a_song_that_needs_nothing_is_passed_on_bit_for_bit() {
    let short = music(SONG.rate, 1.0, false);
    let float: Vec<u8> = short.as_chunks::<2>().0.iter().flat_map(|&b| (i16::from_le_bytes(b) as f32 / 32768.0 + 1e-6).to_le_bytes()).collect();
    for keep_eq in [false, true] {
        let s = ChainSettings { keep_eq, ..ChainSettings::default() };
        let made = |from, depth, input| whole(from, Output { depth, ..SAME }, &s, 1.0, input).0;
        assert!(made(SONG, Depth::Bits16, &short) == short);
        assert!(made(Format { encoding: Encoding::Float, ..SONG }, Depth::Float, &float) == float);
        let wide = made(SONG, Depth::Bits24, &short);
        assert!(wide.as_chunks::<3>().0.iter().zip(short.as_chunks::<2>().0).all(|(w, s)| *w == [0, s[0], s[1]]), "shifted");
    }
    // Turned up and down again by the settings' change, it is so once more.
    let mut chain = Chain::new(SONG, Output { depth: Depth::Bits16, ..SAME }, &with_sound(Sound { preamp_db: -3.0, ..Sound::default() }), &no_facts(), &mut Tables::default()).unwrap();
    let mut out = Vec::new();
    chain.run(&short, 1.0, &no_facts(), &mut out);
    chain.change(&ChainSettings { keep_eq: true, ..ChainSettings::default() }, &no_facts());
    chain.run(&short, 1.0, &no_facts(), &mut out);
    out.clear();
    chain.run(&short, 1.0, &no_facts(), &mut out);
    assert!(out == short);
}

/// 16 bits made again are the same 16 bits, noise and all.
#[test]
fn made_again_the_noise_is_the_same() {
    let input = music(SONG.rate, 4.0, false);
    let to = Output { depth: Depth::Bits16, ..PHONE };
    let s = ChainSettings { speed: 1.2, ..ChainSettings::default() };
    let (want, places) = whole(SONG, to, &s, 0.7, &input);
    assert!(again(SONG, to, &s, 0.7, &input, &places, 70_001, 0) == want[70_001 * 4..]);
}

/// Surround to a stereo output at another rate, and stereo to one with more channels.
#[test]
fn channels_are_folded_and_spread() {
    let six = Format { rate: 44_100, channels: 6, encoding: Encoding::Pcm16 };
    let input: Vec<u8> = (0..44_100).flat_map(|_| [8_000i16, -4_000, 0, 32_000, 0, 0]).flat_map(i16::to_le_bytes).collect();
    let (out, _) = whole(six, PHONE, &ChainSettings::default(), 1.0, &input);
    let mid = floats(&out[24_000 * 8..24_001 * 8]);
    assert_eq!(out.len() / 8, 48_000);
    assert!(mid[0] > 0.05 && (mid[0] + 2.0 * mid[1]).abs() < 1e-5, "the sides stay apart, the LFE left out: {mid:?}");
    let (out, _) = whole(SONG, Output { channels: 4, ..PHONE }, &ChainSettings::default(), 1.0, &music(SONG.rate, 0.5, false));
    assert_eq!(out.len() / 16, 24_000);
    assert!(floats(&out).as_chunks::<4>().0.iter().all(|f| f[2..] == [0.0, 0.0]) && floats(&out).iter().any(|v| v.abs() > 0.1));
}

/// The way it was: dithered to 16 bits after the equalizer, converted, and rounded again.
fn rounded_twice(s: &ChainSettings, gain: f32, input: &[u8], eq_in: bool) -> Vec<u8> {
    let mut eq = Equalizer::new(SONG.rate, 2);
    s.sound.apply(&mut eq);
    let mut rs = Resampler::new(&mut Tables::default(), 44_100, 2, 48_000, 2).unwrap();
    let mut speed = speed_active(s.speed, s.pitch).then(|| {
        let mut sp = SpeedPitch::new(SONG.rate, 2);
        sp.set(s.speed, s.pitch);
        sp
    });
    let (mut a, mut c, mut out) = (vec![0; PIECE * 4], vec![0; PIECE * 16], Vec::new());
    let (mut b, mut played): (Vec<u8>, _);
    for piece in input.chunks(PIECE * 4) {
        let mut now = piece;
        if eq_in {
            eq.process_bytes(piece, &mut a[..piece.len()], false, gain);
            now = &a[..piece.len()];
        }
        if let Some(sp) = &mut speed {
            let float: Vec<u8> = now.as_chunks::<2>().0.iter().flat_map(|&v| (i16::from_le_bytes(v) as f32 / 32768.0).to_le_bytes()).collect();
            played = Vec::new();
            sp.process(&float, &mut played);
            b = floats(&played).iter().flat_map(|v| ((v * 32768.0) as i16).to_le_bytes()).collect();
            now = &b;
        }
        let (_, n) = rs.process(now, Encoding::Pcm16, &mut c, Encoding::Float).unwrap();
        let samples = c[..n].as_chunks::<4>().0;
        let at = out.len();
        out.resize(at + samples.len() * 2, 0);
        for (d, &v) in out[at..].as_chunks_mut::<2>().0.iter_mut().zip(samples) {
            *d = ((f32::from_le_bytes(v) * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_le_bytes();
        }
    }
    out
}

/// The noise of a 16-bit output's left side beside a tone at `hz`, dB of full scale, and its strongest
/// single tone.
fn floor_and_spur(out: &[u8], hz: f64) -> (f64, f64) {
    const N: usize = 1 << 16;
    let window = |i: usize| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / N as f64).cos();
    let mut x: Vec<rustfft::num_complex::Complex<f64>> = (0..N)
        .map(|i| {
            let at = (10_000 + i) * 4;
            rustfft::num_complex::Complex::new(i16::from_le_bytes([out[at], out[at + 1]]) as f64 / 32768.0 * window(i), 0.0)
        })
        .collect();
    // Only this power of two needs f64. Avoid instantiating the whole f64 planner.
    use rustfft::{algorithm::Radix4, Fft, FftDirection};
    Radix4::new(N, FftDirection::Forward).process(&mut x);
    let near = |k: usize| (k as f64 - hz * N as f64 / 48_000.0).abs() < 60.0;
    // A sine of amplitude 1 peaks at N / 4 through the window; noise is spread by the window's power, 3 / 8.
    let power = |k: usize| if k < 60 || near(k) { 0.0 } else { x[k].norm_sqr() };
    let noise = 2.0 * (0..N / 2).map(power).sum::<f64>() / (N as f64 * N as f64 * 0.375);
    let spur = (0..N / 2).map(power).fold(0.0, f64::max).sqrt() / (N as f64 / 4.0);
    (10.0 * noise.log10(), 20.0 * spur.log10())
}

/// A quiet tone through the rate conversion to 16 bits: what rounding adds is the noise of one dither, and
/// no tone of its own. Before, a song played as it is got grit instead of noise, and an equalized one
/// was rounded twice.
#[test]
fn rounded_once() {
    let tone = |hz: f64, amplitude: f64| -> Vec<u8> {
        // Float, as a 24-bit song's samples are: the song brings no noise of its own.
        (0..2 * 44_100).flat_map(|i| [((i as f64 * hz * std::f64::consts::TAU / 44_100.0).sin() * amplitude) as f32; 2]).flat_map(f32::to_le_bytes).collect()
    };
    let hz = 997.0;
    let to = Output { depth: Depth::Bits16, ..PHONE };
    let input = tone(hz, 1e-4);
    let song = Format { encoding: Encoding::Float, ..SONG };
    let (once, _) = whole(song, to, &ChainSettings::default(), 0.9, &input);
    // Loud enough to be seldom on the 16-bit grid.
    let mut short = Vec::new();
    Finish::new(Depth::Bits16, 2, 1 << 31).write_bytes(&tone(hz, 1e-2), Encoding::Float, &mut short);
    let (from_short, _) = whole(SONG, to, &ChainSettings::default(), 0.9, &short);
    let twice = rounded_twice(&with_sound(Sound::default()), 0.9, &short, true);
    // Rounded without dither: a float song through the conversion alone.
    let mut grit = Vec::new();
    let mut rs = Resampler::new(&mut Tables::default(), 44_100, 2, 48_000, 2).unwrap();
    for piece in input.chunks(PIECE * 8) {
        let mut c = vec![0; PIECE * 16];
        let (_, n) = rs.process(piece, Encoding::Float, &mut c, Encoding::Float).unwrap();
        grit.extend(floats(&c[..n]).iter().flat_map(|v| ((v * 32768.0).round() as i16).to_le_bytes()));
    }
    let of = |name: &str, out: &[u8]| {
        let (noise, spur) = floor_and_spur(out, hz);
        println!("{name:<28} noise {noise:.1} dB, strongest tone {spur:.1} dB");
        (noise, spur)
    };
    let (before, _) = of("16-bit song, gain, before", &twice);
    let (after, _) = of("16-bit song, gain, now", &from_short);
    let (_, grit) = of("float song, before", &grit);
    let (one, clean) = of("float song, now", &once);
    assert!(after < before - 0.4, "one rounding less: {before} dB, now {after} dB");
    // One dither and one rounding: half a step, 96.3 dB below full scale.
    assert!((one + 96.3).abs() < 0.5, "{one} dB");
    assert!(clean < -125.0 && clean < grit - 12.0, "no tone but the song's: {clean} dB, before {grit} dB");
}

/// CPU of a minute of music to a 48 kHz 16-bit output, the way it was and now, the fastest of a few runs:
///
///   tools/check.sh rust --release -p nori-player --run-ignored only --no-capture render::tests::cost
#[test]
#[ignore]
fn cost() {
    let input = music(SONG.rate, 20.0, false);
    let fastest = |f: &mut dyn FnMut()| {
        (0..15)
            .map(|_| {
                let began = std::time::Instant::now();
                f();
                began.elapsed().as_secs_f64() * 1000.0 * 3.0
            })
            .fold(f64::MAX, f64::min)
    };
    let to = Output { depth: Depth::Bits16, ..PHONE };
    for (name, s, gain, eq_in) in [
        ("plain", ChainSettings::default(), 1.0, false),
        ("gain", with_sound(Sound::default()), 0.7, true),
        ("equalizer", with_sound(Sound { bands: bands(), ..Sound::default() }), 0.7, true),
        ("speed 1.2", ChainSettings { speed: 1.2, ..ChainSettings::default() }, 1.0, false),
    ] {
        let was = fastest(&mut || drop(std::hint::black_box(rounded_twice(&s, gain, &input, eq_in))));
        let now = fastest(&mut || drop(std::hint::black_box(whole(SONG, to, &s, gain, &input))));
        let wide = fastest(&mut || drop(std::hint::black_box(whole(SONG, Output { depth: Depth::Bits24, ..to }, &s, gain, &input))));
        println!("{name:<10} to 48 kHz: {was:.1} ms/min before, {now:.1} now, {wide:.1} in 24 bits");
    }
    // At the song's own rate there was one rounding already.
    for (name, sound, gain) in [("gain", Sound::default(), 0.7), ("equalizer", Sound { bands: bands(), ..Sound::default() }, 0.7)] {
        let s = with_sound(sound);
        let was = fastest(&mut || {
            let mut eq = Equalizer::new(SONG.rate, 2);
            s.sound.apply(&mut eq);
            let (mut a, mut out) = (vec![0; PIECE * 4], Vec::new());
            for piece in input.chunks(PIECE * 4) {
                eq.process_bytes(piece, &mut a[..piece.len()], false, gain);
                out.extend_from_slice(&a[..piece.len()]);
            }
            std::hint::black_box(out);
        });
        let now = fastest(&mut || drop(std::hint::black_box(whole(SONG, Output { depth: Depth::Bits16, ..SAME }, &s, gain, &input))));
        println!("{name:<10} at 44.1 kHz: {was:.1} ms/min before, {now:.1} now");
    }
}
