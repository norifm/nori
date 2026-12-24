//! The singer of the incoming song held back ([`Part::Voice`](crate::types::Part)): the song as it plays, without the
//! voice, for as long as the outgoing one still sings.
//!
//! A small recurrent network says for 64 bands of the spectrum, 43 times a second, how much of each is music. It hears
//! the middle and the sides of the stereo image and 140 ms of what comes next, which the mixer reads ahead. It runs with
//! the transform on the audio thread, some 15 million products a second, and allocates nothing after [`VoiceHold::new`].

use super::frames::Frames;

const WEIGHTS: &[u8; 370_432] = include_bytes!("../../models/mute.weights");

/// Frames of the transform in one step of the network, and steps it looks ahead.
const STEP: usize = 2;
const LOOK: usize = 6;
const REACH: usize = LOOK + 1;
const BANDS: usize = 64;
const WIDTH: usize = 160;
/// The look over the next steps keeps groups of this many inputs apart.
const GROUP: usize = 16;
/// The bands lie evenly in mel between these, Hz. Under them is no voice; the last one has everything above.
const LOW_HZ: f64 = 80.0;
const HIGH_HZ: f64 = 12_000.0;
/// Each band is heard against its own level over about this long, seconds, so that no volume or balance matters.
const SETTLE_S: f64 = 4.0;
const QUIET: f32 = 1e-9;
/// The energy of a step in which a song is heard to have begun: that of a tone 60 dB under full scale, well over the
/// noise a silent opening may be made of.
const BEGUN: f32 = 4.0;

/// Signed bytes with a scale per output.
struct Matrix {
    scale: Vec<f32>,
    values: &'static [u8],
}

impl Matrix {
    /// `out[o] += scale[o] * (values[o] · x)`.
    fn add(&self, x: &[f32], out: &mut [f32]) {
        for ((y, row), scale) in out.iter_mut().zip(self.values.chunks_exact(x.len())).zip(&self.scale) {
            let mut lanes = [0f32; 8];
            let (rows, last) = row.as_chunks::<8>();
            let (xs, rest) = x.as_chunks::<8>();
            for (w, x) in rows.iter().zip(xs) {
                for i in 0..8 {
                    lanes[i] += f32::from(w[i] as i8) * x[i];
                }
            }
            let tail: f32 = last.iter().zip(rest).map(|(&w, x)| f32::from(w as i8) * x).sum();
            *y += scale * (lanes.iter().sum::<f32>() + tail);
        }
    }
}

/// A matrix and what is added to its outputs.
struct Layer {
    matrix: Matrix,
    bias: Vec<f32>,
}

/// Reads the exporter's layers in the order they run.
struct Reader(&'static [u8]);

impl Reader {
    fn floats(&mut self, n: usize) -> Vec<f32> {
        let (bytes, rest) = self.0.split_at(4 * n);
        self.0 = rest;
        bytes.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b)).collect()
    }

    fn layer(&mut self, inputs: usize, outputs: usize) -> Layer {
        let scale = self.floats(outputs);
        let (values, rest) = self.0.split_at(inputs * outputs);
        self.0 = rest;
        Layer { matrix: Matrix { scale, values }, bias: self.floats(outputs) }
    }
}

impl Layer {
    fn run(&self, x: &[f32], out: &mut [f32]) {
        out.copy_from_slice(&self.bias);
        self.matrix.add(x, out);
    }
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// A gated recurrent layer: what it takes in, and what it has kept.
struct Follow {
    input: Layer,
    kept: Layer,
    state: Vec<f32>,
    /// The three gates' sums (reset, update, new) from the input and from the state.
    from_input: Vec<f32>,
    from_state: Vec<f32>,
}

impl Follow {
    fn new(from: &mut Reader) -> Self {
        let (input, kept) = (from.layer(WIDTH, 3 * WIDTH), from.layer(WIDTH, 3 * WIDTH));
        Follow { input, kept, state: vec![0.0; WIDTH], from_input: vec![0.0; 3 * WIDTH], from_state: vec![0.0; 3 * WIDTH] }
    }

    fn step(&mut self, x: &[f32]) {
        self.input.run(x, &mut self.from_input);
        self.kept.run(&self.state, &mut self.from_state);
        let (a, b) = (&self.from_input, &self.from_state);
        for (i, h) in self.state.iter_mut().enumerate() {
            let reset = sigmoid(a[i] + b[i]);
            let update = sigmoid(a[WIDTH + i] + b[WIDTH + i]);
            let new = (a[2 * WIDTH + i] + reset * b[2 * WIDTH + i]).tanh();
            *h = (1.0 - update) * new + update * *h;
        }
    }
}

struct Network {
    look: Layer,
    into: Layer,
    follow: [Follow; 2],
    out: Layer,
    /// The last [`REACH`] steps' inputs, the oldest at `at`.
    heard: Vec<[f32; 2 * BANDS]>,
    at: usize,
    seen: [f32; 2 * BANDS],
    part: [f32; GROUP * REACH],
    taken: Vec<f32>,
}

impl Network {
    fn new(weights: &'static [u8]) -> Self {
        let mut from = Reader(weights);
        let network = Network {
            look: from.layer(GROUP * REACH, 2 * BANDS),
            into: from.layer(2 * BANDS, WIDTH),
            follow: [Follow::new(&mut from), Follow::new(&mut from)],
            out: from.layer(WIDTH, BANDS),
            heard: vec![[0.0; 2 * BANDS]; REACH],
            at: 0,
            seen: [0.0; 2 * BANDS],
            part: [0.0; GROUP * REACH],
            taken: vec![0.0; WIDTH],
        };
        debug_assert!(from.0.is_empty());
        network
    }

    fn clear(&mut self) {
        self.heard.iter_mut().for_each(|x| x.fill(0.0));
        self.follow.iter_mut().for_each(|x| x.state.fill(0.0));
        self.at = 0;
    }

    /// Hears one step more.
    fn hear(&mut self, x: &[f32; 2 * BANDS]) {
        self.heard[self.at] = *x;
        self.at = (self.at + 1) % REACH;
    }

    /// The gains of the step [`LOOK`] before the last one heard.
    fn step(&mut self, gains: &mut [f32; BANDS]) {
        for group in 0..2 * BANDS / GROUP {
            for i in 0..GROUP {
                for t in 0..REACH {
                    self.part[i * REACH + t] = self.heard[(self.at + t) % REACH][group * GROUP + i];
                }
            }
            let of = group * GROUP..(group + 1) * GROUP;
            let rows = GROUP * REACH;
            let matrix = &self.look.matrix;
            self.seen[of.clone()].copy_from_slice(&self.look.bias[of.clone()]);
            for o in of {
                let row = &matrix.values[o * rows..(o + 1) * rows];
                let sum: f32 = row.iter().zip(&self.part).map(|(&w, x)| f32::from(w as i8) * x).sum();
                self.seen[o] = (self.seen[o] + matrix.scale[o] * sum).max(0.0);
            }
        }
        self.into.run(&self.seen, &mut self.taken);
        self.taken.iter_mut().for_each(|x| *x = x.max(0.0));
        let [first, second] = &mut self.follow;
        first.step(&self.taken);
        second.step(&first.state);
        self.out.run(&second.state, gains);
        gains.iter_mut().for_each(|x| *x = sigmoid(*x));
    }
}

/// What of a song is let through.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keeps {
    Band,
    Singer,
}

pub(crate) struct VoiceHold {
    frames: Frames,
    keeps: Keeps,
    network: Network,
    /// The band of each bin; none under the lowest.
    bands: Vec<Option<u8>>,
    /// The step under way: the energies of the middle and of the sides, and frames in it.
    energy: [[f32; BANDS]; 2],
    count: usize,
    /// Steps heard since the start.
    steps: usize,
    /// Each band's own level, followed from the first step with something in it: a song that comes in some bars into the
    /// mix is no sudden rise over the silence before it.
    level: [f32; BANDS],
    begun: bool,
    follow: f32,
    gains: [f32; BANDS],
    mask: Vec<f32>,
    front: Front,
    /// One over full scale, squared.
    per_full: f32,
}

/// What of a band is the singer's where `g` of it is music. On 12 test songs of MUSDB18 it takes the music down by 8.4 dB
/// for 1.3 dB of the voice, and where nobody sings by 14.
fn sung(g: f32) -> f32 {
    (1.0 - g * g).powi(2)
}

/// Keeps a singer alone in front of another song's band: about as far under the song it is taken from, whatever the
/// recording, and as loud all along.
struct Front {
    /// The bands' energies over the steps the network has yet to weigh, the next one in at `at`.
    waiting: [[f32; BANDS]; LOOK + 1],
    at: usize,
    /// The singer's power and the whole song's, followed, and the most of late.
    now: [f32; 2],
    most: [f32; 2],
    up: f32,
    follow: f32,
    fade: f32,
}

/// Where a voice is wanted against its song without the bass, dB, the most it is turned up for it, and how fast.
const FRONT_DB: f32 = -3.0;
const FRONT_UP_DB: f32 = 6.0;
const FRONT_DB_A_SECOND: f32 = 4.0;
/// The first band counted: a bass says nothing of how loud a voice is.
const FRONT_FROM: usize = 5;

impl Front {
    fn new(steps_a_second: f32) -> Self {
        let step = |s: f32| 1.0 - (-1.0 / (s * steps_a_second)).exp();
        Front { waiting: [[0.0; BANDS]; LOOK + 1], at: 0, now: [0.0; 2], most: [0.0; 2], up: 0.0, follow: step(0.3), fade: step(6.0) }
    }

    fn clear(&mut self) {
        (self.waiting, self.now, self.most, self.up) = ([[0.0; BANDS]; LOOK + 1], [0.0; 2], [0.0; 2], 0.0);
    }

    fn heard(&mut self, energy: &[[f32; BANDS]; 2]) {
        self.waiting[self.at] = std::array::from_fn(|b| energy[0][b] + energy[1][b]);
        self.at = (self.at + 1) % (LOOK + 1);
    }

    /// What the singer is turned up by, now that `share` of each band of the oldest step is the singer's.
    fn gain(&mut self, share: impl Fn(usize) -> f32) -> f32 {
        let step = &self.waiting[self.at];
        let voice: f32 = (FRONT_FROM..BANDS).map(|b| step[b] * share(b).powi(2)).sum();
        let whole: f32 = step[FRONT_FROM..].iter().sum();
        for (i, x) in [voice, whole].into_iter().enumerate() {
            self.now[i] += self.follow * (x - self.now[i]);
            self.most[i] = self.now[i].max(self.most[i] + self.fade * (self.now[i] - self.most[i]));
        }
        if self.most[0] > QUIET {
            let wanted = (FRONT_DB - 10.0 * (self.most[0] / self.most[1]).log10()).clamp(0.0, FRONT_UP_DB);
            let a_step = FRONT_DB_A_SECOND * self.follow * 0.3;
            self.up += (wanted - self.up).clamp(-a_step, a_step);
        }
        10f32.powf(self.up / 20.0)
    }
}

impl VoiceHold {
    pub fn new(rate: f64, ch: usize, keeps: Keeps) -> Self {
        // An odd frame ends a step, and its first frame is played then: one frame more than whole steps.
        let frames = Frames::new(rate, ch, STEP * REACH - 1);
        let mel = |hz: f64| 2595.0 * (1.0 + hz / 700.0).log10();
        let (low, high) = (mel(LOW_HZ), mel(HIGH_HZ));
        let spacing = 0.5 * rate / (frames.bins() - 1) as f64;
        let bands = (0..frames.bins()).map(|k| {
            let at = (mel(k as f64 * spacing) - low) / (high - low) * BANDS as f64;
            // The upper edge of a band is still in it.
            (at > 0.0).then(|| (at.ceil() as usize - 1).min(BANDS - 1) as u8)
        }).collect();
        let steps_a_second = 44_100.0 / 1_024.0;
        VoiceHold {
            network: Network::new(WEIGHTS),
            bands,
            energy: [[0.0; BANDS]; 2],
            count: 0,
            steps: 0,
            level: [0.0; BANDS],
            begun: false,
            follow: 1.0 - (-1.0 / (SETTLE_S * steps_a_second)).exp() as f32,
            gains: [1.0; BANDS],
            mask: vec![1.0; frames.bins()],
            front: Front::new(steps_a_second as f32),
            per_full: 1.0,
            keeps,
            frames,
        }
    }

    pub fn delay(&self) -> usize {
        self.frames.delay()
    }

    /// Its samples are `full` at full scale.
    pub fn full_scale(&mut self, full: f64) {
        self.per_full = (1.0 / (full * full)) as f32;
    }

    /// Forgets what played.
    pub fn clear(&mut self) {
        self.frames.clear();
        self.network.clear();
        self.energy = [[0.0; BANDS]; 2];
        (self.count, self.steps, self.begun) = (0, 0, false);
        self.gains = [1.0; BANDS];
        self.mask.fill(1.0);
        self.front.clear();
    }

    pub fn rescale(&mut self, gain: f32) {
        self.frames.rescale(gain);
        let power = gain * gain;
        self.energy.iter_mut().flatten().for_each(|e| *e *= power);
        self.level.iter_mut().for_each(|x| *x += power.max(QUIET).ln());
    }

    /// Takes a frame of the song in and gives the one [`VoiceHold::delay`] before it, without its voice.
    #[inline]
    pub fn run(&mut self, frame: &mut [f64]) {
        if self.frames.feed(frame) {
            self.weigh();
            self.frames.play(&self.mask);
        }
    }

    fn weigh(&mut self) {
        // The middle and the sides of the first two channels; one channel alone is all middle.
        let left = self.frames.newest(0);
        let right = self.frames.newest(usize::from(self.frames.ch > 1));
        for ((l, r), band) in left.iter().zip(right).zip(&self.bands) {
            if let Some(b) = band {
                self.energy[0][usize::from(*b)] += (l + r).norm_sqr() * self.per_full;
                self.energy[1][usize::from(*b)] += (l - r).norm_sqr() * self.per_full;
            }
        }
        self.count += 1;
        if self.count < STEP {
            return;
        }
        self.count = 0;
        let mut x = [0f32; 2 * BANDS];
        if !self.begun && self.energy.iter().flatten().sum::<f32>() > BEGUN {
            // As if the mix opened with it.
            self.network.clear();
            (self.steps, self.begun) = (0, true);
        }
        for b in 0..BANDS {
            let (middle, sides) = (self.energy[0][b], self.energy[1][b]);
            let now = (middle + sides + QUIET).ln();
            self.level[b] = if self.steps == 0 || !self.begun { now } else { self.level[b] + self.follow * (now - self.level[b]) };
            for (i, e) in [middle, sides].into_iter().enumerate() {
                x[2 * b + i] = ((e + QUIET).ln() - self.level[b]).clamp(-12.0, 12.0) / 4.0;
            }
        }
        self.front.heard(&self.energy);
        self.energy = [[0.0; BANDS]; 2];
        self.network.hear(&x);
        self.steps += 1;
        if self.steps > LOOK {
            self.network.step(&mut self.gains);
            let up = if self.keeps == Keeps::Singer { self.front.gain(|b| sung(self.gains[b])) } else { 1.0 };
            for (y, band) in self.mask.iter_mut().zip(&self.bands) {
                // Harder than it was trained to: on 20 excerpts of MUSDB18 the voice goes down by 15.2 dB for 3.5 dB of the
                // music, squared by 13.5 for 3.0.
                let gain = band.map(|b| self.gains[usize::from(b)]);
                *y = match self.keeps {
                    Keeps::Band => gain.map_or(1.0, |g| g.powi(4)),
                    Keeps::Singer => gain.map_or(0.0, |g| up * sung(g)),
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The exporter's test input, and what the trained network says to it.
    fn input(t: usize) -> [f32; 2 * BANDS] {
        std::array::from_fn(|b| ((t * 29 + b * 17 + t % 37 * (b / 2)) % 90) as f32 / 30.0 - 1.5)
    }

    #[test]
    fn the_network_says_what_the_trained_one_does() {
        let mut network = Network::new(WEIGHTS);
        let mut gains = [0.0; BANDS];
        let mut said = Vec::new();
        for t in 0..200 {
            network.hear(&input(t));
            if t >= LOOK {
                network.step(&mut gains);
                said.push(gains);
            }
        }
        for (t, want) in EXPECTED {
            let got = [8, 20, 32, 48].map(|b| said[t][b]);
            assert!(got.iter().zip(want).all(|(got, want)| (got - want).abs() < 2e-3), "step {t}: {got:?}");
        }
    }

    /// Let through whole, a song comes out as it went in, a delay later.
    #[test]
    fn what_is_kept_whole_is_not_changed() {
        let mut hold = VoiceHold::new(44_100.0, 2, Keeps::Band);
        let song = |i: usize| (0.4 * (i as f64 * 0.031).sin() + 0.2 * (i as f64 * 0.21).sin(), 0.3 * (i as f64 * 0.05).sin());
        let delay = hold.delay();
        assert_eq!(delay, 2048 + 13 * 512);
        let mut wrong = 0f64;
        for i in 0..4 * delay {
            let mut frame = [song(i).0, song(i).1];
            if hold.frames.feed(&mut frame) {
                hold.frames.play(&hold.mask);
            }
            if i >= 2 * delay {
                wrong = wrong.max((frame[0] - song(i - delay).0).abs()).max((frame[1] - song(i - delay).1).abs());
            }
        }
        assert!(wrong < 1e-4, "{wrong}");
    }

    /// A song that comes in after bars of silence is held as one that opens the mix is.
    #[test]
    fn silence_before_a_song_changes_nothing() {
        let held = |silence: usize| {
            let mut hold = VoiceHold::new(44_100.0, 2, Keeps::Band);
            hold.full_scale(1.0);
            let step = STEP * hold.frames.bins() / 2;
            let mut y = Vec::new();
            for i in 0..silence * step + 3 * 44_100 {
                let t = i.checked_sub(silence * step).map(|n| n as f64 / 44_100.0);
                // The last bit of a quiet recording's noise.
                let hiss = if i * 7_919 % 5 < 2 { 1.0 / 32_768.0 } else { 0.0 };
                let v = t.map_or(hiss, |t| [196.0, 392.0, 587.0].iter().map(|hz| 0.1 * (std::f64::consts::TAU * hz * t).sin()).sum::<f64>() * (1.0 + (std::f64::consts::TAU * 2.0 * t).sin()));
                let mut frame = [v, 0.8 * v];
                hold.run(&mut frame);
                if t.is_some() { y.push(frame[0]); }
            }
            y
        };
        let (at_once, later) = (held(0), held(200));
        let power = |y: &[f64]| y[44_100 / 2..].iter().map(|x| x * x).sum::<f64>();
        let apart = 10.0 * (power(&later) / power(&at_once)).log10();
        assert!(apart.abs() < 0.5, "{apart:.1} dB louder after silence");
    }

    #[test]
    fn silence_and_nonsense_stay_finite() {
        let mut hold = VoiceHold::new(48_000.0, 2, Keeps::Band);
        for i in 0..60_000 {
            let mut frame = if i % 9_001 == 0 { [f64::NAN, 1e300] } else { [0.0, 0.0] };
            hold.run(&mut frame);
            assert!(frame.iter().all(|x| x.is_finite()));
        }
    }

    const EXPECTED: [(usize, [f32; 4]); 3] = [
        (3, [0.05397, 0.45278, 0.39726, 0.48751]),
        (60, [0.14187, 0.92977, 0.13878, 0.53126]),
        (190, [0.19017, 0.73681, 0.99962, 0.52677]),
    ];

    /// Run with `--ignored --nocapture` for the cost: stereo at 44.1 kHz.
    #[test]
    #[ignore]
    fn cost() {
        let mut hold = VoiceHold::new(44_100.0, 2, Keeps::Band);
        let start = std::time::Instant::now();
        let mut sum = 0.0;
        for i in 0..60 * 44_100 {
            let mut frame = [(i as f64 * 0.031).sin(), (i as f64 * 0.05).sin()];
            hold.run(&mut frame);
            sum += frame[0];
        }
        let took = start.elapsed().as_secs_f64();
        println!("60 s of stereo in {:.1} ms: {:.2} % of one core ({sum:.3})", took * 1e3, took / 60.0 * 100.0);
    }
}
