//! Evaluation of the track analysis and the transitions it plans.
//!
//! Synthetic songs with exactly known beats, downbeats, metre, key, vocals and sections, in styles that trip beat
//! trackers (swing, syncopation, half-time, 3/4, drift, beatless intros, detuning). Scored with the MIR metrics
//! (beat and downbeat F-measure at ±70 ms, tempo Acc1/Acc2, key accuracy, MIREX key score) and per mix window:
//! bar-locked, beat-locked on the wrong beat, wrong, or refused (an unsure grid only costs a plainer fade). The
//! tests at the end hold the analysis and the planner to the scores they reach now.

use std::f64::consts::PI;

use super::plan::{at_end, at_start, grid_ok};
use super::structure::camelot;
use super::*;

/// Beat and downbeat tolerance, seconds (the standard ±70 ms).
const TOL: f64 = 0.07;
/// How much music at each end a mix plays over: 16 bars at 128 BPM.
const MIX_S: f64 = 30.0;

/// xorshift64: deterministic, so the scores never flake.
pub struct Rng(pub u64);

impl Rng {
    pub fn bits(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn unit(&mut self) -> f64 {
        (self.bits() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn signed(&mut self) -> f64 {
        self.unit() * 2.0 - 1.0
    }

    pub fn gauss(&mut self) -> f64 {
        let (u1, u2) = (self.unit().max(1e-12), self.unit());
        (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos()
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Style {
    /// Four on the floor, off-beat hats and bass.
    House,
    /// Kick on 1 and 3, snare on 2 and 4, eighth hats.
    Backbeat,
    /// Snare on 3 only: the feel is half the written tempo.
    HalfTime,
    /// Drum and bass: kick on 1 and the and of 3, snare on 2 and 4.
    DnB,
    /// Syncopated kick and bass, ghost notes, sixteenth hats, chord stabs off the beat.
    Funk,
    /// Reggae one-drop: kick and snare on 3 only, the chords skank on every off-beat.
    OneDrop,
    /// 3/4: bass on 1, chords on 2 and 3.
    Waltz,
    /// Piano on every beat, a soft kit.
    Ballad,
    /// Syncopated rock: the kick falls in threes of sixteenths (on 1, the a of 1, the and of 2) and changes
    /// pattern from bar to bar at random, snare on 2 and 4 with ghost notes, bass on the kick.
    Broken,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Layers {
    pub drums: bool,
    pub bass: bool,
    pub chords: bool,
    pub voice: bool,
}

pub const FULL: Layers = Layers { drums: true, bass: true, chords: true, voice: false };
pub const SUNG: Layers = Layers { drums: true, bass: true, chords: true, voice: true };
pub const DRUMS: Layers = Layers { drums: true, bass: false, chords: false, voice: false };
pub const SILENT: Layers = Layers { drums: false, bass: false, chords: false, voice: false };
pub const KEYS: Layers = Layers { drums: false, bass: true, chords: true, voice: false };
pub const KEYS_SUNG: Layers = Layers { drums: false, bass: true, chords: true, voice: true };
/// Chords alone: a breakdown, a coda, the pad before a build.
pub const PADS: Layers = Layers { drums: false, bass: false, chords: true, voice: false };

#[derive(Clone)]
pub struct Song {
    pub name: &'static str,
    pub rate: u32,
    pub style: Style,
    pub meter: usize,
    pub bpm: f64,
    /// Tempo at the last beat, for an accelerando or a band slowing down (0 = steady).
    pub end_bpm: f64,
    /// Slow tempo wander, per cent of the tempo, over a 37 s cycle: a band without a click.
    pub wander_pct: f64,
    /// Per-hit timing spread, ms (standard deviation).
    pub jitter_ms: f64,
    /// Where the off-beat eighth falls, in beats (0.5 straight, 0.62 swung).
    pub swing: f64,
    pub tonic: usize,
    pub minor: bool,
    /// Tuning away from A = 440 Hz, cents.
    pub cents: f64,
    /// Which chord progression (0 or 1).
    pub progression: usize,
    /// (bars, what plays).
    pub sections: Vec<(usize, Layers)>,
    pub lead_silence: f64,
    pub tail_silence: f64,
    /// Seconds of beatless pad before the first bar.
    pub ambient_s: f64,
    pub noise: f64,
    /// Silent sections are true digital silence (no noise floor): a hidden track's gap, which a master leaves
    /// empty. Off for the analysis corpus, whose `silences-128` keeps its noise floor as before.
    pub quiet_gaps: bool,
    pub seed: u64,
}

impl Song {
    pub fn new(name: &'static str, style: Style, bpm: f64, tonic: usize, minor: bool) -> Self {
        Song {
            name,
            rate: 44100,
            style,
            meter: if style == Style::Waltz { 3 } else { 4 },
            bpm,
            end_bpm: 0.0,
            wander_pct: 0.0,
            jitter_ms: 3.0,
            swing: 0.5,
            tonic,
            minor,
            cents: 0.0,
            progression: 0,
            sections: vec![(8, DRUMS), (24, FULL), (16, SUNG), (8, FULL)],
            lead_silence: 0.0,
            tail_silence: 0.0,
            ambient_s: 0.0,
            noise: 0.01,
            quiet_gaps: false,
            seed: 0x2545F4914F6CDD1D,
        }
    }
}

/// What the song really is.
pub struct Truth {
    pub beats: Vec<f64>,
    pub downbeats: Vec<f64>,
    pub meter: usize,
    /// Median tempo over the whole song.
    pub bpm: f64,
    /// Camelot code.
    pub key: i32,
    /// Sung notes, (start, end) seconds.
    pub voice: Vec<(f64, f64)>,
    /// First and last moment of sound.
    pub music: (f64, f64),
    /// Where the intro ends: the first section that brings something in, early in the song (the music's start
    /// when nothing does).
    pub intro_end: f64,
    /// Where the outro starts: the last section that takes something away, late in the song, when there is one.
    pub outro_start: Option<f64>,
    /// Where the arrangement arrives: the first section with drums, bass and chords all playing after one that
    /// lacked some of them, in the first 45 % of the song. None for a song that starts full.
    pub drop: Option<f64>,
    /// Where the ending stops being worth playing: the start of a long silence (6 s or more) followed by no more
    /// than 15 s of music (a hidden track), or else of a closing run of sections without drums that lasts 24 s
    /// or less (a breakdown or coda). None when the song should play to its end.
    pub exit: Option<f64>,
    /// Silent sections inside the music, (start, end) seconds.
    pub gaps: Vec<(f64, f64)>,
}

impl Truth {
    fn beats_in(&self, from: f64, to: f64) -> Vec<f64> {
        self.beats.iter().copied().filter(|t| *t >= from && *t < to).collect()
    }

    fn downbeats_in(&self, from: f64, to: f64) -> Vec<f64> {
        self.downbeats.iter().copied().filter(|t| *t >= from && *t < to).collect()
    }

    /// Music (not a gap) inside `[from, to)`, seconds.
    pub fn music_between(&self, from: f64, to: f64) -> f64 {
        let (from, to) = (from.max(self.music.0), to.min(self.music.1));
        if to <= from {
            return 0.0;
        }
        to - from - self.gaps.iter().map(|(a, b)| (b.min(to) - a.max(from)).max(0.0)).sum::<f64>()
    }

    /// Whether a voice sounds at `t`.
    pub fn sung_at(&self, t: f64) -> bool {
        self.voice.iter().any(|(a, b)| t >= *a && t < *b)
    }
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_unstable_by(f64::total_cmp);
    v[v.len() / 2]
}

/// Median tempo of a run of beat times.
fn median_bpm(beats: &[f64]) -> f64 {
    let mut ibi: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
    let m = median(&mut ibi);
    if m > 0.0 {
        60.0 / m
    } else {
        0.0
    }
}

/// One period of a harmonic waveform, for cheap oscillators.
struct Table(Vec<f32>);

const TABLE: usize = 2048;

impl Table {
    fn new(harmonics: &[f64]) -> Self {
        let peak: f64 = harmonics.iter().map(|a| a.abs()).sum::<f64>().max(1e-9);
        Table(
            (0..TABLE)
                .map(|i| {
                    let ph = 2.0 * PI * i as f64 / TABLE as f64;
                    (harmonics.iter().enumerate().map(|(h, a)| a * ((h + 1) as f64 * ph).sin()).sum::<f64>() / peak) as f32
                })
                .collect(),
        )
    }

    #[inline]
    fn at(&self, phase: f64) -> f32 {
        let p = phase.fract() * TABLE as f64;
        let i = p as usize;
        let f = (p - i as f64) as f32;
        let a = self.0[i % TABLE];
        let b = self.0[(i + 1) % TABLE];
        a + (b - a) * f
    }
}

/// The formant envelope of a sung vowel at `f` Hz.
fn formant(f: f64, vowel: usize) -> f64 {
    const VOWELS: [[f64; 3]; 4] = [[730.0, 1090.0, 2440.0], [570.0, 840.0, 2410.0], [530.0, 1840.0, 2480.0], [300.0, 2200.0, 3000.0]];
    let v = VOWELS[vowel % 4];
    [(v[0], 90.0, 1.0), (v[1], 110.0, 0.6), (v[2], 160.0, 0.35)]
        .iter()
        .map(|(c, bw, g)| g / (1.0 + ((f - c) / bw).powi(2)))
        .sum::<f64>()
        + 0.02
}

struct Mix {
    x: Vec<f32>,
    rate: f64,
    /// Nothing sounds past this sample (the music's end).
    end: usize,
    /// What every note of a kind works out alike at each sample from its start, made once a song: a decay by its
    /// seconds, the voice's vibrato as a factor of its pitch, and the drums' tones.
    decays: Vec<(f64, Vec<f64>)>,
    vibrato: Vec<f64>,
    kick: Vec<f64>,
    snare: Vec<(f64, f64)>,
    hat: Vec<f64>,
}

/// The voice's vibrato: rate Hz, depth cents.
const VIBRATO: (f64, f64) = (5.5, 35.0);

impl Mix {
    fn new(total: usize, rate: f64, end: usize) -> Mix {
        let taus = |s: f64| (0..(s * rate) as usize).map(move |i| i as f64 / rate);
        let mut phase = 0.0;
        let kick = taus(0.45).map(|tau| {
            phase += (48.0 + 110.0 * (-tau / 0.035).exp()) / rate;
            0.9 * (-tau / 0.2).exp() * (2.0 * PI * phase).sin()
        });
        let snare = taus(0.3).map(|tau| ((-tau / 0.09).exp(), 0.4 * (2.0 * PI * 190.0 * tau).sin() * (-tau / 0.05).exp()));
        let hat = taus(0.1).map(|tau| (-tau / 0.025).exp());
        let (kick, snare, hat) = (kick.collect(), snare.collect(), hat.collect());
        Mix { x: vec![0f32; total], rate, end, decays: Vec::new(), vibrato: Vec::new(), kick, snare, hat }
    }

    /// A pitched note from `table`: `env(tau, decay)` shapes it, given the fall over `decay_s` (1 without), and
    /// [`VIBRATO`] wobbles a sung one after 150 ms.
    #[allow(clippy::too_many_arguments, reason = "a note's every parameter, spelled out at each call")]
    fn tone(&mut self, at: f64, len: f64, freq: f64, table: &Table, amp: f64, decay_s: Option<f64>, env: impl Fn(f64, f64) -> f64, sung: bool) {
        let s = (at * self.rate).round().max(0.0) as usize;
        let n = ((len * self.rate) as usize).min(self.end.saturating_sub(s));
        let rate = self.rate;
        let falls = decay_s.map(|over| {
            let known = self.decays.iter().position(|d| d.0 == over).unwrap_or_else(|| {
                self.decays.push((over, Vec::new()));
                self.decays.len() - 1
            });
            let falls = &mut self.decays[known].1;
            falls.extend((falls.len()..n).map(|i| (-(i as f64 / rate) / over).exp()));
            &falls[..]
        });
        if sung {
            let (r, c) = VIBRATO;
            self.vibrato.extend((self.vibrato.len()..n).map(|i| {
                let tau = i as f64 / rate;
                2f64.powf(c / 1200.0 * (2.0 * PI * r * tau).sin() * (tau / 0.15).min(1.0))
            }));
        }
        let mut phase = 0.0;
        for (i, x) in self.x.iter_mut().skip(s).take(n).enumerate() {
            let tau = i as f64 / rate;
            let f = if sung { freq * self.vibrato[i] } else { freq };
            phase += f / rate;
            *x += (amp * env(tau, falls.map_or(1.0, |f| f[i]))) as f32 * table.at(phase);
        }
    }

    fn kick(&mut self, at: f64, vel: f64, rng: &mut Rng) {
        let s = (at * self.rate).round().max(0.0) as usize;
        for (i, tone) in self.kick.iter().enumerate() {
            let k = s + i;
            if k >= self.end {
                break;
            }
            let tau = i as f64 / self.rate;
            let click = if tau < 0.002 { 0.3 * rng.signed() } else { 0.0 };
            self.x[k] += (vel * (tone + click)) as f32;
        }
    }

    fn snare(&mut self, at: f64, vel: f64, rng: &mut Rng) {
        let s = (at * self.rate).round().max(0.0) as usize;
        let mut prev = 0.0;
        for (i, (fall, tone)) in self.snare.iter().enumerate() {
            let k = s + i;
            if k >= self.end {
                break;
            }
            let n = rng.signed();
            let hp = n - prev;
            prev = n;
            let v = 0.35 * hp * fall + tone;
            self.x[k] += (vel * v) as f32;
        }
    }

    fn hat(&mut self, at: f64, vel: f64, rng: &mut Rng) {
        let s = (at * self.rate).round().max(0.0) as usize;
        let (mut p1, mut p2) = (0.0, 0.0);
        for (i, fall) in self.hat.iter().enumerate() {
            let k = s + i;
            if k >= self.end {
                break;
            }
            let n = rng.signed();
            let d1 = n - p1;
            let d2 = d1 - p2;
            (p1, p2) = (n, d1);
            self.x[k] += (vel * 0.12 * d2 * fall) as f32;
        }
    }
}

fn midi_hz(midi: f64, cents: f64) -> f64 {
    440.0 * 2f64.powf((midi - 69.0 + cents / 100.0) / 12.0)
}

/// Drum hits, bass notes and chord placement of one bar, positions in beats.
struct Pattern {
    kick: Vec<(f64, f64)>,
    snare: Vec<(f64, f64)>,
    hat: Vec<(f64, f64)>,
    /// (position, length in beats)
    bass: Vec<(f64, f64)>,
    /// Chord hits (position, length in beats); a pad is one hit per bar.
    chords: Vec<(f64, f64)>,
    piano: bool,
    /// Kicks some bars take instead of `kick`, picked at random; none when every bar is the same.
    other_kick: Vec<(f64, f64)>,
}

fn eighths(on: f64, off: f64) -> Vec<(f64, f64)> {
    (0..8).map(|i| (i as f64 * 0.5, if i % 2 == 0 { on } else { off })).collect()
}

fn pattern(style: Style) -> Pattern {
    let pad = vec![(0.0, 4.0)];
    match style {
        Style::House => Pattern {
            kick: (0..4).map(|b| (b as f64, 1.0)).collect(),
            snare: vec![(1.0, 0.6), (3.0, 0.6)],
            hat: (0..4).map(|b| (b as f64 + 0.5, 0.9)).collect(),
            bass: (0..4).map(|b| (b as f64 + 0.5, 0.4)).collect(),
            chords: pad,
            piano: false,
            other_kick: Vec::new(),
        },
        Style::Backbeat => Pattern {
            kick: vec![(0.0, 1.0), (2.0, 0.9), (2.5, 0.5)],
            snare: vec![(1.0, 1.0), (3.0, 1.0)],
            hat: eighths(0.6, 0.4),
            bass: vec![(0.0, 1.5), (2.0, 1.0), (3.0, 0.9)],
            chords: pad,
            piano: false,
            other_kick: Vec::new(),
        },
        Style::HalfTime => Pattern {
            kick: vec![(0.0, 1.0), (0.75, 0.5), (3.5, 0.4)],
            snare: vec![(2.0, 1.0)],
            hat: eighths(0.6, 0.4),
            bass: vec![(0.0, 1.5), (3.5, 0.5)],
            chords: pad,
            piano: false,
            other_kick: Vec::new(),
        },
        Style::DnB => Pattern {
            kick: vec![(0.0, 1.0), (2.5, 0.8)],
            snare: vec![(1.0, 1.0), (3.0, 1.0)],
            hat: eighths(0.5, 0.35),
            bass: vec![(0.0, 1.5), (2.5, 1.5)],
            chords: pad,
            piano: false,
            other_kick: Vec::new(),
        },
        Style::Funk => Pattern {
            kick: vec![(0.0, 1.0), (0.75, 0.6), (2.5, 0.8)],
            snare: vec![(1.0, 1.0), (3.0, 1.0), (1.75, 0.2), (3.25, 0.2)],
            hat: (0..16).map(|i| (i as f64 * 0.25, if i % 2 == 0 { 0.45 } else { 0.25 })).collect(),
            bass: vec![(0.0, 0.4), (0.75, 0.25), (1.5, 0.4), (2.5, 0.25), (3.25, 0.5)],
            chords: vec![(0.5, 0.25), (1.5, 0.25), (2.25, 0.25), (3.5, 0.25)],
            piano: false,
            other_kick: Vec::new(),
        },
        Style::OneDrop => Pattern {
            kick: vec![(2.0, 1.0)],
            snare: vec![(2.0, 0.7)],
            hat: (0..4).map(|b| (b as f64 + 0.5, 0.35)).collect(),
            bass: vec![(0.0, 0.5), (0.75, 0.5), (1.5, 1.0), (3.0, 0.5)],
            chords: (0..4).map(|b| (b as f64 + 0.5, 0.3)).collect(),
            piano: false,
            other_kick: Vec::new(),
        },
        Style::Waltz => Pattern {
            kick: vec![(0.0, 1.0)],
            snare: vec![(1.0, 0.3), (2.0, 0.3)],
            hat: Vec::new(),
            bass: vec![(0.0, 1.0)],
            chords: vec![(1.0, 0.6), (2.0, 0.6)],
            piano: false,
            other_kick: Vec::new(),
        },
        Style::Ballad => Pattern {
            kick: vec![(0.0, 0.6), (2.0, 0.4)],
            snare: vec![(1.0, 0.3), (3.0, 0.3)],
            hat: Vec::new(),
            bass: vec![(0.0, 2.0), (2.0, 2.0)],
            chords: (0..4).map(|b| (b as f64, 1.0)).collect(),
            piano: true,
            other_kick: Vec::new(),
        },
        Style::Broken => Pattern {
            kick: vec![(0.0, 1.0), (0.75, 0.7), (1.5, 0.8), (2.75, 0.6)],
            snare: vec![(1.0, 1.0), (3.0, 1.0), (2.25, 0.2), (3.75, 0.25)],
            hat: eighths(0.5, 0.3),
            bass: vec![(0.0, 0.5), (0.75, 0.5), (1.5, 0.75), (2.75, 0.5)],
            chords: pad,
            piano: false,
            other_kick: vec![(0.0, 1.0), (1.5, 0.8), (2.25, 0.6), (3.5, 0.7)],
        },
    }
}

/// Chords of a progression as (semitones above the tonic, minor), one per bar.
fn progression(minor: bool, which: usize) -> [(usize, bool); 4] {
    match (minor, which % 2) {
        (false, 0) => [(0, false), (7, false), (9, true), (5, false)], // I V vi IV
        (false, _) => [(0, false), (5, false), (7, false), (0, false)], // I IV V I
        (true, 0) => [(0, true), (8, false), (10, false), (0, true)],  // i VI VII i
        (true, _) => [(0, true), (5, true), (7, false), (0, true)],    // i iv V i
    }
}

impl Song {
    fn tempo_at(&self, x: f64, t: f64) -> f64 {
        let base = if self.end_bpm > 0.0 { self.bpm + (self.end_bpm - self.bpm) * x } else { self.bpm };
        base * (1.0 + self.wander_pct / 100.0 * (2.0 * PI * t / 37.0).sin())
    }

    pub fn truth_beats(&self) -> Vec<f64> {
        let bars: usize = self.sections.iter().map(|s| s.0).sum();
        let n = bars * self.meter;
        let first = self.lead_silence + self.ambient_s + 0.15;
        let mut out = Vec::with_capacity(n + 1);
        let mut t = first;
        for k in 0..=n {
            out.push(t);
            t += 60.0 / self.tempo_at(k as f64 / n as f64, t - first);
        }
        out
    }

    /// Renders the song and says what it is.
    pub fn render(&self) -> (Vec<f32>, Truth) {
        let rate = self.rate as f64;
        let all = self.truth_beats();
        // The last entry is where the next bar would start: the music ends there.
        let music_end = *all.last().unwrap();
        let beats = &all[..all.len() - 1];
        let total = ((music_end + self.tail_silence) * rate) as usize;
        let mut m = Mix::new(total, rate, (music_end * rate) as usize);
        let mut rng = Rng(self.seed);
        let mut hits = Rng(self.seed ^ 0xA5A5_A5A5);
        let p = pattern(self.style);
        let meter = self.meter as f64;
        let chords = progression(self.minor, self.progression);
        let scale: [usize; 7] = if self.minor { [0, 2, 3, 5, 7, 8, 10] } else { [0, 2, 4, 5, 7, 9, 11] };
        let pad = Table::new(&[1.0, 0.45, 0.3, 0.2, 0.12, 0.08]);
        let piano = Table::new(&[1.0, 0.6, 0.35, 0.22, 0.14, 0.09, 0.06]);
        let bass = Table::new(&[1.0, 0.55, 0.3, 0.18, 0.1]);
        // Time of a position in beats from beat `i`, following the (possibly drifting) grid.
        let at = |i: usize, pos: f64| -> f64 {
            let whole = pos.floor() as usize;
            let frac = pos - pos.floor();
            let k = (i + whole).min(all.len() - 2);
            all[k] + frac * (all[k + 1] - all[k])
        };
        let swing = |pos: f64| -> f64 {
            let f = pos - pos.floor();
            if (f - 0.5).abs() < 1e-9 {
                pos.floor() + self.swing
            } else {
                pos
            }
        };
        let jitter = self.jitter_ms / 1000.0;

        // Ambient intro: a slow swell of the tonic chord, no pulse at all.
        if self.ambient_s > 0.0 {
            let (root, mi) = chords[0];
            let start = self.lead_silence;
            let len = self.ambient_s + 1.0;
            for (j, iv) in [0, if mi { 3 } else { 4 }, 7, 12].iter().enumerate() {
                let f = midi_hz((48 + self.tonic + root + iv + if j > 0 { 12 } else { 0 }) as f64, self.cents);
                let swell = self.ambient_s;
                m.tone(start, len, f, &pad, 0.07, None, |tau, _| (tau / (0.4 * swell)).min(1.0) * (0.75 + 0.25 * (2.0 * PI * tau / 7.3).sin()), false);
            }
        }

        let mut voice = Vec::new();
        let mut bar = 0usize;
        let mut melody = 7usize; // scale index into two octaves
        for (bars, layers) in &self.sections {
            for _ in 0..*bars {
                let b0 = bar * self.meter;
                let (root, mi) = chords[bar % 4];
                let root_pc = self.tonic + root;
                let bar_len = beats.get(b0 + self.meter).copied().unwrap_or(music_end) - beats[b0];
                if layers.drums {
                    let kick = if !p.other_kick.is_empty() && rng.unit() < 0.4 { &p.other_kick } else { &p.kick };
                    for &(pos, v) in kick {
                        m.kick(at(b0, pos) + jitter * hits.gauss(), v, &mut rng);
                    }
                    for &(pos, v) in &p.snare {
                        m.snare(at(b0, pos) + jitter * hits.gauss(), 0.8 * v, &mut rng);
                    }
                    for &(pos, v) in &p.hat {
                        m.hat(at(b0, swing(pos)) + jitter * hits.gauss(), v, &mut rng);
                    }
                }
                if layers.bass {
                    for &(pos, len) in &p.bass {
                        let t = at(b0, swing(pos)) + jitter * hits.gauss();
                        let dur = len * bar_len / meter;
                        let f = midi_hz((36 + root_pc) as f64, self.cents);
                        m.tone(t, dur, f, &bass, 0.28, Some(0.6), |tau, fall| (tau / 0.005).min(1.0) * fall * ((dur - tau) / 0.03).clamp(0.0, 1.0), false);
                    }
                }
                if layers.chords {
                    let third = if mi { 3 } else { 4 };
                    let notes = [48 + root_pc, 60 + root_pc + third, 60 + root_pc + 7, 72 + root_pc];
                    for &(pos, len) in &p.chords {
                        let t = at(b0, swing(pos)) + jitter * hits.gauss();
                        let pad_bar = len >= meter;
                        let dur = if pad_bar { bar_len } else { len * bar_len / meter + if p.piano { 0.8 } else { 0.0 } };
                        for &n in &notes {
                            let f = midi_hz(n as f64, self.cents);
                            if p.piano {
                                m.tone(t, dur, f, &piano, 0.06, Some(0.9), |tau, fall| (tau / 0.003).min(1.0) * fall, false);
                            } else if pad_bar {
                                m.tone(t, dur, f, &pad, 0.045, None, |tau, _| (tau / 0.04).min(1.0) * ((dur - tau) / 0.06).clamp(0.0, 1.0), false);
                            } else {
                                m.tone(t, dur, f, &pad, 0.07, Some(0.12), |tau, fall| (tau / 0.004).min(1.0) * fall, false);
                            }
                        }
                    }
                }
                // A sung line: three bars of every four, notes of one or two beats wandering the scale.
                if layers.voice && bar % 4 != 3 {
                    let mut pos = 0.0;
                    while pos < meter - 0.01 {
                        let len = if rng.unit() < 0.5 || pos + 2.0 > meter { 1.0 } else { 2.0 };
                        let step = (rng.unit() * 5.0) as i64 - 2;
                        melody = (melody as i64 + step).clamp(3, 12) as usize;
                        let midi = 60 + self.tonic % 12 + scale[melody % 7] + 12 * (melody / 7) - 12;
                        let f0 = midi_hz(midi as f64, self.cents);
                        let vowel = (rng.unit() * 4.0) as usize;
                        let harm: Vec<f64> = (1..=24).take_while(|h| *h as f64 * f0 < 5000.0).map(|h| formant(h as f64 * f0, vowel) / h as f64).collect();
                        let table = Table::new(&harm);
                        let t = at(b0, pos) + 0.02;
                        let dur = len * bar_len / meter - 0.04;
                        m.tone(t, dur, f0, &table, 0.12, None, |tau, _| (tau / 0.06).min(1.0) * ((dur - tau) / 0.08).clamp(0.0, 1.0), true);
                        voice.push((t, t + dur));
                        pos += len;
                    }
                }
                bar += 1;
            }
        }
        // Where each section starts and ends, and what plays in it.
        let mut spans: Vec<(f64, f64, Layers)> = Vec::new();
        let mut b = 0;
        for (bars, l) in &self.sections {
            spans.push((all[b * self.meter], all[(b + bars) * self.meter], *l));
            b += bars;
        }
        let silent = |l: &Layers| !(l.drums || l.bass || l.chords || l.voice);
        if self.noise > 0.0 {
            let (a, b) = ((self.lead_silence * rate) as usize, m.end.min(total));
            for (k, v) in m.x[a..b].iter_mut().enumerate() {
                let n = self.noise * rng.signed();
                if self.quiet_gaps {
                    let t = (a + k) as f64 / rate;
                    if spans.iter().any(|(s0, s1, l)| silent(l) && t >= *s0 && t < *s1) {
                        continue;
                    }
                }
                *v += n as f32;
            }
        }
        let peak = m.x.iter().fold(0f32, |p, v| p.max(v.abs())).max(1e-9);
        let x: Vec<f32> = m.x.iter().map(|v| v * 0.8 / peak).collect();

        // Structure. The intro ends at the first section that brings something in (drums, bass, chords or a
        // voice) within the first 40 % of the song, or where the beat starts after a beatless opening; the
        // outro starts at the last section that takes something away in the second half. A song that never
        // changes has neither: its intro "ends" where it starts, and any 8-bar line will do as an outro.
        let mask = |l: &Layers| [l.drums, l.bass, l.chords, l.voice];
        let adds = |a: &Layers, b: &Layers| mask(a).iter().zip(mask(b)).any(|(x, y)| !x && y);
        let mut starts = Vec::new();
        let mut b = 0;
        for (bars, l) in &self.sections {
            starts.push((beats[b * self.meter], *l));
            b += bars;
        }
        let music0 = self.lead_silence;
        let len = music_end - music0;
        let intro_end = if self.ambient_s > 0.0 {
            beats[0]
        } else {
            starts.windows(2).find(|w| adds(&w[0].1, &w[1].1) && w[1].0 - music0 <= 0.4 * len).map_or(music0, |w| w[1].0)
        };
        let outro_start = starts.windows(2).rev().find(|w| adds(&w[1].1, &w[0].1) && w[1].0 - music0 >= 0.5 * len).map(|w| w[1].0);
        let full = |l: &Layers| l.drums && l.bass && l.chords;
        let drop = spans
            .iter()
            .enumerate()
            .find(|(i, (s0, _, l))| {
                let before_full = if *i == 0 { self.ambient_s <= 0.0 } else { full(&spans[i - 1].2) };
                full(l) && !before_full && s0 - music0 <= 0.45 * len && (*i > 0 || self.ambient_s > 0.0)
            })
            .map(|(_, (s0, _, _))| *s0);
        let gaps: Vec<(f64, f64)> = spans.iter().filter(|(_, _, l)| silent(l)).map(|(a, b, _)| (*a, *b)).collect();
        let music_after = |t: f64| spans.iter().filter(|(_, _, l)| !silent(l)).map(|(a, b, _)| (b - a.max(t)).max(0.0)).sum::<f64>();
        let gap_exit = gaps.iter().rev().find(|(a, b)| b - a >= 6.0 && music_after(*b) <= 15.0).map(|(a, _)| *a);
        let breakdown = {
            let mut i = spans.len();
            while i > 0 && !spans[i - 1].2.drums && !silent(&spans[i - 1].2) {
                i -= 1;
            }
            (i < spans.len() && i > 0 && spans[i - 1].2.drums && music_end - spans[i].0 <= 24.0).then(|| spans[i].0)
        };
        let exit = gap_exit.or(breakdown);
        let downbeats = beats.iter().step_by(self.meter).copied().collect();
        let truth = Truth {
            beats: beats.to_vec(),
            downbeats,
            meter: self.meter,
            bpm: median_bpm(beats),
            key: camelot(self.tonic % 12, self.minor),
            voice,
            music: (music0, music_end),
            intro_end,
            outro_start,
            drop,
            exit,
            gaps,
        };
        (x, truth)
    }
}

/// The songs the harness scores.
pub fn corpus() -> Vec<Song> {
    let only = std::env::var("NORI_EVAL_ONLY").unwrap_or_default();
    let all = corpus_all();
    all.into_iter().filter(|s| only.is_empty() || only.split(",").any(|o| s.name.starts_with(o))).collect()
}

pub fn corpus_all() -> Vec<Song> {
    let s = Song::new;
    vec![
        Song { sections: vec![(16, DRUMS), (16, FULL), (16, SUNG), (16, FULL), (16, DRUMS)], ..s("house-124", Style::House, 124.0, 9, true) },
        Song { swing: 0.62, sections: vec![(4, FULL), (16, SUNG), (8, FULL), (16, SUNG), (8, SUNG)], ..s("pop-swing-96", Style::Backbeat, 96.0, 2, false) },
        Song { wander_pct: 2.0, jitter_ms: 12.0, progression: 1, sections: vec![(4, FULL), (24, SUNG), (16, FULL), (24, SUNG), (8, FULL)], ..s("band-drift-118", Style::Backbeat, 118.0, 4, false) },
        Song { end_bpm: 88.0, jitter_ms: 15.0, sections: vec![(8, FULL), (24, SUNG), (24, FULL), (8, SUNG)], ..s("band-slows-96", Style::Backbeat, 96.0, 6, true) },
        Song { end_bpm: 132.0, progression: 1, sections: vec![(8, FULL), (48, FULL), (8, FULL)], ..s("accelerando-100", Style::Backbeat, 100.0, 7, false) },
        Song { sections: vec![(8, DRUMS), (32, FULL), (16, FULL), (8, DRUMS)], ..s("halftime-140", Style::HalfTime, 140.0, 5, true) },
        Song { progression: 1, sections: vec![(16, DRUMS), (48, FULL), (16, FULL), (16, DRUMS)], ..s("dnb-174", Style::DnB, 174.0, 0, true) },
        Song { swing: 0.5, sections: vec![(4, FULL), (32, FULL), (16, FULL)], ..s("funk-104", Style::Funk, 104.0, 10, false) },
        Song { sections: vec![(4, FULL), (16, SUNG), (16, FULL), (8, FULL)], ..s("one-drop-75", Style::OneDrop, 75.0, 9, false) },
        Song { sections: vec![(8, FULL), (32, FULL), (16, FULL), (8, FULL)], ..s("waltz-150", Style::Waltz, 150.0, 5, false) },
        Song { ambient_s: 45.0, sections: vec![(32, FULL), (16, SUNG), (16, FULL), (16, DRUMS)], ..s("ambient-intro-122", Style::House, 122.0, 3, false) },
        Song {
            lead_silence: 3.0,
            tail_silence: 6.0,
            sections: vec![(16, FULL), (24, FULL), (2, SILENT), (24, FULL), (8, DRUMS)],
            ..s("silences-128", Style::House, 128.0, 11, true)
        },
        Song { jitter_ms: 8.0, sections: vec![(8, KEYS_SUNG), (16, SUNG), (16, SUNG), (8, KEYS)], ..s("ballad-72", Style::Ballad, 72.0, 0, false) },
        Song { cents: 38.0, progression: 1, sections: vec![(16, DRUMS), (48, FULL), (16, DRUMS)], ..s("techno-detuned-130", Style::House, 130.0, 7, true) },
        Song { cents: -30.0, sections: vec![(4, FULL), (32, FULL), (16, SUNG), (8, FULL)], ..s("rock-detuned-140", Style::Backbeat, 140.0, 9, false) },
        Song { swing: 0.66, jitter_ms: 10.0, progression: 1, sections: vec![(4, KEYS), (24, SUNG), (24, FULL), (8, FULL)], ..s("shuffle-84", Style::Backbeat, 84.0, 2, true) },
        Song { swing: 0.58, sections: vec![(8, DRUMS), (32, FULL), (16, SUNG), (8, FULL)], ..s("broken-128", Style::Broken, 128.0, 4, true) },
        Song { jitter_ms: 8.0, sections: vec![(4, DRUMS), (24, SUNG), (16, FULL), (8, FULL)], ..s("broken-band-126", Style::Broken, 126.0, 9, false) },
    ]
}

/// Beat F-measure at ±70 ms: each reference beat matches at most one estimate. 1 when both are empty.
pub fn f_measure(reference: &[f64], estimate: &[f64]) -> f64 {
    if reference.is_empty() && estimate.is_empty() {
        return 1.0;
    }
    if reference.is_empty() || estimate.is_empty() {
        return 0.0;
    }
    let mut hits = 0usize;
    let mut j = 0usize;
    for r in reference {
        while j < estimate.len() && estimate[j] < r - TOL {
            j += 1;
        }
        if j < estimate.len() && (estimate[j] - r).abs() <= TOL {
            hits += 1;
            j += 1;
        }
    }
    let p = hits as f64 / estimate.len() as f64;
    let r = hits as f64 / reference.len() as f64;
    if p + r == 0.0 {
        0.0
    } else {
        2.0 * p * r / (p + r)
    }
}

pub fn acc1(est: f64, reference: f64) -> bool {
    reference > 0.0 && (est / reference - 1.0).abs() <= 0.04
}

pub fn acc2(est: f64, reference: f64) -> bool {
    [1.0, 2.0, 0.5, 3.0, 1.0 / 3.0].iter().any(|k| acc1(est, reference * k))
}

/// Camelot code back to (tonic pitch class, minor).
fn tonic_of(code: i32) -> Option<(usize, bool)> {
    (0..12).flat_map(|t| [(t, false), (t, true)]).find(|(t, m)| camelot(*t, *m) == code)
}

/// MIREX key score: 1 same key, 0.5 a fifth away in the same mode, 0.3 relative, 0.2 parallel, else 0.
pub fn mirex_key(est: i32, reference: i32) -> f64 {
    let (Some((te, me)), Some((tr, mr))) = (tonic_of(est), tonic_of(reference)) else { return 0.0 };
    if te == tr && me == mr {
        1.0
    } else if me == mr && ((te + 12 - tr) % 12 == 7 || (tr + 12 - te) % 12 == 7) {
        0.5
    } else if me != mr && ((!mr && te == (tr + 9) % 12) || (mr && te == (tr + 3) % 12)) {
        0.3
    } else if te == tr {
        0.2
    } else {
        0.0
    }
}

/// Beats per bar the analysis claims for a track.
pub fn bar_beats(t: &TrackAnalysis) -> i64 {
    super::plan::bar_beats(t)
}

/// The grid of `t` (as the planner would see it) over `[from, to)`: beats and downbeats.
pub fn grid(t: &TrackAnalysis, from: f64, to: f64) -> (Vec<f64>, Vec<f64>) {
    if !(t.bpm > 0.0 && t.bpm.is_finite()) {
        return (Vec::new(), Vec::new());
    }
    let period = 60.0 / t.bpm;
    let offset = t.beat_offset_ms / 1000.0;
    let bpb = bar_beats(t);
    let first = ((from - offset) / period).ceil() as i64;
    let (mut beats, mut downs) = (Vec::new(), Vec::new());
    let mut n = first;
    loop {
        let b = offset + n as f64 * period;
        if b >= to {
            break;
        }
        beats.push(b);
        if n.rem_euclid(bpb) == t.downbeat_phase.rem_euclid(bpb as i32) as i64 {
            downs.push(b);
        }
        n += 1;
    }
    (beats, downs)
}

/// How one mix window came out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    /// Trusted, and beats and downbeats are right: a clean beat-matched mix.
    BarLocked,
    /// Trusted, beats right, the bar starts on the wrong beat.
    WrongBar,
    /// Trusted and wrong: a train wreck.
    Wrong,
    /// Not trusted: the planner falls back to a fade. Right or wrong, it costs only the mix.
    Refused,
}

#[derive(Clone, Copy, Debug)]
pub struct WindowScore {
    pub beat_f: f64,
    pub downbeat_f: f64,
    pub acc1: bool,
    pub acc2: bool,
    pub outcome: Outcome,
    /// Whether the grid is right, trusted or not.
    pub right: bool,
}

/// Beat F-measure at the annotated metrical level or at half or double of it, on the beat (never off it): a grid
/// at half or double tempo still lines two songs up, because the planner folds tempos by octaves.
pub fn metrical_f(reference: &[f64], estimate: &[f64]) -> f64 {
    let half_a: Vec<f64> = reference.iter().step_by(2).copied().collect();
    let half_b: Vec<f64> = reference.iter().skip(1).step_by(2).copied().collect();
    let mut double: Vec<f64> = reference.windows(2).flat_map(|w| [w[0], 0.5 * (w[0] + w[1])]).collect();
    double.extend(reference.last());
    [reference, &half_a, &half_b, &double].iter().map(|r| f_measure(r, estimate)).fold(0.0, f64::max)
}

/// Share of `estimate` within the tolerance of some reference time: a claimed downbeat must be a real one.
pub fn precision(reference: &[f64], estimate: &[f64]) -> f64 {
    if estimate.is_empty() {
        return 0.0;
    }
    estimate.iter().filter(|e| reference.iter().any(|r| (*e - r).abs() <= TOL)).count() as f64 / estimate.len() as f64
}

pub fn score_window(t: &TrackAnalysis, beats: Option<&[crate::types::Beat]>, truth: &Truth, from: f64, to: f64) -> Option<WindowScore> {
    let rb = truth.beats_in(from, to);
    if rb.len() < 8 {
        return None;
    }
    // Only where the song has beats: a grid carried on through a ringing last chord is not wrong.
    let half = 30.0 / median_bpm(&rb).max(1.0);
    let (lo, hi) = (from.max(rb[0] - half), to.min(rb[rb.len() - 1] + half));
    // An end gridded by its beats is mixed on them, as cleaned.
    let (eb, ed) = match beats.and_then(crate::automix::curve::Curve::of) {
        Some(c) => {
            let on: Vec<_> = c.points.iter().filter(|p| (lo..=hi).contains(&(p.heard_ms / 1000.0))).collect();
            (on.iter().map(|p| p.heard_ms / 1000.0).collect(), on.iter().filter(|p| p.downbeat).map(|p| p.heard_ms / 1000.0).collect())
        }
        None => grid(t, lo, hi),
    };
    let rd = truth.downbeats_in(from, to);
    let beat_f = f_measure(&rb, &eb);
    let downbeat_f = f_measure(&rd, &ed);
    let local = median_bpm(&rb);
    let right_beats = metrical_f(&rb, &eb) >= 0.9;
    let right = right_beats && precision(&rd, &ed) >= 0.9;
    let outcome = if !grid_ok(t) {
        Outcome::Refused
    } else if right {
        Outcome::BarLocked
    } else if right_beats {
        Outcome::WrongBar
    } else {
        Outcome::Wrong
    };
    Some(WindowScore { beat_f, downbeat_f, acc1: acc1(t.bpm, local), acc2: acc2(t.bpm, local), outcome, right })
}

/// Everything measured on one song.
pub struct SongScore {
    /// F of the tracked beats, and of the whole-song grid, after the first 5 s of music.
    pub tracked_f: f64,
    pub grid_f: f64,
    pub acc1: bool,
    pub acc2: bool,
    pub intro: Option<WindowScore>,
    pub outro: Option<WindowScore>,
    pub key_ok: Option<bool>,
    pub key_mirex: Option<f64>,
    /// At most one step from the true key on the Camelot wheel (relative or a fifth away): what the planner
    /// treats as compatible anyway. A key further off can make it refuse a good pair or blend a clashing one.
    pub key_near: Option<bool>,
    /// (sung, the singing found holds every sung note, or none is found in a song not sung).
    pub vocal: (bool, bool),
    pub intro_cue_ok: Option<bool>,
    pub outro_cue_ok: Option<bool>,
    pub meter_ok: bool,
}

pub fn score(a: &Analysis, truth: &Truth, with_key: bool) -> SongScore {
    let t = &a.track;
    let music = (t.silence_start_ms as f64 / 1000.0, t.silence_end_ms as f64 / 1000.0);
    let from = truth.beats.first().copied().unwrap_or(0.0).max(truth.music.0) + 5.0;
    let rb = truth.beats_in(from, f64::MAX);
    let tracked: Vec<f64> = a.tempo.beats.iter().copied().filter(|b| *b >= from).collect();
    let (gb, _) = grid(t, from, truth.music.1 + 1.0);
    let (intro_t, intro_by) = at_start(t);
    let (outro_t, outro_by, _) = at_end(t);
    let by_beats = |g: plan::Gridded, beats| (g == plan::Gridded::Beats).then_some(beats);
    let first_beat = truth.beats.first().copied().unwrap_or(truth.music.0);
    // A grid that holds over a run of its end only is mixed inside the run, so it is scored there.
    let within = |(from, to): (f64, f64), (a, b): (i64, i64)| if b > 0 { (from.max(a as f64 / 1000.0), to.min(b as f64 / 1000.0)) } else { (from, to) };
    let (i0, i1) = within((first_beat.max(music.0), first_beat.max(music.0) + MIX_S), (intro_t.intro_grid_from_ms, intro_t.intro_grid_to_ms));
    let (o0, o1) = within((music.1 - MIX_S, music.1), (outro_t.outro_grid_from_ms, outro_t.outro_grid_to_ms));
    let intro = score_window(&intro_t, by_beats(intro_by, &t.intro_beats[..]), truth, i0, i1);
    let outro = score_window(&outro_t, by_beats(outro_by, &t.outro_beats[..]), truth, o0, o1);
    let beat = 60.0 / truth.bpm.max(1.0);
    let intro_cue_ok = Some((t.intro_end_ms as f64 / 1000.0 - truth.intro_end).abs() <= beat);
    let outro_cue = t.outro_start_ms as f64 / 1000.0;
    let outro_cue_ok = Some(match truth.outro_start {
        Some(o) => (outro_cue - o).abs() <= beat,
        // A steady ending: any 8-bar line will do.
        None => truth
            .downbeats
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 8 == 0)
            .any(|(_, d)| (outro_cue - d).abs() <= beat),
    });
    // The singing found must hold every sung note, to a bar: a mix laid over a note it missed is two voices.
    let bar = truth.meter as f64 * beat;
    let notes = truth.voice.first().zip(truth.voice.last()).map(|(f, l)| (f.0, l.1));
    let span = (t.vocal_end_ms > 0).then_some((t.vocal_start_ms as f64 / 1000.0, t.vocal_end_ms as f64 / 1000.0));
    let vocal = (notes.is_some(), match (notes, span) {
        (Some(n), Some(s)) => s.0 <= n.0 + bar && s.1 >= n.1 - bar,
        (None, None) => true,
        _ => false,
    });
    SongScore {
        tracked_f: f_measure(&rb, &tracked),
        grid_f: f_measure(&rb, &gb),
        acc1: acc1(t.bpm, truth.bpm),
        acc2: acc2(t.bpm, truth.bpm),
        intro,
        outro,
        key_ok: with_key.then_some(t.key == truth.key),
        key_mirex: with_key.then(|| mirex_key(t.key, truth.key)),
        key_near: with_key.then(|| structure::key_distance(t.key, truth.key).is_some_and(|d| d <= 1)),
        vocal,
        intro_cue_ok,
        outro_cue_ok,
        meter_ok: bar_beats(t) == truth.meter as i64,
    }
}

/// What the scores of a corpus add up to.
#[derive(Debug, Default)]
pub struct Totals {
    pub songs: usize,
    pub tracked_f: f64,
    pub grid_f: f64,
    pub acc1: usize,
    pub acc2: usize,
    pub windows: usize,
    pub window_f: f64,
    pub window_db_f: f64,
    pub window_acc1: usize,
    pub window_acc2: usize,
    pub bar_locked: usize,
    pub wrong_bar: usize,
    pub wrong: usize,
    pub refused: usize,
    pub keys: usize,
    pub key_ok: usize,
    pub key_mirex: f64,
    pub key_near: usize,
    /// Sung songs, those whose singing found holds every note, and songs not sung given singing.
    pub sung: usize,
    pub sung_held: usize,
    pub vocal_false_alarm: usize,
    pub cues: usize,
    pub cue_ok: usize,
    pub meter_ok: usize,
}

pub fn totals(scores: &[SongScore]) -> Totals {
    let mut tot = Totals::default();
    for s in scores {
        tot.songs += 1;
        tot.tracked_f += s.tracked_f;
        tot.grid_f += s.grid_f;
        tot.acc1 += s.acc1 as usize;
        tot.acc2 += s.acc2 as usize;
        tot.meter_ok += s.meter_ok as usize;
        for w in [&s.intro, &s.outro].into_iter().flatten() {
            tot.windows += 1;
            tot.window_f += w.beat_f;
            tot.window_db_f += w.downbeat_f;
            tot.window_acc1 += w.acc1 as usize;
            tot.window_acc2 += w.acc2 as usize;
            match w.outcome {
                Outcome::BarLocked => tot.bar_locked += 1,
                Outcome::WrongBar => tot.wrong_bar += 1,
                Outcome::Wrong => tot.wrong += 1,
                Outcome::Refused => tot.refused += 1,
            }
        }
        if let (Some(ok), Some(m)) = (s.key_ok, s.key_mirex) {
            tot.keys += 1;
            tot.key_ok += ok as usize;
            tot.key_mirex += m;
            tot.key_near += s.key_near.unwrap_or(false) as usize;
        }
        let (sung, ok) = s.vocal;
        tot.sung += sung as usize;
        tot.sung_held += (sung && ok) as usize;
        tot.vocal_false_alarm += (!sung && !ok) as usize;
        for c in [s.intro_cue_ok, s.outro_cue_ok].into_iter().flatten() {
            tot.cues += 1;
            tot.cue_ok += c as usize;
        }
    }
    tot
}

/// `f` over `items` on a few threads, in order.
fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    on_threads(items, std::thread::available_parallelism().map_or(4, |n| n.get().min(6)), f)
}

/// `f` over `items` on up to `threads` threads, in order.
pub(super) fn on_threads<T: Sync, R: Send>(items: &[T], threads: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let done: Vec<_> = items.iter().map(|_| std::sync::Mutex::new(None)).collect();
    share_out(items.len(), threads, &|k| *done[k].lock().unwrap() = Some(f(&items[k])));
    done.into_iter().map(|d| d.into_inner().unwrap().unwrap()).collect()
}

/// Compile the scoped thread loop once for all callbacks.
fn share_out(n: usize, threads: usize, one: &(dyn Fn(usize) + Sync)) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads.min(n) {
            scope.spawn(|| loop {
                let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if k >= n {
                    break;
                }
                one(k);
            });
        }
    });
}

struct Recording {
    result: (Analysis, Truth),
    audio: Option<Vec<f32>>,
}

/// Every harness song, each rendered and analyzed when first asked for: a test of one song waits for no other.
fn recording(name: &str) -> &'static Recording {
    type All = Vec<(Song, std::sync::OnceLock<Recording>)>;
    static ALL: std::sync::OnceLock<All> = std::sync::OnceLock::new();
    let all = ALL.get_or_init(|| harness_songs().into_iter().map(|song| (song, Default::default())).collect());
    let (song, made) = all.iter().find(|(song, _)| song.name == name).unwrap_or_else(|| panic!("no song {name}"));
    made.get_or_init(|| {
        let (x, truth) = song.render();
        let result = (analyse(song.name, &x, song.rate), truth);
        let audio = mix_pairs().iter().any(|&(a, b)| a == name || b == name).then_some(x);
        Recording { result, audio }
    })
}

/// The corpus first, so most samples are freed before those of the mixed songs are kept.
fn harness_songs() -> Vec<Song> {
    corpus_all().into_iter().chain(mix_songs()).collect()
}

/// Analyzes the songs called `names` side by side, before a test reads them one by one.
fn analyse_ahead(names: impl IntoIterator<Item = &'static str>) {
    par_map(&names.into_iter().collect::<Vec<_>>(), |name| {
        recording(name);
    });
}

#[cfg(test)]
fn analyse_all_ahead() {
    analyse_ahead(harness_songs().iter().map(|song| song.name));
}

/// A harness song (of the corpus or [`mix_songs`]), rendered and analyzed once per process.
pub fn analysed(name: &str) -> &'static (Analysis, Truth) {
    &recording(name).result
}

/// Scores `songs`.
pub fn run_corpus(songs: &[Song]) -> Vec<SongScore> {
    analyse_ahead(songs.iter().map(|song| song.name));
    songs
        .iter()
        .map(|song| {
            let (a, truth) = analysed(song.name);
            score(a, truth, true)
        })
        .collect()
}

// ---- Transitions ------------------------------------------------------------------------------------------------
//
// Pairs of synthetic songs analysed and planned as the app does, each plan scored against the truth: drop hit,
// dip or skip; swap on a bar and phrase line; music skipped; dead air and coda before the mix; and how long two
// voices compete (deck levels measured through the real mixer).
//
// `cargo test --release -p nori-mix transition_eval -- --ignored --nocapture`

/// The songs the transition harness mixes, besides some of the analysis corpus.
pub fn mix_songs() -> Vec<Song> {
    let s = Song::new;
    vec![
        // A DJ-friendly ending: a sung last chorus, the groove, eight bars of drums.
        Song { sections: vec![(8, DRUMS), (24, FULL), (16, SUNG), (8, FULL), (8, DRUMS)], ..s("house-outro-124", Style::House, 124.0, 9, true) },
        // Sixteen bars of drums before the arrangement arrives: longer than a 16 s mix.
        Song { sections: vec![(16, DRUMS), (24, FULL), (16, SUNG), (16, FULL)], ..s("long-intro-124", Style::House, 124.0, 4, true) },
        // A pad, then drums, then the drop: the drums coming in are not yet the arrangement.
        Song { progression: 1, sections: vec![(8, PADS), (8, DRUMS), (24, FULL), (16, SUNG), (8, FULL)], ..s("build-drop-126", Style::House, 126.0, 9, true) },
        Song { sections: vec![(4, DRUMS), (28, FULL), (16, SUNG), (8, FULL)], ..s("short-intro-124", Style::House, 124.0, 2, true) },
        // Sung to the very end, and a song that is sung from its first bar.
        Song { sections: vec![(4, FULL), (24, SUNG), (16, FULL), (16, SUNG)], ..s("sung-end-120", Style::Backbeat, 120.0, 0, false) },
        Song { progression: 1, sections: vec![(16, SUNG), (16, FULL), (24, SUNG)], ..s("sung-cold-120", Style::Backbeat, 120.0, 7, false) },
        // A sung intro over keys, then the band.
        Song { sections: vec![(8, KEYS_SUNG), (24, SUNG), (16, FULL), (8, FULL)], ..s("sung-intro-122", Style::Backbeat, 122.0, 5, false) },
        // The last chorus, then four bars of pads: an ending not worth playing through.
        Song { sections: vec![(8, DRUMS), (32, FULL), (16, SUNG), (8, FULL), (4, PADS)], ..s("coda-126", Style::House, 126.0, 11, true) },
        // The band drops out for a sung coda over keys: the bass stays, the beat goes.
        Song { sections: vec![(4, FULL), (24, SUNG), (16, FULL), (8, SUNG), (4, KEYS_SUNG)], ..s("keys-coda-120", Style::Backbeat, 120.0, 2, false) },
        // A hidden track: the song, 20 bars of silence (37.5 s), four bars of drums.
        Song {
            quiet_gaps: true,
            sections: vec![(8, DRUMS), (32, FULL), (16, SUNG), (8, FULL), (20, SILENT), (4, DRUMS)],
            ..s("hidden-128", Style::House, 128.0, 7, true)
        },
        // The same with 16 bars after the silence: too much music to skip, so it has to be played.
        Song {
            quiet_gaps: true,
            sections: vec![(8, DRUMS), (32, FULL), (16, SUNG), (8, FULL), (20, SILENT), (16, FULL)],
            ..s("hidden-long-128", Style::House, 128.0, 7, true)
        },
        // Silence the file carries at the ends: 24 s after the music, 8 s before the next.
        Song { tail_silence: 24.0, sections: vec![(8, FULL), (32, FULL), (8, DRUMS)], ..s("tail-silence-128", Style::House, 128.0, 0, false) },
        Song { lead_silence: 8.0, sections: vec![(4, DRUMS), (32, FULL), (8, FULL)], ..s("lead-silence-128", Style::House, 128.0, 7, false) },
        // Twelve bars of pads after the last chorus (23 s): a coda the end's grid must not be measured over.
        Song { sections: vec![(8, DRUMS), (32, FULL), (16, SUNG), (8, FULL), (12, PADS)], ..s("long-coda-124", Style::Backbeat, 124.0, 5, false) },
        // A breakdown on pads and the last drop after it, 16 bars before the end: where a double drop lands.
        Song { sections: vec![(8, DRUMS), (32, FULL), (8, PADS), (8, FULL), (8, DRUMS)], ..s("breakdown-124", Style::House, 124.0, 4, true) },
    ]
}

/// (outgoing, incoming) by name, from `mix_songs` and the analysis corpus.
pub fn mix_pairs() -> Vec<(&'static str, &'static str)> {
    vec![
        ("house-outro-124", "long-intro-124"),
        ("house-outro-124", "build-drop-126"),
        ("house-outro-124", "short-intro-124"),
        ("sung-end-120", "sung-cold-120"),
        ("sung-end-120", "sung-intro-122"),
        ("coda-126", "long-intro-124"),
        ("coda-126", "short-intro-124"),
        ("keys-coda-120", "short-intro-124"),
        ("hidden-128", "short-intro-124"),
        ("hidden-long-128", "short-intro-124"),
        ("tail-silence-128", "lead-silence-128"),
        ("house-124", "techno-detuned-130"),
        ("techno-detuned-130", "dnb-174"),
        ("pop-swing-96", "shuffle-84"),
        ("rock-detuned-140", "halftime-140"),
        ("breakdown-124", "long-intro-124"),
    ]
}

/// The level of one deck's voice band through a transition, every 50 ms of wall time: the real mixer run with
/// three tones across the band (500 Hz, 1 kHz, 2 kHz, equal power) on that deck and nothing on the other.
pub(super) fn deck_level(plan: &crate::types::TransitionPlan, outgoing: bool) -> Vec<f64> {
    const RATE: u32 = 16_000;
    let mut m = mixer::Mixer::new(RATE, 1);
    m.configure(plan);
    let n = (plan.duration_ms.max(0) as usize * RATE as usize / 1000).max(1);
    let tone: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / RATE as f64;
            ([500.0, 1000.0, 2000.0].iter().map(|f| (2.0 * PI * f * t + f / 700.0).sin()).sum::<f64>() / 3f64.sqrt()) as f32
        })
        .collect();
    let zero = vec![0f32; n];
    let mut y = if outgoing { tone.clone() } else { zero.clone() };
    m.process(&mut y, if outgoing { &zero } else { &tone });
    y.chunks(RATE as usize / 20).map(|c| (c.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / c.len() as f64 * 2.0).sqrt()).collect()
}

/// Seconds of competing voices and seconds of simultaneous singing. `both` reads wall time
/// in seconds. A voice competes within 10 dB of the other when both pass the mixer above -20 dB.
pub fn vocal_overlap(p: &crate::types::TransitionPlan, both: impl Fn(f64) -> bool) -> (f64, f64) {
    let mut levels = None;
    let (mut clash, mut sung) = (0, 0);
    for ms in (25..p.duration_ms).step_by(50) {
        if !both(ms as f64 / 1000.0) {
            continue;
        }
        sung += 1;
        let (a, b) = levels.get_or_insert_with(|| (deck_level(p, true), deck_level(p, false)));
        // Each probe has one level for every 50 ms block of the plan.
        let i = (ms / 50) as usize;
        let db = |gain: f64| 20.0 * gain.max(1e-9).log10();
        let (da, db) = (db(a[i]), db(b[i]));
        if da.min(db) > -20.0 && (da - db).abs() < 10.0 {
            clash += 1;
        }
    }
    (clash as f64 * 0.05, sung as f64 * 0.05)
}

/// K-weighted power per 100 ms, keeping the filter running across a cue.
/// For dips and entries compare only complete blocks on all three clocks.
fn power_blocks(parts: &[&[f32]], rate: f64, include_tail: bool) -> Vec<f32> {
    let mut m = loudness::Meter::new(rate, 0);
    for part in parts {
        m.feed(part);
    }
    if include_tail {
        m.finish();
    }
    m.blocks_k
}

/// Short-term loudness (EBU R128: 3 s windows, K-weighted, LUFS), one window every 100 ms, across consecutive mono slices.
fn short_term(parts: &[&[f32]], rate: f64) -> Vec<f64> {
    power_blocks(parts, rate, true).windows(30).map(|w| -0.691 + 10.0 * (w.iter().map(|v| *v as f64).sum::<f64>() / 30.0).max(1e-12).log10()).collect()
}

/// Worst fall from the preceding 400 ms, in LU. Give either recording credit for all the power it
/// lost, even if its fader was down. A hit or a return on the other deck cannot cancel that credit.
fn mix_loss(a: &[f32], b: &[f32], mix: &[f32], blocks: usize) -> f64 {
    let mean = |w: &[f32]| w.iter().map(|v| *v as f64).sum::<f64>() / w.len() as f64;
    let mut worst = 0.0_f64;
    for (i, w) in mix.windows(4 + blocks).enumerate() {
        let source = |x: &[f32]| {
            let before = mean(&x[i..i + 4]);
            let (first, last) = x[i + 4..i + w.len()].split_at(blocks / 2);
            // Require music in both halves. A rest followed by a loud return can average out.
            (before, (before - mean(first).min(mean(last))).max(0.0))
        };
        // Across the handoff only B has a complete dry reference. Ending A is not a recorded rest.
        let (old, lost_old) = if i + w.len() <= a.len() { source(a) } else { (0.0, 0.0) };
        let (new, lost_new) = source(b);
        // Coming down from a summed peak to one deck's level is not a hole.
        let expected = mean(&w[..4]).min(old.max(new)) - lost_old - lost_new;
        // Stop counting below the absolute loudness gate (about -70 LUFS).
        let heard = mean(&w[4..]);
        worst = worst.max(loudness::db(expected) - loudness::db(heard.max(1e-7)));
    }
    worst
}

/// Median K power in the 300 ms before the fader opens and in each of the next two
/// 300 ms windows. Align to the opening, even when it falls between the dip meter's blocks.
/// Reach back into the recording where the deck had not started yet, never into delay silence.
fn entry_levels(history: &[f32], deck: &[f32], opening: usize, rate: f64) -> Option<[f64; 3]> {
    let frames = |ms: f64| (ms * rate / 1000.0).round() as usize;
    let lead = frames(300.0);
    let missing = lead.saturating_sub(opening);
    let before = history.get(history.len().checked_sub(missing)?..)?;
    let played = deck.get(opening.saturating_sub(lead)..opening + (frames(900.0) - lead))?;
    let power = power_blocks(&[before, played], rate, false);
    let blocks = power.get(..9)?;
    Some(std::array::from_fn(|i| {
        let j = 3 * i;
        median(&mut [blocks[j] as f64, blocks[j + 1] as f64, blocks[j + 2] as f64])
    }))
}

/// The rise heard in both 300 ms windows, beyond either recording's own rise.
/// Credit each source independently so a fading song cannot hide the other's accent.
fn mix_entry(a: [f64; 3], b: [f64; 3], mix: [f64; 3]) -> f64 {
    if mix[0] < 1e-7 || b[1].min(b[2]) < 1e-7 {
        return 0.0;
    }
    let excess = |i: usize| {
        let rise = |x: [f64; 3]| loudness::db(x[i]) - loudness::db(x[0]);
        rise(mix) - rise(a).max(rise(b)).max(0.0)
    };
    excess(1).min(excess(2)).max(0.0)
}

#[derive(Debug, Default)]
struct MixLoudness {
    bump_lu: f64,
    drop_400ms_lu: f64,
    hole_1s_lu: f64,
    entry_lu: f64,
    first_phrase_mask_db: Option<f64>,
}

/// Only the first onset counts. A later note cannot stand in for one the cue
/// skipped or the plan deliberately kept instrumental.
fn phrase_start(p: &crate::types::TransitionPlan, voice: &[(f64, f64)], rate: f64) -> Option<usize> {
    let &(first, end) = voice.first()?;
    let offset = (first - p.in_start_ms as f64 / 1000.0) * 1000.0;
    if !offset.is_finite() || offset < 0.0 || !end.is_finite() || end <= first {
        return None;
    }
    // mix_release reads B at its recorded speed, even when the plan has a tempo ramp.
    let handoff = p.in_song_ms(p.duration_ms as f64);
    let wall = if offset >= handoff {
        p.duration_ms as f64 + (offset - handoff)
    } else {
        p.wall_of_in_song(offset).max(p.in_delay_ms as f64)
    };
    let hold = p.held_back.filter(|h| h.part == crate::types::Part::Voice).map_or(0, |h| h.at_ms);
    let until = p.duration_ms + p.room_tail_ms.clamp(0, mixer::ROOM_TAIL_MS);
    (wall >= p.in_heard_ms().max(hold) as f64 && wall < until as f64).then(|| (wall * rate / 1000.0).round() as usize)
}

/// Compare the incoming deck with the rest of the output, including returns.
/// Keep the same band-pass running on the dry reference through rests. Gate
/// on that recording, so a fader closing over an active note cannot hide it.
fn phrase_mask<'a>(
    p: &crate::types::TransitionPlan, voice: &[(f64, f64)], rate: f64, m: &mixer::Mixer,
    dry: impl Iterator<Item = &'a f32>, heard: impl Iterator<Item = &'a f32>,
) -> Option<f64> {
    let tap = &m.incoming_tap;
    let frames = (m.position() as usize).saturating_sub(tap.start).min(tap.samples.len());
    let block = (rate / 20.0).round() as usize;
    if block == 0 || frames < 4 * block {
        return None;
    }
    let band = mixer::Coef::band_pass(rate, 1100.0, 0.5);
    let mut state = [[0.0; 2]; 3];
    let mut power = [0.0; 3];
    let mut blocks = Vec::new();
    let mut audio = dry.skip(tap.start).zip(heard.skip(tap.start));
    for (i, &incoming) in tap.samples[..frames].iter().enumerate() {
        let (&source, &mix) = audio.next()?;
        for (j, x) in [source, incoming, mix - incoming].into_iter().enumerate() {
            power[j] += band.run(&mut state[j], x as f64).powi(2) / block as f64;
        }
        if (i + 1) % block == 0 {
            let wall = (tap.start + i + 1 - block / 2) as f64 * 1000.0 / rate;
            // After handoff mix_release reads the unwarped recording.
            let elapsed = if wall < p.duration_ms as f64 {
                p.in_sample_ms(wall)
            } else {
                p.in_song_ms(p.duration_ms as f64) + wall - p.duration_ms as f64
            };
            let song = (p.in_start_ms as f64 + elapsed) / 1000.0;
            if voice.iter().any(|&(a, b)| a <= song && song < b) {
                blocks.push(power);
            }
            power = [0.0; 3];
        }
    }
    // Ignore pauses and notes over 20 dB below the strongest sung block.
    let gate = blocks.iter().map(|b| b[0] * 0.01).fold(1e-7, f64::max);
    let mut ratios: Vec<_> = blocks.into_iter()
        .filter(|&[source, incoming, other]| source >= gate && incoming.max(other) >= 1e-7)
        .map(|[_, incoming, other]| loudness::db(other.max(1e-7)) - loudness::db(incoming.max(1e-7)))
        .collect();
    (ratios.len() >= 4).then(|| median(&mut ratios))
}

/// Follow playback into B, stopping at the end of the gain ride and room return or the recording.
fn mix_release(m: &mut mixer::Mixer, after: &[f32], rate: u32) -> Vec<f32> {
    use crate::pcm::{self, Encoding, Format};

    let format = Format { rate, channels: 1, encoding: Encoding::Float };
    let Some(mut release) = m.release(format) else { return Vec::new() };
    let mut heard = Vec::new();
    let chunk = (rate as usize / 100).max(1);
    let mut bytes = vec![0; chunk * format.frame_bytes()];
    for samples in after.chunks(chunk) {
        let data = &mut bytes[..samples.len() * format.frame_bytes()];
        pcm::from_f32(samples, format.encoding, data);
        let more = release.apply(data, format, Some(m));
        pcm::to_f32(data, format.encoding, &mut heard);
        if !more {
            break;
        }
    }
    heard
}

#[cfg(test)]
fn mix_loudness(p: &crate::types::TransitionPlan, xa: &[f32], xb: &[f32], rate: f64) -> MixLoudness {
    mix_levels(p, xa, xb, rate, &[])
}

/// Render once, measuring the dry decks at the very same song times the mixer gets.
fn mix_levels(p: &crate::types::TransitionPlan, xa: &[f32], xb: &[f32], rate: f64, voice: &[(f64, f64)]) -> MixLoudness {
    let at = |ms: i64| (ms.max(0) as f64 * rate / 1000.0) as usize;
    let (o0, i0, n) = (at(p.out_start_ms), at(p.in_start_ms), at(p.duration_ms));
    if o0 >= xa.len() && i0 >= xb.len() {
        return MixLoudness::default();
    }
    let sample = |x: &[f32], t: f64| {
        let j = t.floor() as usize;
        let f = (t - j as f64) as f32;
        let (u, v) = (x.get(j).copied().unwrap_or(0.0), x.get(j + 1).copied().unwrap_or(0.0));
        u + (v - u) * f
    };
    // Each deck at its own song time (a bend moves both, a loop holds the incoming one back).
    let wall_ms = |k: usize| k as f64 * 1000.0 / rate;
    let seg_a: Vec<f32> = (0..n).map(|k| sample(xa, o0 as f64 + p.out_heard_ms(wall_ms(k)) * rate / 1000.0)).collect();
    // Nothing of the incoming song before its delay.
    let seg_b: Vec<f32> = (0..n).map(|k| if wall_ms(k) < p.in_delay_ms as f64 { 0.0 } else { sample(xb, i0 as f64 + p.in_sample_ms(wall_ms(k)) * rate / 1000.0) }).collect();
    let mut m = mixer::Mixer::new(rate as u32, 1);
    m.configure(p);
    let mut levels = MixLoudness::default();
    // A cut deliberately changes level on the beat.
    let opening = at(p.in_heard_ms());
    let delay = at(p.in_delay_ms).min(n);
    let before_a = &xa[..o0.min(xa.len())];
    let before_b = &xb[..i0.min(xb.len())];
    let check_loss = p.kind != crate::types::TransitionKind::Cut;
    let dry = (check_loss && n >= at(800)).then(|| {
        let entry = entry_levels(before_a, &seg_a, opening, rate).zip(entry_levels(before_b, &seg_b[delay..], opening - delay, rate));
        (power_blocks(&[&seg_a], rate, false), entry)
    });
    // A missing outgoing recording would look like perfect separation.
    if let Some(start) = phrase_start(p, voice, rate).filter(|_| o0 + (p.out_held_ms() * rate / 1000.0) as usize <= xa.len()) {
        m.incoming_tap = mixer::IncomingTap { start, samples: vec![0.0; rate as usize] };
    }
    let mut mixed = seg_a;
    m.process(&mut mixed, &seg_b);
    let b_end = i0 + (p.in_song_ms(p.duration_ms as f64) * rate / 1000.0) as usize;
    let after = &xb[b_end.min(xb.len())..];
    let solo = mix_release(&mut m, after, rate as u32);
    levels.first_phrase_mask_db = phrase_mask(p, voice, rate, &m, seg_b.iter().chain(after), mixed.iter().chain(&solo));
    if check_loss && n + solo.len() >= at(800) {
        // A shorter overlap has no complete loss window on A, but B can still have one.
        let (a, entry) = dry.unwrap_or_default();
        if let Some((old, new)) = entry {
            levels.entry_lu = entry_levels(before_a, &mixed, opening, rate).map_or(0.0, |heard| mix_entry(old, new, heard));
        }
        let b = power_blocks(&[&seg_b, &after[..solo.len()]], rate, false);
        let power = power_blocks(&[&mixed, &solo], rate, false);
        levels.drop_400ms_lu = mix_loss(&a, &b, &power, 4);
        levels.hole_1s_lu = mix_loss(&a, &b, &power, 10);
    }
    // Loudest 3 s window against the louder median of the 8 s before and after.
    let pre = at(8_000);
    let before = &xa[o0.saturating_sub(pre).min(xa.len())..o0.min(xa.len())];
    let reference_b = &after[..pre.min(after.len())];
    // Keep the usual 1.5 s after handoff, extending through longer releases.
    let post = solo.len().max(at(1_500));
    let rest = &after[solo.len()..post.min(after.len())];
    let st = short_term(&[before, &mixed, &solo, rest], rate);
    let median = |x: &[f32]| {
        let mut v = short_term(&[x], rate);
        v.sort_by(f64::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(-70.0)
    };
    let reference = median(before).max(median(reference_b));
    let end = before.len() + n + post;
    let (w0, w1) = ((before.len() as f64 / rate * 10.0) as usize, (end as f64 / rate * 10.0) as usize);
    let peak = (w0.saturating_sub(30)..w1.saturating_sub(30).min(st.len())).map(|j| st[j]).fold(f64::MIN, f64::max);
    levels.bump_lu = if peak == f64::MIN { 0.0 } else { peak - reference };
    levels
}

#[test]
fn mix_loss_distinguishes_a_late_fader_from_a_rest() {
    use crate::types::{TransitionKind, TransitionPlan};

    const RATE: usize = 16_000;
    let tone = |hz: f64| (0..6 * RATE).map(|k| (0.2 * (2.0 * PI * hz * k as f64 / RATE as f64).sin()) as f32).collect::<Vec<_>>();
    let (a, b) = (tone(500.0), tone(800.0));
    let mut p = TransitionPlan {
        kind: TransitionKind::ReverbWash,
        fade_curve: crate::types::FadeCurve::SineSquared,
        duration_ms: 4_000,
        out_start_ms: 500,
        in_start_ms: 250,
        out_fade_start_ms: 1_100,
        out_fade_end_ms: 1_200,
        in_fade_start_ms: 1_100,
        in_fade_end_ms: 1_200,
        ..plan::plan(None, None, 60_000, 60_000, &Default::default())
    };
    let measure = |p: &TransitionPlan| mix_loudness(p, &a, &b, RATE as f64);
    let healthy = measure(&p);
    assert!(healthy.drop_400ms_lu < 0.5 && healthy.hole_1s_lu < 0.5, "{healthy:?}");

    p.in_fade_start_ms = 1_600;
    p.in_fade_end_ms = 1_700;
    let short = measure(&p);
    assert!(short.drop_400ms_lu > 20.0 && short.hole_1s_lu < 4.0, "{short:?}");
    p.in_fade_start_ms += 800;
    p.in_fade_end_ms += 800;
    let long = measure(&p);
    assert!(long.drop_400ms_lu > 20.0 && long.hole_1s_lu > 20.0, "{long:?}");

    p.kind = TransitionKind::Cut;
    let cut = measure(&p);
    assert_eq!((cut.drop_400ms_lu, cut.hole_1s_lu), (0.0, 0.0));

    // The same silence in the recordings. A stops as B starts its delayed, quiet pickup.
    // After B comes back it rests again, just as the now muted A returns. The cues differ.
    p.kind = TransitionKind::ReverbWash;
    p.in_delay_ms = 1_100;
    p.in_fade_start_ms = 1_100;
    p.in_fade_end_ms = 1_200;
    let (mut a, mut b) = (a, b);
    a[16 * RATE / 10..35 * RATE / 10].fill(0.0);
    b[RATE / 4..RATE / 4 + 13 * RATE / 10].fill(0.0);
    b[RATE / 4 + 19 * RATE / 10..RATE / 4 + 26 * RATE / 10].fill(0.0);
    let rest = mix_loudness(&p, &a, &b, RATE as f64);
    assert!(rest.drop_400ms_lu < 0.1 && rest.hole_1s_lu < 0.1, "{rest:?}");
}

#[test]
fn loudness_follows_the_incoming_fader_after_handoff() {
    use crate::types::{FadeCurve, FaderRide, TransitionKind, TransitionPlan, Window};

    const RATE: usize = 16_000;
    let tone = (0..20 * RATE).map(|k| (0.1 * (2.0 * PI * 500.0 * k as f64 / RATE as f64).sin()) as f32).collect::<Vec<_>>();
    let mut p = TransitionPlan {
        kind: TransitionKind::ReverbWash,
        fade_curve: FadeCurve::SineSquared,
        duration_ms: 1_500,
        out_start_ms: 4_000,
        in_start_ms: 0,
        in_delay_ms: 1_400,
        out_fade_start_ms: 1_400,
        out_fade_end_ms: 1_500,
        in_fade_start_ms: 1_400,
        in_fade_end_ms: 1_500,
        ..plan::plan(None, None, 60_000, 60_000, &Default::default())
    };
    let measure = |p: &TransitionPlan, b: &[f32]| mix_loudness(p, &tone, b, RATE as f64);
    let plain = measure(&p, &tone);
    assert!(plain.bump_lu.abs() < 0.1 && plain.drop_400ms_lu < 0.1 && plain.hole_1s_lu < 0.1, "{plain:?}");

    // B only plays for 100 ms in the overlap. Its first solo 3 s are still nearly 8 dB up.
    p.fader_ride = Some(FaderRide {
        outgoing: false, db: 8.0, approach: None, window: Window { start_ms: 1_500, end_ms: 17_500 },
    });
    let lift = measure(&p, &tone);
    assert!((7.0..8.0).contains(&lift.bump_lu), "{lift:?}");

    p.fader_ride = Some(FaderRide {
        outgoing: false, db: 1.0, approach: None, window: Window { start_ms: 1_500, end_ms: 2_000 },
    });
    let gentle = measure(&p, &tone);
    assert!(gentle.bump_lu.abs() < 0.2 && gentle.drop_400ms_lu < 0.1 && gentle.hole_1s_lu < 0.1, "{gentle:?}");

    p.in_delay_ms = 0;
    p.fader_ride = Some(FaderRide {
        outgoing: false, db: -12.0, approach: Some(Window { start_ms: 1_400, end_ms: 1_500 }),
        window: Window { start_ms: 1_500, end_ms: 4_300 },
    });
    let dip = measure(&p, &tone);
    assert!(dip.drop_400ms_lu > 9.0 && dip.hole_1s_lu > 7.0, "{dip:?}");
    // If B ends at handoff there is no solo window to grade.
    let ended = measure(&p, &tone[..3 * RATE / 2]);
    assert!(ended.drop_400ms_lu < 1.0 && ended.hole_1s_lu < 1.0, "{ended:?}");
}

#[test]
fn loudness_hears_the_room_over_a_rest_but_does_not_invent_one() {
    use crate::types::{Reverb, TransitionKind, TransitionPlan, Window};

    const RATE: usize = 16_000;
    let p = TransitionPlan {
        kind: TransitionKind::ReverbWash,
        duration_ms: 1_500,
        out_start_ms: 4_000,
        out_fade_start_ms: 1_300,
        out_fade_end_ms: 1_500,
        in_start_ms: 0,
        room_tail_ms: 1_200,
        reverb: Some(Reverb {
            send: Window { start_ms: 0, end_ms: 1_500 }, decay_s: 6.0, wet_db: 0.0, low_cut_hz: 180.0,
            freeze_ms: 0, fill_break: true, phrase_db: Some(-18.0), landing_db: Some(-18.0),
        }),
        ..plan::plan(None, None, 60_000, 60_000, &Default::default())
    };
    let a = (0..11 * RATE / 2).map(|k| {
        let amp = if k < 4 * RATE { 0.01 } else { 0.1 };
        (amp * (2.0 * PI * 500.0 * k as f64 / RATE as f64).sin()) as f32
    }).collect::<Vec<_>>();
    let b = vec![0.0; 3 * RATE];
    let ended = mix_loudness(&p, &a, &b[..3 * RATE / 2], RATE as f64);
    let rest = mix_loudness(&p, &a, &b, RATE as f64);
    assert!(rest.bump_lu > ended.bump_lu + 0.1, "{rest:?} vs {ended:?}");
    // Only the overlap has dry music. The decaying room must add no further loss.
    assert_eq!((rest.drop_400ms_lu, rest.hole_1s_lu), (ended.drop_400ms_lu, ended.hole_1s_lu));

    // The dry outgoing deck is gone, but its room still covers the first sung note.
    let note = &a[..b.len()];
    let mask = |p: &TransitionPlan| mix_levels(p, &a, note, RATE as f64, &[(1.5, 2.5)]).first_phrase_mask_db;
    let wet = mask(&p).unwrap();
    assert!(wet > 0.0, "{wet}");
    let ramp = TransitionPlan { tempo_ratio: 1.25, tempo_ramp_ms: 2_000, ..p.clone() };
    assert_eq!(phrase_start(&ramp, &[(2.375, 2.7)], RATE as f64), Some(2 * RATE));
    assert_eq!(mask(&TransitionPlan { room_tail_ms: 0, ..p }), None);
}

#[test]
fn entry_distinguishes_a_fast_fader_from_a_recorded_rise() {
    use crate::types::{FadeCurve, TransitionKind, TransitionPlan};

    const RATE: usize = 16_000;
    let tone = |hz: f64, amp: f64| (0..4 * RATE).map(|k| (amp * (2.0 * PI * hz * k as f64 / RATE as f64).sin()) as f32).collect::<Vec<_>>();
    let (a, b) = (tone(500.0, 0.1), tone(800.0, 0.2));
    let p = TransitionPlan {
        kind: TransitionKind::ReverbWash,
        fade_curve: FadeCurve::SineSquared,
        duration_ms: 2_500,
        out_start_ms: 500,
        in_start_ms: 750,
        in_delay_ms: 875,
        out_fade_start_ms: 875,
        out_fade_end_ms: 895,
        in_fade_start_ms: 875,
        in_fade_end_ms: 895,
        ..plan::plan(None, None, 60_000, 60_000, &Default::default())
    };
    let entry = |p: &TransitionPlan, a: &[f32], b: &[f32]| mix_loudness(p, a, b, RATE as f64).entry_lu;
    let step = entry(&p, &a, &b);
    assert!((5.0..7.0).contains(&step), "{step}");
    let at_start = TransitionPlan { in_delay_ms: 0, out_fade_start_ms: 0, out_fade_end_ms: 20, in_fade_start_ms: 0, in_fade_end_ms: 20, ..p.clone() };
    assert!((entry(&at_start, &a, &b) - step).abs() < 0.1);
    assert_eq!(entry(&TransitionPlan { kind: TransitionKind::Cut, ..p.clone() }, &a, &b), 0.0);
    let slow = TransitionPlan { in_fade_end_ms: 2_375, out_fade_end_ms: 2_375, ..p.clone() };
    assert!(entry(&slow, &a, &b) < 0.5);
    assert_eq!(entry(&p, &[], &b), 0.0);

    // Identical render, but B itself steps up at the delayed cue.
    let cue = 3 * RATE / 4;
    let mut rising = b.clone();
    for x in &mut rising[..cue] {
        *x *= 0.5;
    }
    assert!(entry(&p, &a, &rising) < 0.5);

    // Only the first hit is loud. The rest of the phrase matches A.
    let mut hit = b.clone();
    for x in &mut hit[cue + RATE / 4..] {
        *x *= 0.5;
    }
    assert!(entry(&p, &a, &hit) < 0.5);

    // A gets louder as the new deck opens quietly underneath it.
    let mut old = a.clone();
    for x in &mut old[11 * RATE / 8..] {
        *x *= 2.0;
    }
    let overlap = TransitionPlan { out_fade_start_ms: 2_000, out_fade_end_ms: 2_500, ..p };
    assert!(entry(&overlap, &old, &tone(800.0, 0.02)) < 0.5);
}

#[test]
fn first_phrase_hears_the_other_deck_even_at_the_same_total_level() {
    use crate::types::{Sweep, TransitionKind, TransitionPlan};

    const RATE: usize = 16_000;
    let tone = |hz: f64, amp: f64| (0..2 * RATE).map(|k| (amp * (2.0 * PI * hz * k as f64 / RATE as f64).sin()) as f32).collect::<Vec<_>>();
    let p = TransitionPlan {
        kind: TransitionKind::ReverbWash, duration_ms: 2_000, out_start_ms: 0, in_start_ms: 0,
        out_fade_start_ms: 1_800, out_fade_end_ms: 2_000, in_fade_start_ms: 0, in_fade_end_ms: 100,
        ..plan::plan(None, None, 60_000, 60_000, &Default::default())
    };
    let (a, b) = (tone(1100.0, 0.2), tone(1100.0, 0.05));
    let mask = |p: &TransitionPlan, a: &[f32], b: &[f32]| mix_levels(p, a, b, RATE as f64, &[(0.5, 1.5)]).first_phrase_mask_db;
    let covered = mask(&p, &a, &b).unwrap();
    assert!((covered - 12.04).abs() < 0.1, "{covered}");
    assert!((mask(&p, &b, &a).unwrap() + covered).abs() < 0.1);
    assert!((mask(&p, &tone(1100.0, 0.02), &tone(1100.0, 0.005)).unwrap() - covered).abs() < 0.1);
    assert!(mask(&p, &tone(50.0, 0.2), &b).unwrap() < 0.0);
    // Measure what got through the filter, not what the fader alone would have passed.
    let filtered = TransitionPlan { in_low_pass: Some(Sweep { start_ms: 0, end_ms: 2_000, from_hz: 200.0, to_hz: 200.0 }), ..p.clone() };
    assert!(mask(&filtered, &b, &a).unwrap() > 0.0);

    let mut rest = a.clone();
    rest[RATE * 3 / 4..].fill(0.0);
    assert!((mask(&p, &b, &rest).unwrap() + covered).abs() < 0.1);
    assert_eq!(mask(&p, &a, &rest[..RATE / 2]), None);
    assert_eq!(mask(&p, &[], &b), None);
}

#[test]
fn first_phrase_follows_the_recording_past_a_repeated_pickup() {
    use crate::types::{HeldBack, InLoop, Part, TransitionKind, TransitionPlan};

    const RATE: usize = 16_000;
    let p = TransitionPlan {
        kind: TransitionKind::ReverbWash, duration_ms: 2_500, out_start_ms: 0, in_start_ms: 500,
        in_delay_ms: 250, tempo_ratio: 1.25, in_loop: Some(InLoop { ms: 250, repeats: 2 }),
        out_fade_start_ms: 2_300, out_fade_end_ms: 2_500, in_fade_start_ms: 250, in_fade_end_ms: 350,
        ..plan::plan(None, None, 60_000, 60_000, &Default::default())
    };
    // 625 ms after the cue takes 500 ms to play, plus 250 ms delay and two 250 ms repeats.
    let b: Vec<_> = (0..4 * RATE).map(|k| (0.05 * (2.0 * PI * 800.0 * k as f64 / RATE as f64).sin()) as f32).collect();
    let mut a = vec![0.0; 3 * RATE];
    for k in 5 * RATE / 4..3 * RATE / 2 {
        a[k] = b[k] * 4.0;
    }
    let mask = |p: &TransitionPlan, notes: &[(f64, f64)]| mix_levels(p, &a, &b, RATE as f64, notes).first_phrase_mask_db;
    let notes = [(1.125, 1.4375)];
    assert!(mask(&p, &notes).unwrap() > 10.0);
    assert_eq!(mask(&p, &[]), None);
    assert_eq!(mask(&p, &[(0.1, 0.3), notes[0]]), None);
    assert_eq!(mask(&p, &[(1.125, 1.25)]), None);
    let hold = HeldBack { part: Part::Voice, from_ms: 0, at_ms: 1_500, db: -60.0 };
    assert_eq!(mask(&TransitionPlan { held_back: Some(hold), ..p }, &notes), None);
}

/// How one planned transition came out.
#[derive(Debug, Clone)]
pub struct MixScore {
    pub kind: crate::types::TransitionKind,
    pub duration_s: f64,
    /// The incoming drop on the outgoing song's last one; the incoming opening looped; the tempo bent in the mix.
    pub double_drop: bool,
    pub looped: bool,
    pub bent: bool,
    /// The incoming song has a drop.
    pub has_drop: bool,
    /// Left a phrase before its last bars, which gave no mix.
    pub left_sooner: bool,
    /// The bass swap falls on the incoming song's drop, within a beat.
    pub drop_hit: bool,
    /// The drop was skipped over by the entry.
    pub drop_skipped: bool,
    /// The incoming intro heard on its own after the mix, before its drop, seconds.
    pub dip_s: f64,
    /// The swap is on a downbeat of the outgoing song, and on a four-bar line of its sections.
    pub swap_on_bar: bool,
    /// The bass changes hands while both play. Where the next song has none yet it leaves with its own.
    pub swapped: bool,
    pub swap_on_phrase: bool,
    /// The mix starts on a four-bar line of the outgoing song.
    pub start_on_phrase: bool,
    pub skip_out_s: f64,
    pub skip_in_s: f64,
    pub dead_air_s: f64,
    pub coda_s: f64,
    /// The run-up laid over the outgoing song's dead ending, seconds.
    pub dead_runup_s: f64,
    /// Two voices competing, seconds; and in the same window without the separation.
    pub clash_s: f64,
    pub clash_bare_s: f64,
    /// Both voices sounding at once, whatever their levels, seconds.
    pub both_sung_s: f64,
    /// The outgoing song sung under the run-up, and sung after the swap (faded under the incoming or skipped),
    /// seconds.
    pub sung_under_s: f64,
    pub sung_lost_s: f64,
    /// The outgoing song's ending looped.
    pub out_looped: bool,
    /// How much louder than either song the mix gets, including any solo release, LU.
    pub bump_lu: f64,
    /// Largest fall beyond the recordings' own between adjacent 400 ms windows through release, LU.
    pub drop_400ms_lu: f64,
    /// Largest such fall from 400 ms into the following second, LU.
    pub hole_1s_lu: f64,
    /// Sustained rise at the incoming fader beyond either song's own rise, LU.
    /// Zero for cuts or without 300 ms of history and 600 ms of mixed audio from entry.
    pub entry_lu: f64,
    /// Median background over incoming deck in dB (1.1 kHz band-pass, Q 0.5) on active
    /// sung 50 ms blocks in the first second of the phrase during overlap or room release.
    /// Positive means the background dominates. This measures whole decks, not isolated vocals.
    /// None for a skipped or held onset or fewer than 200 ms of usable evidence.
    pub first_phrase_mask_db: Option<f64>,
}

/// Scores `p`, the plan from `a` (outgoing) into `b`, against both songs' truth.
pub fn score_mix(p: &crate::types::TransitionPlan, a: &Truth, b: &Truth, audio: (&[f32], &[f32], f64)) -> MixScore {
    let ms = |v: i64| v as f64 / 1000.0;
    let dur = ms(p.duration_ms);
    let ratio = if p.tempo_ratio > 0.0 { p.tempo_ratio } else { 1.0 };
    let (out_start, in_start) = (ms(p.out_start_ms), ms(p.in_start_ms));
    // The outgoing and incoming songs' own time `t` s into the mix (under a bend and a loop it is not the wall's).
    let out_at = |t: f64| out_start + p.out_heard_ms(t * 1000.0) / 1000.0;
    let in_at = |t: f64| in_start + p.in_sample_ms(t * 1000.0) / 1000.0;
    let heard_end = out_start + p.out_held_ms() / 1000.0;
    // Where the mix stops hearing the outgoing song, s into it: a reverb may ring on after.
    let heard_until = p.out_heard_until_ms() / 1000.0;
    let beat_a = 60.0 / a.bpm.max(1.0);
    // The bass swap, from where the incoming lows start to come in to where they are all in: a swap that starts on
    // a line and one that finishes on it are both on it.
    let swap = p.bass_swap.map(|s| (ms(s.at_ms), ms(s.at_ms + s.len_ms.max(0))));
    // Where the incoming drop lands in wall time from the start of the mix.
    // A drop within the tolerance before a loop's end is the one after it: the grid against the truth, not a hit
    // inside the loop.
    let lands = b.drop.map(|d| if d < in_start { (d - in_start) / ratio } else { p.wall_of_in_song((d - in_start + TOL) * 1000.0) / 1000.0 - TOL / ratio });
    let has_drop = lands.is_some();
    let drop_skipped = lands.is_some_and(|l| l < -0.5 * beat_a);
    let drop_hit = matches!((lands, swap), (Some(l), Some((s0, s1))) if l >= s0 - 0.5 * beat_a && l <= s1 + 0.5 * beat_a);
    let dip_s = match lands {
        Some(l) if l > dur => l - dur,
        _ => 0.0,
    };
    // The swap in the outgoing song's own time, against its bars and section lines.
    let at: Vec<f64> = swap.map_or(Vec::new(), |(s0, s1)| vec![out_at(s0), out_at(s1)]);
    // The bar line where the music ends counts: it is where the last bar's successor would start.
    let bar_lines: Vec<f64> = a.downbeats.iter().copied().chain([a.music.1]).collect();
    let swap_on_bar = at.iter().any(|t| bar_lines.iter().any(|d| (d - t).abs() <= TOL));
    let lines: Vec<f64> = {
        // Every four bars from the first downbeat and from each section start the truth names.
        let bar = a.meter as f64 * beat_a;
        // The bar where the last sung line ends is one too.
        let end = a.exit.filter(|_| !a.gaps.is_empty()).unwrap_or(a.music.1);
        let last_line = a.voice.iter().map(|v| v.1).filter(|&t| t <= end).reduce(f64::max).and_then(|t| bar_lines.iter().copied().find(|d| *d >= t - TOL));
        let starts: Vec<f64> = [a.downbeats.first().copied(), Some(a.intro_end), a.outro_start, a.drop, a.exit, last_line]
            .into_iter()
            .flatten()
            .filter(|t| bar_lines.iter().any(|d| (d - t).abs() <= TOL))
            .collect();
        let mut v = Vec::new();
        for s in starts {
            let mut t = s;
            while t <= a.music.1 + bar {
                v.push(t);
                t += 4.0 * bar;
            }
        }
        v
    };
    let swap_on_phrase = at.iter().any(|t| lines.iter().any(|l| (l - t).abs() <= TOL));
    let start_on_phrase = lines.iter().any(|l| (l - out_start).abs() <= TOL);
    let skip_out_s = a.music_between(heard_end, f64::MAX);
    let skip_in_s = b.music_between(0.0, in_start);
    // A long silence of the outgoing song heard before the incoming one comes in: a gap near its end, or the
    // silence after its music.
    let dead_air_s: f64 = a
        .gaps
        .iter()
        .filter(|(g0, g1)| g1 - g0 >= 3.0 && a.music_between(*g1, f64::MAX) <= 30.0)
        .map(|(g0, g1)| (g1.min(out_start) - g0).max(0.0))
        .fold((out_start - a.music.1).max(0.0), |a, b| a + b);
    let coda_s = match a.exit {
        Some(e) if !a.gaps.iter().any(|(g0, _)| (g0 - e).abs() < 0.01) => (out_start.min(a.music.1) - e).max(0.0),
        _ => 0.0,
    };
    // The run-up (up to the swap, or as long as the outgoing song is heard without one) laid over the outgoing song's
    // dead ending: its closing breakdown, a gap, the silence after its music. The energy hole an exit is for.
    let run_up = swap.map_or(dur, |(s0, _)| s0).min(heard_until);
    let breakdown = a.exit.filter(|e| !a.gaps.iter().any(|(g0, _)| (g0 - e).abs() < 0.01));
    let dead_at = |t: f64| t >= a.music.1 || a.gaps.iter().any(|(g0, g1)| t >= *g0 && t < *g1) || breakdown.is_some_and(|e| t >= e);
    let dead_runup_s = (0..(run_up / 0.05) as usize)
        .filter(|k| {
            let t = *k as f64 * 0.05 + 0.025;
            dead_at(out_at(t))
        })
        .count() as f64
        * 0.05;
    let sung_s = |from: f64, to: f64| (0..((to - from).max(0.0) / 0.05) as usize).filter(|k| a.sung_at(out_at(from + *k as f64 * 0.05 + 0.025))).count() as f64 * 0.05;
    // From where the incoming song comes in: before it the outgoing one plays alone.
    let sung_under_s = sung_s(ms(p.in_delay_ms).min(run_up), run_up);
    let end = a.exit.filter(|_| !a.gaps.is_empty()).unwrap_or(a.music.1);
    let sung_lost_s = sung_s(swap.map_or(0.0, |(s0, _)| s0), heard_until) + a.voice.iter().map(|(v0, v1)| (v1.min(end) - v0.max(heard_end)).max(0.0)).sum::<f64>();
    // Voices competing, with the plan as it is and with its separation taken out (the same window, gains and
    // other filters), which is what the separation buys.
    // Its singer held back, the incoming song is an instrumental until then.
    let singer = p.held_back.filter(|h| h.part == crate::types::Part::Voice).map_or(0.0, |h| ms(h.at_ms));
    let competing = |p: &crate::types::TransitionPlan| vocal_overlap(p, |t| a.sung_at(out_at(t)) && t >= singer && b.sung_at(in_at(t)));
    let (clash_s, both_sung_s) = competing(p);
    let mut bare = p.clone();
    bare.vocal_duck = None;
    if bare.high_pass.is_some_and(|h| h.from_hz == plan::VOCAL_HP_FROM_HZ && h.to_hz == plan::VOCAL_HP_TO_HZ) {
        bare.high_pass = None;
    }
    let (clash_bare_s, _) = if bare != *p { competing(&bare) } else { (clash_s, both_sung_s) };
    let levels = mix_levels(p, audio.0, audio.1, audio.2, &b.voice);
    MixScore {
        kind: p.kind,
        duration_s: dur,
        double_drop: p.reason.contains("double drop"),
        left_sooner: p.reason.contains("left a phrase sooner"),
        looped: p.in_loop.is_some(),
        bent: p.bend.is_some() || p.out_glide.is_some(),
        has_drop,
        drop_hit,
        drop_skipped,
        dip_s,
        swap_on_bar,
        swapped: p.bass_swap.is_some_and(|s| s.at_ms + s.len_ms < p.out_fade_end_ms.min(p.duration_ms)),
        swap_on_phrase,
        start_on_phrase,
        skip_out_s,
        skip_in_s,
        dead_air_s,
        coda_s,
        dead_runup_s,
        clash_s,
        clash_bare_s,
        both_sung_s,
        sung_under_s,
        sung_lost_s,
        out_looped: p.out_loop.is_some(),
        bump_lu: levels.bump_lu,
        drop_400ms_lu: levels.drop_400ms_lu,
        hole_1s_lu: levels.hole_1s_lu,
        entry_lu: levels.entry_lu,
        first_phrase_mask_db: levels.first_phrase_mask_db,
    }
}

#[derive(Debug, Default)]
pub struct MixTotals {
    pub pairs: usize,
    pub duration_s: f64,
    pub double_drops: usize,
    pub loops: usize,
    pub bends: usize,
    pub beat_matched: usize,
    pub cuts: usize,
    /// DJ moves for pairs no stretch meets: loop ramps, rides, echoes, filters, brakes, washes.
    pub handovers: usize,
    pub drops: usize,
    pub drop_hit: usize,
    pub drop_skipped: usize,
    pub dip_s: f64,
    pub swaps: usize,
    pub swap_on_bar: usize,
    pub swap_on_phrase: usize,
    pub start_on_phrase: usize,
    pub skip_out_s: f64,
    pub skip_in_s: f64,
    pub cap_broken: usize,
    pub dead_air_s: f64,
    pub coda_s: f64,
    pub dead_runup_s: f64,
    pub clash_s: f64,
    pub clash_bare_s: f64,
    pub both_sung_s: f64,
    pub sung_under_s: f64,
    pub sung_lost_s: f64,
    pub out_loops: usize,
    pub bump_lu: f64,
    pub bump_max_lu: f64,
    pub drop_400ms_max_lu: f64,
    pub hole_1s_max_lu: f64,
    pub entry_max_lu: f64,
}

pub fn mix_totals(scores: &[(MixPair, MixScore)]) -> MixTotals {
    use crate::types::TransitionKind as K;
    let mut t = MixTotals::default();
    for (_, s) in scores {
        t.pairs += 1;
        t.duration_s += s.duration_s;
        t.double_drops += s.double_drop as usize;
        t.loops += s.looped as usize;
        t.bends += s.bent as usize;
        t.beat_matched += s.kind.beat_matched() as usize;
        t.cuts += (s.kind == K::Cut) as usize;
        t.handovers += matches!(s.kind, K::LoopRamp | K::EchoOut | K::FilterRide | K::FilterOut | K::Brake | K::ReverbWash) as usize;
        if s.has_drop {
            t.drops += 1;
            t.drop_hit += s.drop_hit as usize;
            t.drop_skipped += s.drop_skipped as usize;
        }
        t.dip_s += s.dip_s;
        if s.kind.beat_matched() {
            t.swaps += s.swapped as usize;
            t.swap_on_bar += (s.swapped && s.swap_on_bar) as usize;
            t.swap_on_phrase += (s.swapped && s.swap_on_phrase) as usize;
            t.start_on_phrase += s.start_on_phrase as usize;
        }
        t.skip_out_s += s.skip_out_s;
        t.skip_in_s += s.skip_in_s;
        let out_cap = (if s.double_drop { plan::DOUBLE_DROP_MAX_SKIP_MS } else { plan::MAX_SKIP_MS } + if s.left_sooner { plan::SOONER_MS.1 } else { 0 }) as f64 / 1000.0;
        t.cap_broken += (s.skip_out_s > out_cap + 0.05 || s.skip_in_s > plan::CUED_PAST_MS / 1000.0 + 0.05) as usize;
        t.dead_air_s += s.dead_air_s;
        t.coda_s += s.coda_s;
        t.dead_runup_s += s.dead_runup_s;
        t.clash_s += s.clash_s;
        t.clash_bare_s += s.clash_bare_s;
        t.both_sung_s += s.both_sung_s;
        t.sung_under_s += s.sung_under_s;
        t.sung_lost_s += s.sung_lost_s;
        t.out_loops += s.out_looped as usize;
        t.bump_lu += s.bump_lu;
        t.bump_max_lu = t.bump_max_lu.max(s.bump_lu);
        t.drop_400ms_max_lu = t.drop_400ms_max_lu.max(s.drop_400ms_lu);
        t.hole_1s_max_lu = t.hole_1s_max_lu.max(s.hole_1s_lu);
        t.entry_max_lu = t.entry_max_lu.max(s.entry_lu);
    }
    t
}

/// The names of an outgoing and an incoming song.
type MixPair = (&'static str, &'static str);

/// Plans every pair in `style`, at its length and tempo limits, and scores the plans, each beside its songs' names.
pub fn run_mixes(style: crate::types::MixStyle) -> Vec<(MixPair, MixScore)> {
    analyse_ahead(mix_pairs().into_iter().flat_map(|(a, b)| [a, b]));
    let deck = |name: &str| {
        let track = recording(name);
        let audio = track.audio.as_deref().expect("each song in mix_pairs keeps its samples");
        (&track.result.0, &track.result.1, audio)
    };
    let settings = crate::types::AutoMixSettings { max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), style, ..Default::default() };
    par_map(&mix_pairs(), |&(a, b)| {
        let ((ta, wa, xa), (tb, wb, xb)) = (deck(a), deck(b));
        let p = plan::plan(Some(&ta.track), Some(&tb.track), ta.track.duration_ms, tb.track.duration_ms, &settings);
        ((a, b), score_mix(&p, wa, wb, (xa, xb, 44_100.0)))
    })
}

/// Runs analysis, transition, and landmark checks in one test so the 40-song corpus renders and analyses
/// once per test run rather than once per nextest process.
#[test]
fn analysis_landmarks_and_transitions_hold_their_scores() {
    analyse_all_ahead();
    let t = totals(&run_corpus(&corpus()));
    let n = t.songs as f64;
    assert!(t.tracked_f / n >= 0.95 && t.grid_f / n >= 0.83, "beat F {:.3}, grid F {:.3}", t.tracked_f / n, t.grid_f / n);
    assert!(t.acc1 >= 16 && t.acc2 == t.songs && t.meter_ok == t.songs, "{t:?}");
    assert!(t.bar_locked >= 32 && t.wrong == 0 && t.wrong_bar <= 2, "no mix window beat-matched wrong: {t:?}");
    assert!(t.key_ok >= 14 && t.key_near == t.keys, "{t:?}");
    assert!(t.sung_held == t.sung && t.vocal_false_alarm == 0 && t.cue_ok >= 29, "{t:?}");

    let t = mix_totals(&run_mixes(crate::types::MixStyle::ShortBlend));
    assert!(t.drop_hit >= 7 && t.drop_skipped == 0, "{t:?}");
    assert!(t.swaps >= 11 && t.swap_on_bar == t.swaps && t.swap_on_phrase == t.swaps && t.start_on_phrase >= 10, "swaps and starts on the bar and phrase: {t:?}");
    assert!(t.cap_broken == 0 && t.coda_s == 0.0 && t.dead_runup_s == 0.0, "{t:?}");
    assert!(t.dead_air_s <= 38.0 && t.clash_s <= 1.0 && t.both_sung_s <= 1.0 && t.bump_max_lu <= 1.0, "{t:?}");
    assert!(t.sung_lost_s <= 18.0 && t.cuts == 0, "{t:?}");
    // DJ can use longer instrumental run-ups. Both styles keep the two cold vocal openings intact.
    let mixes = run_mixes(crate::types::MixStyle::Dj);
    // A song too far off in tempo is switched to, and an intro as loud as its drop may play then.
    let dips: f64 = mixes.iter().filter(|(_, m)| m.kind.beat_matched()).map(|(_, m)| m.dip_s).sum();
    let dj = mix_totals(&mixes);
    assert!(dj.duration_s >= 1.5 * t.duration_s && dj.drop_hit >= 10 && dj.drop_skipped == 0 && dj.double_drops >= 1, "{dj:?}");
    // A long run-up over a looped opening leaves no two bars after the loop to bend the tempo in: those ease back
    // after the mix instead.
    assert!(dj.cuts == 0 && dj.skip_in_s <= 40.0 && dips <= (0.6 * t.dip_s).max(6.0) && dj.loops >= 1 && dj.bends >= 4, "{dj:?}");
    // Every pair by name and in order, with whether its songs have to share a beat. A count lets one mix lost pay for
    // another gained, and the last matches in it were had by leaving a verse early. The three hard ones may do without.
    // With or without a beat, they finish the singing, keep the voices apart and skip no more than an ordinary mix may.
    let expected = [
        (("house-outro-124", "long-intro-124"), true),
        (("house-outro-124", "build-drop-126"), true),
        (("house-outro-124", "short-intro-124"), true),
        (("sung-end-120", "sung-cold-120"), true),
        (("sung-end-120", "sung-intro-122"), true),
        (("coda-126", "long-intro-124"), true),
        (("coda-126", "short-intro-124"), true),
        (("keys-coda-120", "short-intro-124"), true),
        (("hidden-128", "short-intro-124"), true),
        (("hidden-long-128", "short-intro-124"), true),
        (("tail-silence-128", "lead-silence-128"), true),
        (("house-124", "techno-detuned-130"), true),
        (("techno-detuned-130", "dnb-174"), false),
        (("pop-swing-96", "shuffle-84"), false),
        (("rock-detuned-140", "halftime-140"), false),
        (("breakdown-124", "long-intro-124"), true),
    ];
    assert_eq!(mixes.iter().map(|m| m.0).collect::<Vec<_>>(), expected.map(|e| e.0), "every pair planned once, in order");
    for ((pair, m), (_, on_beat)) in mixes.iter().zip(expected) {
        if on_beat {
            assert!(m.kind.beat_matched(), "{pair:?} shares no beat: {m:?}");
        } else {
            assert!(m.sung_lost_s <= 0.5 && m.clash_s == 0.0 && m.skip_out_s <= plan::MAX_SKIP_MS as f64 / 1000.0, "{pair:?} spoils the singing or the ending: {m:?}");
        }
    }
    assert!(dj.swaps >= 10 && dj.swap_on_bar == dj.swaps && dj.swap_on_phrase + 4 >= dj.swaps, "{dj:?}");
    assert!(dj.cap_broken == 0 && dj.coda_s == 0.0 && dj.dead_runup_s <= 4.0, "{dj:?}");
    // It mixes the pairs that sing to the end or from the start over a line of both rather than not at all. Two songs up
    // at once are a little louder than one.
    assert!(dj.dead_air_s <= 38.0 && dj.clash_s <= 14.0 && dj.both_sung_s <= 14.0 && dj.bump_max_lu <= 3.0, "{dj:?}");
    // None is left in the middle of its singing for the sake of a beat: the limit is that of the short blends.
    assert!(dj.sung_lost_s <= 18.0, "{dj:?}");
    // The last lines are sung over a looped, unsung opening, for as long as makes a mix of it.
    assert!(dj.sung_under_s <= 135.0, "{dj:?}");

    // Drops and exits within a beat are found; one where the song has none is a false alarm.
    // (found, truths, false alarms) for the drop and the exit.
    let mut tally = [(0, 0, 0); 2];
    for song in mix_songs().into_iter().chain(corpus()) {
        let (a, truth) = analysed(song.name);
        let t = &a.track;
        let beat = 60.0 / truth.bpm.max(1.0);
        let at = |ms: i64| (ms > 0).then_some(ms as f64 / 1000.0);
        for (k, (want, got)) in [(truth.drop, at(t.drop_ms)), (truth.exit, at(t.exit_ms))].into_iter().enumerate() {
            tally[k].1 += want.is_some() as usize;
            tally[k].0 += want.zip(got).is_some_and(|(d, g)| (d - g).abs() <= beat) as usize;
            tally[k].2 += (want.is_none() && got.is_some()) as usize;
        }
    }
    let [(drops, _, drop_fa), (exits, exit_truths, exit_fa)] = tally;
    assert!(drops >= 16 && drop_fa <= 1 && exits == exit_truths && exit_fa == 0, "{tally:?}");
    // The last drop: after the breakdown, within a beat; none where a hidden track follows a silence, or the song
    // never comes back.
    let (a, truth) = analysed("breakdown-124");
    let want = truth.downbeats[48];
    assert!((a.track.last_drop_ms as f64 / 1000.0 - want).abs() <= 60.0 / truth.bpm, "the last drop at {} ms, not {want} s", a.track.last_drop_ms);
    for name in ["hidden-long-128", "house-outro-124", "long-intro-124"] {
        assert_eq!(analysed(name).0.track.last_drop_ms, 0, "{name} has no last drop");
    }
    // The end of the singing, given only for a sung ending: never before the last sung note (before any hidden
    // track), so a mix never takes it for the instrumental tail; none for a song that is not sung.
    let mut found = 0;
    for song in mix_songs() {
        let (a, truth) = analysed(song.name);
        let bar = truth.meter as f64 * 60.0 / truth.bpm.max(1.0);
        let end = truth.exit.filter(|_| !truth.gaps.is_empty()).unwrap_or(truth.music.1);
        let last = truth.voice.iter().map(|v| v.1).filter(|&t| t <= end).reduce(f64::max);
        let got = (a.track.vocal_end_ms > 0).then_some(a.track.vocal_end_ms as f64 / 1000.0);
        match (last, got) {
            (Some(t), Some(g)) => {
                assert!(g >= t - bar, "{}: the singing ends at {t:.1} s, not {g:.1} s", song.name);
                found += 1;
            }
            (None, Some(g)) => panic!("{} is not sung, yet its singing ends at {g:.1} s", song.name),
            _ => {}
        }
    }
    assert!(found >= 2, "the sung endings have their singing's end: {found}");
}

// ---- Accuracy -----------------------------------------------------------------------------------------------------
//
// The numbers docs/research/automix-novel.md (section 2) judges an end's beats and a mix by: the level, Lock@10 and
// Lock@20, the downbeats, and where both songs' true beats land against each other in a mix.

/// How one end's stored beats match the true ones over the stretch they cover.
#[derive(Debug, Clone, Copy)]
pub struct EndAccuracy {
    /// Their tempo within 4 % of the true one, at the same level.
    pub level_ok: bool,
    /// The share of 16-beat runs whose every true beat has a stored one within 10 ms (20 ms), or 2.5 times the band's
    /// looseness where its hits stray further from the true beat.
    pub lock10: f64,
    pub lock20: f64,
    /// The share of true bar starts a stored downbeat marks, within a sixteenth.
    pub downbeats: f64,
}

/// A song ending on a long beatless coda keeps a usable grid at its end: measured over the bars before the coda,
/// where a mix leaves it.
#[test]
fn end_grids_hold_before_a_coda() {
    let (a, truth) = analysed("long-coda-124");
    let end = plan::at_end(&a.track).0;
    assert!(plan::grid_ok(&end), "{:.1} bpm conf {:.2} stab {:.2}", end.bpm, end.bpm_confidence, end.stability);
    assert!((end.bpm - truth.bpm).abs() < 0.5, "{} against {}", end.bpm, truth.bpm);
    let coda = truth.exit.expect("the closing pads");
    let last = a.track.outro_beats.last().expect("drums before the coda").at_ms as f64 / 1000.0;
    assert!((last - coda).abs() < 60.0 / truth.bpm + 0.05, "last beat at {last}s, drums stop at {coda}s");
}

/// Each end's bars read what plays in them: a beat or none, singing or none, the bass or none.
#[test]
fn end_bars_read_what_plays() {
    use crate::types::BarProfile;
    // Eight bars of drums, 32 of the band, 16 sung, 8 of the band, 12 of pads: the profiles' 32 bars at each end.
    let (a, _) = analysed("long-coda-124");
    let (intro, outro) = (&a.track.intro_bars, &a.track.outro_bars);
    assert_eq!((intro.len(), outro.len()), (32, 32));
    let mean = |bars: &[BarProfile], f: fn(&BarProfile) -> f32| bars.iter().map(f).sum::<f32>() / bars.len() as f32;
    let all = |bars: &[BarProfile], ok: fn(&BarProfile) -> bool| bars.iter().all(ok);
    assert!(all(&intro[..8], |b| b.pulse >= 0.75 && b.voice <= 0.05), "drums: {:?}", &intro[..8]);
    assert!(all(&intro[8..], |b| b.pulse >= 0.75 && b.voice < 0.4), "the band: {:?}", &intro[8..]);
    assert!(mean(&outro[..12], |b| b.voice) >= 0.6, "sung: {:?}", &outro[..12]);
    assert!(all(&outro[12..20], |b| b.pulse >= 0.75 && b.voice < 0.4 && b.low_db > -6.0), "the band: {:?}", &outro[12..20]);
    assert!(all(&outro[20..], |b| b.pulse <= 0.3 && b.low_db < -20.0 && b.level_db < -6.0), "pads: {:?}", &outro[20..]);
    assert!(outro.windows(2).all(|w| w[1].start_ms > w[0].start_ms), "in time order");
    // A section starts where the change peaks: the band after the drums, the pads after the band (bar 20 of the
    // ending), each the largest change near it; nothing near it within a steady section.
    let peak = |bars: &[BarProfile], at: usize| (at.saturating_sub(3)..(at + 4).min(bars.len())).all(|i| i == at || bars[i].change < bars[at].change);
    assert!(peak(intro, 8) && intro[8].change >= 0.1, "the band after the drums: {:?}", intro.iter().map(|b| b.change).collect::<Vec<_>>());
    assert!(peak(outro, 20) && outro[20].change >= 0.8, "the pads after the band: {:?}", outro.iter().map(|b| b.change).collect::<Vec<_>>());
    assert!(intro[14..30].iter().chain(&outro[24..29]).all(|b| b.change < 0.05), "steady sections change nothing");
}

/// Each end's beats sit on the music's own: nearly every sure beat within 10 ms of a true one (or 2.5 times the band's
/// jitter, where its hits stray from the beat by that much), most of them sure, and a bar starting on the true
/// downbeats; including a song whose band drifts and plays loose, and one whose breakdown is pads alone, whose
/// swells peak after the beat.
#[test]
fn end_beats_sit_on_the_beat() {
    let names = ["long-coda-124", "band-drift-118", "house-outro-124", "breakdown-124"];
    analyse_ahead(names);
    for name in names {
        let (a, truth) = analysed(name);
        let jitter = mix_songs().into_iter().chain(corpus_all()).find(|s| s.name == name).expect("a harness song").jitter_ms / 1000.0;
        let tol = 0.010f64.max(2.5 * jitter);
        for (end, beats) in [("intro", &a.track.intro_beats), ("outro", &a.track.outro_beats)] {
            let near = |t: f64, of: &[f64]| of.iter().map(|x| (x - t).abs()).fold(f64::MAX, f64::min);
            let sure: Vec<f64> = beats.iter().filter(|b| b.sure).map(|b| near(b.at_ms as f64 / 1000.0, &truth.beats)).collect();
            assert!(sure.len() * 10 >= beats.len() * 7 && beats.len() >= 40, "{name} {end}: {} of {} sure", sure.len(), beats.len());
            let off = sure.iter().filter(|d| **d > tol).count();
            assert!(off * 20 <= sure.len(), "{name} {end}: {off} of {} sure beats over {:.0} ms from the beat", sure.len(), tol * 1000.0);
            let downs: Vec<f64> = beats.iter().filter(|b| b.downbeat).map(|b| near(b.at_ms as f64 / 1000.0, &truth.downbeats)).collect();
            assert!(downs.len() >= beats.len() / truth.meter, "{name} {end}: {} downbeats for {} beats", downs.len(), beats.len());
            assert!(downs.iter().filter(|d| **d <= 0.05).count() * 10 >= downs.len() * 9, "{name} {end}: downbeats {downs:?}");
        }
    }
}

/// The median interval of `t`, seconds.
fn median_ibi(t: &[f64]) -> f64 {
    let mut d: Vec<f64> = t.windows(2).map(|w| w[1] - w[0]).collect();
    d.sort_by(f64::total_cmp);
    d.get(d.len() / 2).copied().unwrap_or(0.0)
}

pub fn end_accuracy(beats: &[crate::types::Beat], truth: &Truth, jitter_s: f64) -> Option<EndAccuracy> {
    let est: Vec<f64> = beats.iter().map(|b| b.at_ms as f64 / 1000.0).collect();
    let (from, to) = (*est.first()?, *est.last()?);
    // Beats in a silence inside the music are no beats heard.
    let audible = |t: &f64| truth.gaps.iter().all(|(g0, g1)| !(*g0..*g1).contains(t));
    let rb: Vec<f64> = truth.beats_in(from - 0.01, to + 0.01).into_iter().filter(audible).collect();
    if rb.len() < 16 {
        return None;
    }
    let near = |t: f64, tol: f64| est.iter().any(|e| (e - t).abs() <= tol);
    let lock = |tol: f64| {
        let tol = tol.max(2.5 * jitter_s);
        let runs: Vec<bool> = rb.windows(16).map(|w| w.iter().all(|&t| near(t, tol))).collect();
        runs.iter().filter(|r| **r).count() as f64 / runs.len() as f64
    };
    let marked: Vec<f64> = beats.iter().filter(|b| b.downbeat).map(|b| b.at_ms as f64 / 1000.0).collect();
    let rd: Vec<f64> = truth.downbeats_in(from - 0.01, to + 0.01).into_iter().filter(audible).collect();
    let sixteenth = median_ibi(&rb) / 4.0;
    let downbeats = rd.iter().filter(|&&d| marked.iter().any(|m| (m - d).abs() <= sixteenth)).count() as f64 / rd.len().max(1) as f64;
    Some(EndAccuracy { level_ok: (median_ibi(&est) / median_ibi(&rb) - 1.0).abs() <= 0.04, lock10: lock(0.010), lock20: lock(0.020), downbeats })
}

/// Where the true beats of both songs land against each other in a beat-matched plan, as heard: for each outgoing true
/// beat in the overlap while the incoming song's beats sound (after any incoming loop's repeats, which play it at one
/// speed), how far the nearest incoming true beat is (the loop's beats heard again in its repeats), ms: (the most, the
/// RMS); a looped ending's beats each time round.
/// None for a plan not beat-matched.
pub fn mix_error(p: &crate::types::TransitionPlan, ta: &Truth, tb: &Truth) -> Option<(f64, f64)> {
    if !p.kind.beat_matched() {
        return None;
    }
    let looped = p.in_loop.map_or(0.0, |l| (p.in_delay_ms + l.ms * (l.repeats as i64 + 1)) as f64);
    // Each incoming beat where it is heard: the loop's beats again each time it repeats.
    let heard_in: Vec<f64> = tb
        .beats
        .iter()
        .map(|u| u * 1000.0 - p.in_start_ms as f64)
        .filter(|s| *s >= 0.0)
        .map(|s| p.wall_of_in_song(s))
        .flat_map(|w| {
            let again = p.in_loop.filter(|l| w < (p.in_delay_ms + l.ms) as f64).map_or(0, |l| l.repeats.max(0) as i64);
            (0..=again).map(move |r| w + (r * p.in_loop.map_or(0, |l| l.ms)) as f64)
        })
        .collect();
    let half = 0.5 * median_ibi(&heard_in);
    let sounding = heard_in.first()? - half..=heard_in.last()? + half;
    // Each outgoing beat where it is heard: once, or in a loop's slice each time round (after the rounds, past the
    // slice, once more, later by them).
    let read = p.out_song_ms(p.duration_ms as f64);
    let reads = |s: f64| -> Vec<f64> {
        let Some(l) = p.out_loop else { return vec![s] };
        let (at, ms) = (l.at_ms as f64, l.ms.max(1) as f64);
        let rounds = l.rounds.map_or(((read - at) / ms).ceil().max(0.0) as i64, |n| n.max(0) as i64);
        match l.rounds {
            _ if s < at => vec![s],
            _ if s < at + ms => (0..=rounds).map(|r| s + r as f64 * ms).collect(),
            Some(_) => vec![s + rounds as f64 * ms],
            None => vec![],
        }
    };
    let errors: Vec<f64> = ta
        .beats
        .iter()
        .map(|t| t * 1000.0 - p.out_start_ms as f64)
        .filter(|s| *s >= 0.0)
        .flat_map(reads)
        .map(|s| p.wall_of_out_song(s))
        .filter(|at| (looped.max(p.in_delay_ms as f64)..=p.duration_ms as f64).contains(at) && sounding.contains(at))
        .filter_map(|at| heard_in.iter().map(|w| (w - at).abs()).reduce(f64::min))
        .collect();
    if errors.is_empty() {
        return None;
    }
    let rms = (errors.iter().map(|e| e * e).sum::<f64>() / errors.len() as f64).sqrt();
    Some((errors.iter().copied().fold(0.0, f64::max), rms))
}

/// The research's numbers on every harness song and mix: the stored beats at the true level on all ends but the
/// half-time and one-drop songs (counted at the other level); most 16-beat runs locked within 20 ms and many within
/// 10 (loose bands' hits stray further); nearly every bar start marked; and both songs' true beats within 10 ms of each
/// other through every beat-matched mix, in both styles.
#[test]
fn beats_and_mixes_are_accurate() {
    analyse_all_ahead();
    let songs: Vec<Song> = mix_songs().into_iter().chain(corpus_all()).collect();
    let ends: Vec<EndAccuracy> = songs
        .iter()
        .flat_map(|song| {
            let (a, truth) = analysed(song.name);
            [&a.track.intro_beats, &a.track.outro_beats].map(|beats| end_accuracy(beats, truth, song.jitter_ms / 1000.0).expect("an end's beats"))
        })
        .collect();
    let n = ends.len() as f64;
    let mean = |f: fn(&EndAccuracy) -> f64| ends.iter().map(f).sum::<f64>() / n;
    let level = ends.iter().filter(|e| e.level_ok).count();
    assert!(level + 4 >= ends.len(), "{level} of {} ends at the true level", ends.len());
    assert!(mean(|e| e.lock20) >= 0.90 && mean(|e| e.lock10) >= 0.70, "Lock@20 {:.3}, Lock@10 {:.3}", mean(|e| e.lock20), mean(|e| e.lock10));
    assert!(mean(|e| e.downbeats) >= 0.98, "bar starts {:.3}", mean(|e| e.downbeats));
    for style in [crate::types::MixStyle::ShortBlend, crate::types::MixStyle::Dj] {
        let settings = crate::types::AutoMixSettings { max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), style, ..Default::default() };
        // The beats in a breakdown of pads alone are the rhythm model's to hear: their swells peak 30 ms late.
        let pairs: Vec<_> = mix_pairs().into_iter().filter(|(a, _)| *a != "breakdown-124").collect();
        let errors: Vec<(f64, f64)> = par_map(&pairs, |(a, b)| {
            let ((ta, wa), (tb, wb)) = (analysed(a), analysed(b));
            mix_error(&plan::plan(Some(&ta.track), Some(&tb.track), ta.track.duration_ms, tb.track.duration_ms, &settings), wa, wb)
        })
        .into_iter()
        .flatten()
        .collect();
        // One DJ pair would bend the outgoing song 14 % while it sings: it is not beat-matched.
        assert!(errors.len() >= 12 && errors.iter().all(|e| e.0 <= 10.0), "{style:?}: {errors:?}");
    }
}



/// Wherever an outgoing song's lows are handed over and it then closes through a low-pass, the low-pass stops two
/// octaves over the cut: closer, the band left between the two is heard as a tone.
#[test]
fn no_lone_band_after_the_bass_goes() {
    analyse_ahead(mix_pairs().into_iter().flat_map(|(a, b)| [a, b]));
    for style in [crate::types::MixStyle::ShortBlend, crate::types::MixStyle::Dj] {
        for previous in [None, Some(crate::types::TransitionKind::FilterRide), Some(crate::types::TransitionKind::BeatMatched)] {
            let settings = crate::types::AutoMixSettings { max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), style, previous, ..Default::default() };
            for (a, b) in mix_pairs() {
                let ((ta, _), (tb, _)) = (analysed(a), analysed(b));
                let p = plan::plan(Some(&ta.track), Some(&tb.track), ta.track.duration_ms, tb.track.duration_ms, &settings);
                if let (Some(lp), Some(sw)) = (p.low_pass, p.bass_swap) {
                    if lp.end_ms > sw.at_ms + sw.len_ms {
                        assert!(lp.to_hz >= 4.0 * sw.cut_hz - 1.0, "{a} -> {b}: low-pass to {} Hz over a cut at {} Hz: {}", lp.to_hz, sw.cut_hz, p.reason);
                    }
                }
            }
        }
    }
}
