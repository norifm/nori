//! What the output should have played, rendered offline from the samples the chain was given, and
//! checks of what it did play against that: sample for sample, and free of clicks.
//!
//! The rendering runs the sound chain's parts (equalizer, silence skipping, speed) directly and in float. A
//! change is heard from the frame the engine said (`App::spliced`), as if its equalizer had played the song from
//! its start; the speed before it plays up to there. What the output held from before the change blends into it
//! over `BLEND_US`, and what the card takes is rounded once. Nothing of the sink, its chain, the kept input or
//! the ring is used.

use nori_player::dsp::Equalizer;
use nori_player::pcm::{Encoding, Finish};
use nori_player::pipeline::{blended, ChainSettings, BLEND_US};
use nori_player::silence::SilenceSkipper;
use nori_player::speed::{speed_active, SpeedPitch};

/// Input frames between those a new speed may begin at.
const TURN: usize = 256;

/// Settings heard from an output frame on, which plays an input frame, with the song at a gain.
#[derive(Clone)]
pub struct Change {
    pub input: usize,
    pub output: usize,
    pub settings: ChainSettings,
    pub gain: f32,
}

impl Change {
    pub fn start(settings: ChainSettings) -> Change {
        Change { input: 0, output: 0, settings, gain: 1.0 }
    }
}

fn floats(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b)).collect()
}

/// `raw` through the equalizer of `c` from its start, with what comes out of it after the song.
fn sound(raw: &[i16], rate: u32, c: &Change) -> Vec<u8> {
    let mut input: Vec<u8> = raw.iter().flat_map(|&v| (v as f32 / 32768.0).to_le_bytes()).collect();
    let mut eq = Equalizer::new(rate, 2);
    c.settings.sound.apply(&mut eq);
    if eq.is_identity() && c.gain == 1.0 {
        return input;
    }
    // The song's gain ends with it.
    let held = if eq.is_identity() { 0 } else { eq.delay_frames() };
    let mut out = vec![0; input.len()];
    eq.process_bytes(&input, &mut out, true, c.gain);
    input = vec![0; held * 8];
    let mut end = vec![0; input.len()];
    eq.process_bytes(&input, &mut end, true, 1.0);
    out.extend(end);
    out
}

/// `raw` (stereo 16-bit, as the chain was given it) as heard with the last of `changes` (the first at 0), to
/// the end of the queue. Before that one's output frame it is not what was heard.
pub fn render(raw: &[i16], rate: u32, changes: &[Change]) -> Vec<f32> {
    let x = sound(raw, rate, changes.last().unwrap());
    let mut out: Vec<u8> = Vec::new();
    let (mut at, mut silence, mut speed) = (0, None::<SilenceSkipper>, None::<SpeedPitch>);
    for (k, c) in changes.iter().enumerate() {
        // Up to the change with the settings before it; at 1x that is where the input is known to be.
        if speed.is_some() {
            while out.len() < c.output * 8 {
                step(&x, &mut at, TURN, &mut silence, &mut speed, &mut out);
            }
        } else {
            out.resize(c.output * 8, 0);
            at = c.input;
        }
        silence = c.settings.skip_silence.then(|| SilenceSkipper::new(rate, 2, true));
        if speed.is_some() || speed_active(c.settings.speed, c.settings.pitch) {
            // A new speed begins with a run of the input.
            if !at.is_multiple_of(TURN) {
                step(&x, &mut at, TURN, &mut silence, &mut speed, &mut out);
            }
            speed.get_or_insert_with(|| SpeedPitch::new(rate, 2)).set(c.settings.speed, c.settings.pitch);
        }
        let last = k + 1 == changes.len();
        while last && at < x.len() / 8 {
            step(&x, &mut at, 1000, &mut silence, &mut speed, &mut out);
        }
        // Back at 1x and passing all on: as if there were none.
        if !speed_active(c.settings.speed, c.settings.pitch) && !last {
            speed = None;
        }
    }
    let mut rest = Vec::new();
    if let Some(s) = silence.as_mut() {
        s.end_of_stream(&mut rest);
    }
    match speed.as_mut() {
        Some(sp) => {
            sp.process(&rest, &mut out);
            sp.end_of_stream(&mut out);
        }
        None => out.extend(rest),
    }
    floats(&out)
}

/// The next of `x`, up to a multiple of `frames`, through silence skipping and speed.
fn step(x: &[u8], at: &mut usize, frames: usize, silence: &mut Option<SilenceSkipper>, speed: &mut Option<SpeedPitch>, out: &mut Vec<u8>) {
    let to = ((*at / frames + 1) * frames).min(x.len() / 8);
    let mut data = x[*at * 8..to * 8].to_vec();
    *at = to;
    if let Some(s) = silence {
        let mut kept = Vec::new();
        s.process(&data, &mut kept);
        data = kept;
    }
    match speed {
        Some(sp) => sp.process(&data, out),
        None => out.extend(data),
    }
}

/// What the output holds when it held `old` and was replaced from output frame `at` on by `new`: the one
/// blended into the other over [`BLEND_US`].
pub fn spliced(old: &[f32], new: &[f32], at: usize, rate: u32) -> Vec<f32> {
    let n = (rate as i64 * BLEND_US / 1_000_000) as usize;
    let mut out = new.to_vec();
    out[..at * 2].copy_from_slice(&old[..at * 2]);
    for k in 0..n.min(old.len() / 2 - at).min(new.len() / 2 - at) {
        for i in [(at + k) * 2, (at + k) * 2 + 1] {
            out[i] = blended(old[i], new[i], k, n);
        }
    }
    out
}

/// What a card taking 16 bits gets of it.
pub fn rounded(music: &[f32]) -> Vec<i16> {
    let mut out = vec![0; music.len()];
    for (k, (d, s)) in out.as_chunks_mut::<2>().0.iter_mut().zip(music.as_chunks::<2>().0).enumerate() {
        Finish::samples_16(s, 2, k as u64, d);
    }
    out
}

/// The first sample of `heard` further than `tolerance` from `want`, or where one ends before the other.
pub fn first_difference(heard: &[i16], want: &[i16], tolerance: i32) -> Option<usize> {
    heard.iter().zip(want).position(|(h, w)| (*h as i32 - *w as i32).abs() > tolerance).or((heard.len() != want.len()).then_some(heard.len().min(want.len())))
}

/// Says where `heard` leaves `want`: the frame, and the samples around it.
pub fn describe(heard: &[i16], want: &[i16], at: usize, rate: u32) -> String {
    let from = at.saturating_sub(6) & !1;
    let to = (at + 6).min(heard.len()).min(want.len());
    format!("at frame {} ({:.4} s) of {} heard, {} wanted: heard {:?}, wanted {:?}", at / 2, at as f64 / 2.0 / rate as f64, heard.len() / 2, want.len() / 2, &heard[from..to.max(from)], &want[from..to.max(from)])
}

/// Frames where a channel jumps: a second difference over `ratio` times the largest of the
/// surrounding 10 ms (a click, a gap's edge, a lost stretch).
pub fn clicks(heard: &[i16], rate: u32, ratio: f64) -> Vec<usize> {
    let w = rate as usize / 100;
    let mut found = Vec::new();
    for c in 0..2 {
        let d2: Vec<i32> = heard.windows(5).skip(c).step_by(2)
            .map(|t| (i32::from(t[4]) - 2 * i32::from(t[2]) + i32::from(t[0])).abs()).collect();
        // Both sides skip the immediate neighbor. The left window has one extra sample.
        let peaks = running_max(&d2, w - 2);
        for k in w..d2.len().saturating_sub(w) {
            let before = d2[k - w].max(peaks[k - w + 1]);
            let around = before.max(peaks[k + 2]).max(1);
            if d2[k] as f64 > ratio * around as f64 {
                found.push(k + 1);
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

/// The largest of each `len` values in a row of `d`: element `i` is that of `d[i..i + len]`. Each block
/// of `len` keeps the largest so far from its start and to its end, so any `len` values in a row are one
/// block's end and the next one's start.
fn running_max(d: &[i32], len: usize) -> Vec<i32> {
    if d.len() < len {
        return Vec::new();
    }
    let mut peaks = d.to_vec();
    for block in peaks.chunks_mut(len) {
        for i in (1..block.len()).rev() {
            block[i - 1] = block[i - 1].max(block[i]);
        }
    }
    peaks.truncate(d.len() + 1 - len);
    // Each suffix is consumed once. Overwrite it as the matching prefix arrives.
    // The first window already holds a whole block.
    for (out, block) in peaks[1..].chunks_mut(len).zip(d.chunks(len).skip(1)) {
        let mut prefix = i32::MIN;
        for (peak, &value) in out.iter_mut().zip(block) {
            prefix = prefix.max(value);
            *peak = (*peak).max(prefix);
        }
    }
    peaks
}

#[test]
fn peaks_match_each_window_across_block_boundaries() {
    let values = [5, 1, 2, 0, 7, 3, 5, 1, 9, 0, 2];
    for len in 1..=values.len() + 1 {
        let expected: Vec<_> = values.windows(len).map(|w| *w.iter().max().unwrap()).collect();
        assert_eq!(running_max(&values, len), expected);
    }
}
