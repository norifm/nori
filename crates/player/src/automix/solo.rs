//! A singer taken out of a song as it plays, or left as all of it: the incoming song without its voice for as long as the
//! outgoing one still sings ([`Part::Voice`](crate::types::Part)), or a voice alone over the other song's band.
//!
//! Nori's own network hears two seconds of the spectrum at a time and a quarter of a second of what is to come, in 41 bands
//! of the middle and of the sides, and says for every bin of every frame what of it is the singer's. Its layers follow the
//! bands along time in both directions and tell the bands of each other in turns. It runs with the transform where the mix
//! is made. The work on a block is spread evenly over the first half of the frames that arrive while the block before it
//! plays, and nothing is allocated after [`Solo::new`].

use rustfft::num_complex::Complex32;
use std::sync::{Arc, Mutex, Weak};
use wide::{f32x8, i16x8, i32x4};

use super::frames::Frames;
#[cfg(target_arch = "aarch64")]
use super::narrow;

/// The trained network: a file of this many bytes. The web fetches it once a mix would go by it (`web/src/worker.ts`), for
/// nobody else to wait for it; every other client has it in the program.
const SIZE: usize = 5_268_608;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
static WEIGHTS: &[u8; SIZE] = include_bytes!("../../models/solo.weights");
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
static FETCHED: std::sync::OnceLock<Box<[u8]>> = std::sync::OnceLock::new();
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
static MISSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Takes the network the web has fetched; false where these are not its bytes.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub fn fetched(bytes: Box<[u8]>) -> bool {
    bytes.len() == SIZE && { let _ = FETCHED.set(bytes); true }
}

/// Whether a mix was planned without the network for want of it.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub fn missed() -> bool {
    FETCHED.get().is_none() && MISSED.load(std::sync::atomic::Ordering::Relaxed)
}

/// The network's bytes; None where they have not come yet.
fn weights() -> Option<&'static [u8]> {
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    return Some(WEIGHTS);
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    return FETCHED.get().map(|x| &x[..]);
}

/// Whether a singer can be told from the band by now, and as fast as the song plays. A phone whose processor has no products
/// of bytes takes six times as long: more than all of a small core, where its audio may well be made.
pub(super) fn ready() -> bool {
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    if !narrow::available() {
        return false;
    }
    if cfg!(all(target_os = "android", target_arch = "arm")) {
        return false;
    }
    let ready = weights().is_some();
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    if !ready {
        MISSED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    ready
}

const SHAPE: Shape = Shape { hidden: 72, inner: 64, layers: 6 };

/// Frames of the transform in one step of the network.
const PATCH: usize = 2;
/// Steps of a block, and those heard behind it.
const BLOCK: usize = 86;
const AHEAD: usize = 11;
const STEPS: usize = BLOCK + AHEAD;
/// Frames the work on a block is spread over.
const SPREAD: usize = BLOCK;
/// Frames read ahead of the one that plays: a block has been worked on when its first one does.
const LOOK: usize = STEPS * PATCH + SPREAD - 2;
/// How many bands of how many bins, from the lowest up.
const BANDS_OF: [(usize, usize); 5] = [(12, 4), (14, 10), (8, 23), (4, 92), (3, 95)];
const BANDS: usize = 41;
const BINS: usize = 1025;
/// Values the network keeps for a band at a step, and those it makes a band's masks from.
const WIDTH: usize = 64;
const MASKS: usize = 96;
/// Middle and sides, two frames, real and imaginary.
const PER_BIN: usize = 4 * PATCH;
/// A block hears the song at its own loudness, which follows the song's this much from one to the next.
const FOLLOWS: f32 = 0.2;
/// Loudness under which there is no song yet: that of a tone about 90 dB under full scale.
const QUIET: f32 = 1e-3;
/// Of the voice that is taken out. The network is a little shy, and what is left of a singer is heard more than what is
/// missing of the music: on test songs the singer goes down by 8 dB more for 0.3 dB of the music.
const TAKEN: f32 = 1.1;

struct Shape {
    /// What a layer along time remembers of a band in one direction.
    hidden: usize,
    /// Values per channel that the bands meet in.
    inner: usize,
    layers: usize,
}

/// A matrix in the form this processor multiplies fastest.
enum Factor {
    /// Rows of a multiple of eight, one per output.
    Rows { values: Vec<i16>, scale: Vec<f32> },
    #[cfg(target_arch = "aarch64")]
    Bytes(narrow::Packed),
}

/// Where the inputs of a product are rounded to.
struct Rounded {
    rows: Vec<i16>,
    #[cfg(target_arch = "aarch64")]
    bytes: Vec<i8>,
}

struct Matrix {
    factor: Factor,
    inputs: usize,
    outputs: usize,
}

impl Matrix {
    /// Of the outputs that `which` names among those of `values`.
    fn new(values: &[u8], scale: &[f32], inputs: usize, which: impl Fn(usize) -> usize, _narrow: bool) -> Self {
        let outputs = scale.len();
        let value = |input: usize, output: usize| values[which(output) * inputs + input] as i8;
        #[cfg(target_arch = "aarch64")]
        if _narrow {
            return Matrix { factor: Factor::Bytes(narrow::Packed::new(inputs, scale, value)), inputs, outputs };
        }
        let padded = inputs.next_multiple_of(8);
        let values = (0..outputs * padded).map(|i| if i % padded < inputs { i16::from(value(i % padded, i / padded)) } else { 0 });
        Matrix { factor: Factor::Rows { values: values.collect(), scale: scale.to_vec() }, inputs, outputs }
    }

    /// `out = matrix * x` for each row of `x`.
    fn run(&self, x: &[f32], out: &mut [f32], rounded: &mut Rounded) {
        match &self.factor {
            #[cfg(target_arch = "aarch64")]
            Factor::Bytes(packed) => packed.multiply_in(x, out, &mut rounded.bytes),
            Factor::Rows { values, scale } => {
                let padded = self.inputs.next_multiple_of(8);
                let to = &mut rounded.rows[..padded];
                for (x, out) in x.chunks_exact(self.inputs).zip(out.chunks_exact_mut(self.outputs)) {
                    let top = x.iter().fold(1e-12f32, |a, v| a.max(v.abs()));
                    to[self.inputs..].fill(0);
                    to.iter_mut().zip(x).for_each(|(to, v)| *to = (v * 127.0 / top).round_ties_even() as i16);
                    for ((y, row), scale) in out.iter_mut().zip(values.chunks_exact(padded)).zip(scale) {
                        let mut sum = i32x4::ZERO;
                        for (a, b) in row.as_chunks::<8>().0.iter().zip(to.as_chunks::<8>().0) {
                            sum += i16x8::new(*a).dot(i16x8::new(*b));
                        }
                        *y = sum.reduce_add() as f32 * scale * (top / 127.0);
                    }
                }
            }
        }
    }

    /// [`Matrix::run`], and `bias` added.
    fn run_on(&self, bias: &[f32], x: &[f32], out: &mut [f32], rounded: &mut Rounded) {
        self.run(x, out, rounded);
        out.chunks_exact_mut(self.outputs).for_each(|out| out.iter_mut().zip(bias).for_each(|(y, b)| *y += b));
    }

    /// What [`Rounded`] needs for it.
    fn room(&self) -> (usize, usize) {
        match &self.factor {
            Factor::Rows { .. } => (self.inputs.next_multiple_of(8), 0),
            #[cfg(target_arch = "aarch64")]
            Factor::Bytes(packed) => (0, packed.room()),
        }
    }

    /// Products for `rows` rows.
    fn cost(&self, rows: usize) -> usize {
        self.inputs * self.outputs * rows
    }
}

/// Reads the exporter's file from the front. Matrices are signed bytes, a row and a scale per output.
struct Reader<'a> {
    bytes: &'a [u8],
    /// Whether this processor multiplies bytes.
    narrow: bool,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] {
        let (bytes, rest) = self.bytes.split_at(n);
        self.bytes = rest;
        bytes
    }

    fn floats(&mut self, n: usize) -> Vec<f32> {
        let bytes = self.take(4 * n);
        bytes.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b)).collect()
    }

    /// `count` matrices that lie one behind the other as one.
    fn matrices(&mut self, count: usize, inputs: usize, outputs: usize) -> Vec<Matrix> {
        let scale = self.floats(count * outputs);
        let each = self.take(count * outputs * inputs).chunks_exact(outputs * inputs).zip(scale.chunks_exact(outputs));
        each.map(|(values, scale)| Matrix::new(values, scale, inputs, |o| o, self.narrow)).collect()
    }

    fn matrix(&mut self, inputs: usize, outputs: usize) -> Matrix {
        self.matrices(1, inputs, outputs).remove(0)
    }
}

/// Brings each band's values to the same mean and spread, then to those it learned.
struct Norm {
    gain: Vec<f32>,
    bias: Vec<f32>,
}

impl Norm {
    fn read(from: &mut Reader) -> Self {
        Norm { gain: from.floats(WIDTH), bias: from.floats(WIDTH) }
    }

    fn run(&self, x: &[f32], out: &mut [f32]) {
        for (x, out) in x.as_chunks::<WIDTH>().0.iter().zip(out.as_chunks_mut::<WIDTH>().0) {
            let eights = || x.as_chunks::<8>().0.iter().map(|x| f32x8::new(*x));
            let mean = eights().fold(f32x8::ZERO, |a, x| a + x).reduce_add() / WIDTH as f32;
            let spread = eights().fold(f32x8::ZERO, |a, x| a + (x - mean) * (x - mean)).reduce_add() / WIDTH as f32;
            let scale = 1.0 / (spread + 1e-5).sqrt();
            for (((y, x), gain), bias) in out.iter_mut().zip(x).zip(&self.gain).zip(&self.bias) {
                *y = (x - mean) * scale * gain + bias;
            }
        }
    }
}

/// A gated recurrent layer that goes one way.
struct Follow {
    input: Matrix,
    input_bias: Vec<f32>,
    kept: Matrix,
    kept_bias: Vec<f32>,
}

impl Follow {
    fn read(from: &mut Reader, hidden: usize) -> Self {
        Follow {
            input: from.matrix(WIDTH, 3 * hidden),
            input_bias: from.floats(3 * hidden),
            kept: from.matrix(hidden, 3 * hidden),
            kept_bias: from.floats(3 * hidden),
        }
    }

    /// All bands one step on, with room for the gates' sums (reset, update, new) from the input and from the state.
    fn step(&self, x: &[f32], state: &mut [f32], sums: &mut [Vec<f32>; 2], rounded: &mut Rounded) {
        let [a, b] = sums;
        self.input.run_on(&self.input_bias, x, a, rounded);
        self.kept.run_on(&self.kept_bias, state, b, rounded);
        let hidden = self.kept.inputs;
        for ((a, b), state) in a.chunks_exact(3 * hidden).zip(b.chunks_exact(3 * hidden)).zip(state.chunks_exact_mut(hidden)) {
            let eights = |x: &[f32], gate: usize, i: usize| f32x8::new(x[gate * hidden..].as_chunks::<8>().0[i]);
            for (i, state) in state.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                let reset = sigmoid(eights(a, 0, i) + eights(b, 0, i));
                let update = sigmoid(eights(a, 1, i) + eights(b, 1, i));
                let new = tanh(eights(a, 2, i) + reset * eights(b, 2, i));
                *state = (new + update * (f32x8::new(*state) - new)).to_array();
            }
        }
    }

    fn cost(&self) -> usize {
        self.input.cost(BANDS) + self.kept.cost(BANDS)
    }
}

/// Lambert's continued fraction, off by less than 1e-4 everywhere.
fn tanh(x: f32x8) -> f32x8 {
    let x = x.fast_max(f32x8::splat(-4.97)).fast_min(f32x8::splat(4.97));
    let s = x * x;
    let up = x * (((s + 378.0) * s + 17_325.0) * s + 135_135.0);
    let down = ((s * 28.0 + 3_150.0) * s + 62_370.0) * s + 135_135.0;
    (up / down).fast_max(f32x8::splat(-1.0)).fast_min(f32x8::splat(1.0))
}

fn sigmoid(x: f32x8) -> f32x8 {
    tanh(x * 0.5) * 0.5 + 0.5
}

struct Layer {
    norm: Norm,
    /// Along time, and back.
    follow: [Follow; 2],
    out: Matrix,
    out_bias: Vec<f32>,
    /// Then the bands tell each other: per channel, every band's value to a few and those to every band.
    bands_norm: Norm,
    gather: Vec<Matrix>,
    gather_bias: Vec<f32>,
    tell: Vec<Matrix>,
}

struct Network {
    hidden: usize,
    into: Vec<Matrix>,
    level: Vec<f32>,
    layers: Vec<Layer>,
    norm: Norm,
    wide: Vec<Matrix>,
    wide_bias: Vec<f32>,
    out: Vec<(Matrix, Vec<f32>)>,
}

/// The first bin of each band and how many it has.
fn bands() -> impl Iterator<Item = (usize, usize)> {
    BANDS_OF.iter().flat_map(|&(count, bins)| std::iter::repeat_n(bins, count)).scan(0, |at, bins| {
        *at += bins;
        Some((*at - bins, bins))
    })
}

impl Network {
    fn read(bytes: &[u8], shape: &Shape, narrow: bool) -> Self {
        let from = &mut Reader { bytes, narrow };
        let &Shape { hidden, inner, layers } = shape;
        let network = Network {
            hidden,
            into: bands().map(|(_, bins)| from.matrix(PER_BIN * bins, WIDTH)).collect(),
            level: from.floats(BANDS * WIDTH),
            layers: (0..layers).map(|_| Layer {
                norm: Norm::read(from),
                follow: [Follow::read(from, hidden), Follow::read(from, hidden)],
                out: from.matrix(2 * hidden, WIDTH),
                out_bias: from.floats(WIDTH),
                bands_norm: Norm::read(from),
                gather: from.matrices(WIDTH, BANDS, inner),
                gather_bias: from.floats(WIDTH * inner),
                tell: from.matrices(WIDTH, inner, BANDS),
            }).collect(),
            norm: Norm::read(from),
            wide: (0..BANDS).map(|_| from.matrix(WIDTH, MASKS)).collect(),
            wide_bias: from.floats(BANDS * MASKS),
            // The file has the masks of the drums as well, behind those of the voice at every bin.
            out: bands().map(|(_, bins)| {
                let voice = |o: usize| o / PER_BIN * 2 * PER_BIN + o % PER_BIN;
                let scale = from.floats(2 * PER_BIN * bins);
                let values = from.take(2 * PER_BIN * bins * MASKS);
                let bias = from.floats(2 * PER_BIN * bins);
                let of = |x: &[f32]| (0..PER_BIN * bins).map(|o| x[voice(o)]).collect::<Vec<_>>();
                (Matrix::new(values, &of(&scale), MASKS, voice, narrow), of(&bias))
            }).collect(),
        };
        assert!(from.bytes.is_empty(), "the weights have another shape");
        network
    }

    /// The network in memory, once for all that use it; None before it is [`ready`].
    fn shared() -> Option<Arc<Self>> {
        static LOADED: Mutex<Weak<Network>> = Mutex::new(Weak::new());
        let mut loaded = LOADED.lock().unwrap_or_else(|broken| broken.into_inner());
        loaded.upgrade().or_else(|| {
            let bytes = weights()?;
            #[cfg(target_arch = "aarch64")]
            let narrow = narrow::available();
            #[cfg(not(target_arch = "aarch64"))]
            let narrow = false;
            let network = Arc::new(Self::read(bytes, &SHAPE, narrow));
            *loaded = Arc::downgrade(&network);
            Some(network)
        })
    }

    fn jobs(&self) -> impl Iterator<Item = Job> + use<> {
        let layers = (0..self.layers.len()).flat_map(|l| {
            let ahead = (0..STEPS).map(move |t| Job::Ahead(l, t));
            let back = (0..STEPS).rev().map(move |t| Job::Back(l, t));
            ahead.chain(back).chain((0..STEPS).map(move |t| Job::Add(l, t))).chain((0..WIDTH).map(move |c| Job::Tell(l, c)))
        });
        (0..BANDS).map(Job::Hear).chain(layers).chain((0..BANDS).map(Job::Mask))
    }

    /// About what a job takes, in products.
    fn cost(&self, job: Job) -> usize {
        match job {
            Job::Hear(b) => self.into[b].cost(STEPS),
            Job::Ahead(l, _) => self.layers[l].follow[0].cost(),
            Job::Back(l, _) => self.layers[l].follow[1].cost(),
            Job::Add(l, _) => self.layers[l].out.cost(BANDS),
            Job::Tell(l, c) => self.layers[l].gather[c].cost(STEPS) + self.layers[l].tell[c].cost(STEPS),
            Job::Mask(b) => self.wide[b].cost(BLOCK) + self.out[b].0.cost(BLOCK),
        }
    }

    fn matrices(&self) -> impl Iterator<Item = &Matrix> {
        let layers = self.layers.iter().flat_map(|l| {
            l.follow.iter().flat_map(|f| [&f.input, &f.kept]).chain([&l.out]).chain(&l.gather).chain(&l.tell)
        });
        self.into.iter().chain(layers).chain(&self.wide).chain(self.out.iter().map(|(m, _)| m))
    }
}

/// A piece of the work on a block, in the order they run.
#[derive(Clone, Copy)]
enum Job {
    /// What a band of the song is to the network, at every step.
    Hear(usize),
    /// A layer, all bands one step on, and one step back.
    Ahead(usize, usize),
    Back(usize, usize),
    /// What both directions found, added to a step.
    Add(usize, usize),
    /// One channel from band to band, at every step.
    Tell(usize, usize),
    /// What of a band is the singer's, let through or taken out of its frames.
    Mask(usize),
}

/// What is let through of a song.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keeps {
    Band,
    Singer,
}

pub(crate) struct Solo {
    frames: Frames,
    keeps: Keeps,
    network: Arc<Network>,
    jobs: Vec<(Job, usize)>,
    /// The next of them, products done of this block and of all of it.
    next: usize,
    done: usize,
    all: usize,
    /// Frames heard since the start, and the first one of the block in work.
    heard: usize,
    from: usize,
    /// The loudness blocks are heard at.
    loud: f32,
    per_full: f32,
    /// [step][band][channel], as it goes from layer to layer, and brought to one spread.
    values: Vec<f32>,
    even: Vec<f32>,
    /// [step][band][direction][hidden].
    found: Vec<f32>,
    /// Where both directions are, all bands; and where each layer was at the end of the block before.
    state: Vec<f32>,
    kept: Vec<Vec<f32>>,
    sums: [Vec<f32>; 2],
    /// Rows for the products of one band or channel.
    rows: [Vec<f32>; 2],
    rounded: Rounded,
    front: Front,
}

impl Solo {
    /// None where the network is not [`ready`].
    pub fn new(rate: f64, ch: usize, keeps: Keeps) -> Option<Self> {
        Some(Self::with(rate, ch, keeps, Network::shared()?))
    }

    fn with(rate: f64, ch: usize, keeps: Keeps, network: Arc<Network>) -> Self {
        let frames = Frames::new(rate, ch, LOOK);
        let hidden = network.hidden;
        let jobs: Vec<_> = network.jobs().map(|j| (j, network.cost(j))).collect();
        let rounded = network.matrices().map(Matrix::room).fold((0, 0), |a, b| (a.0.max(b.0), a.1.max(b.1)));
        let rows = network.matrices().map(|m| m.inputs.max(m.outputs)).max().unwrap_or(0) * STEPS;
        Solo {
            keeps,
            all: jobs.iter().map(|j| j.1).sum(),
            next: jobs.len(),
            jobs,
            done: 0,
            heard: 0,
            from: 0,
            loud: 0.0,
            per_full: 1.0,
            values: vec![0.0; STEPS * BANDS * WIDTH],
            even: vec![0.0; STEPS * BANDS * WIDTH],
            found: vec![0.0; STEPS * BANDS * 2 * hidden],
            state: vec![0.0; BANDS * hidden],
            kept: vec![vec![0.0; BANDS * hidden]; network.layers.len()],
            sums: [vec![0.0; BANDS * 3 * hidden], vec![0.0; BANDS * 3 * hidden]],
            rows: [vec![0.0; rows], vec![0.0; rows]],
            rounded: Rounded {
                rows: vec![0; rounded.0],
                #[cfg(target_arch = "aarch64")]
                bytes: vec![0; rounded.1],
            },
            front: Front::new(44_100.0 / 512.0),
            network,
            frames,
        }
    }

    pub fn delay(&self) -> usize {
        self.frames.delay()
    }

    /// Its samples are `full` at full scale.
    pub fn full_scale(&mut self, full: f64) {
        self.per_full = (1.0 / full) as f32;
    }

    /// Forgets what played.
    pub fn clear(&mut self) {
        self.frames.clear();
        self.kept.iter_mut().for_each(|x| x.fill(0.0));
        (self.next, self.heard, self.from, self.loud) = (self.jobs.len(), 0, 0, 0.0);
        self.front.clear();
    }

    pub fn rescale(&mut self, gain: f32) {
        self.frames.rescale(gain);
        self.loud *= gain;
        self.front.rescale(gain);
    }

    /// Takes a frame of the song in and gives the one [`Solo::delay`] before it, without its voice or down to it.
    #[inline]
    pub fn run(&mut self, frame: &mut [f64]) {
        if self.frames.feed(frame) {
            self.work();
            if self.keeps == Keeps::Singer {
                let up = self.front.gain(self.heard % (LOOK + 1));
                self.frames.earlier_mut(LOOK).flatten().for_each(|x| *x *= up);
            }
            self.frames.put();
        }
    }

    /// The share of the work that is due with one frame more.
    fn work(&mut self) {
        self.heard += 1;
        if let Some(over) = self.heard.checked_sub(STEPS * PATCH).filter(|n| n.is_multiple_of(BLOCK * PATCH)) {
            debug_assert_eq!(self.next, self.jobs.len());
            (self.from, self.next, self.done) = (over, 0, 0);
            self.settle();
        }
        let frames = self.heard - (self.from + STEPS * PATCH).min(self.heard) + 1;
        while self.next < self.jobs.len() && (frames >= SPREAD || self.done * SPREAD < self.all * frames) {
            let (job, cost) = self.jobs[self.next];
            self.next += 1;
            self.done += cost;
            self.work_on(job);
        }
    }

    /// Frames between the newest and the block's frame `i`.
    fn ago(&self, i: usize) -> usize {
        self.heard - 1 - self.from - i
    }

    /// How loud the block and what comes behind it are.
    fn settle(&mut self) {
        let right = usize::from(self.frames.ch > 1);
        let mut power = 0.0;
        for i in 0..STEPS * PATCH {
            let (left, right) = (self.frames.earlier(0, self.ago(i)), self.frames.earlier(right, self.ago(i)));
            // The same over middle and sides as over left and right.
            power += left.iter().zip(right).take(BINS).map(|(l, r)| l.norm_sqr() + r.norm_sqr()).sum::<f32>();
            self.front.power[(self.from + i) % (LOOK + 1)] = [0.0; 2];
        }
        let now = power / (2 * BINS * STEPS * PATCH) as f32;
        let begun = self.loud * self.per_full > QUIET;
        self.loud = if begun { ((1.0 - FOLLOWS) * self.loud * self.loud + FOLLOWS * now).sqrt() } else { now.sqrt() };
    }

    fn work_on(&mut self, job: Job) {
        let network = &self.network;
        let hidden = network.hidden;
        let step = |t: usize, size: usize| t * BANDS * size..(t + 1) * BANDS * size;
        match job {
            Job::Hear(b) => {
                self.hear(b);
                let matrix = &self.network.into[b];
                let [x, y] = &mut self.rows;
                let y = &mut y[..STEPS * WIDTH];
                matrix.run_on(&self.network.level[b * WIDTH..(b + 1) * WIDTH], &x[..STEPS * matrix.inputs], y, &mut self.rounded);
                for (y, to) in y.as_chunks::<WIDTH>().0.iter().zip(self.values.as_chunks_mut::<{ BANDS * WIDTH }>().0) {
                    to[b * WIDTH..(b + 1) * WIDTH].copy_from_slice(y);
                }
            }
            Job::Ahead(l, t) => {
                let layer = &network.layers[l];
                if t == 0 {
                    self.state.copy_from_slice(&self.kept[l]);
                }
                layer.norm.run(&self.values[step(t, WIDTH)], &mut self.even[step(t, WIDTH)]);
                layer.follow[0].step(&self.even[step(t, WIDTH)], &mut self.state, &mut self.sums, &mut self.rounded);
                if t == BLOCK - 1 {
                    self.kept[l].copy_from_slice(&self.state);
                }
                let found = self.found[step(t, 2 * hidden)].chunks_exact_mut(2 * hidden);
                found.zip(self.state.chunks_exact(hidden)).for_each(|(to, x)| to[..hidden].copy_from_slice(x));
            }
            Job::Back(l, t) => {
                if t == STEPS - 1 {
                    self.state.fill(0.0);
                }
                network.layers[l].follow[1].step(&self.even[step(t, WIDTH)], &mut self.state, &mut self.sums, &mut self.rounded);
                let found = self.found[step(t, 2 * hidden)].chunks_exact_mut(2 * hidden);
                found.zip(self.state.chunks_exact(hidden)).for_each(|(to, x)| to[hidden..].copy_from_slice(x));
            }
            Job::Add(l, t) => {
                let layer = &network.layers[l];
                let (values, change) = (&mut self.values[step(t, WIDTH)], &mut self.rows[0][..BANDS * WIDTH]);
                layer.out.run_on(&layer.out_bias, &self.found[step(t, 2 * hidden)], change, &mut self.rounded);
                values.iter_mut().zip(change).for_each(|(x, d)| *x += *d);
                layer.bands_norm.run(values, &mut self.even[step(t, WIDTH)]);
            }
            Job::Tell(l, c) => {
                let layer = &network.layers[l];
                let (gather, tell) = (&layer.gather[c], &layer.tell[c]);
                let [x, y] = &mut self.rows;
                let (x, y) = (&mut x[..STEPS * BANDS], &mut y[..STEPS * gather.outputs]);
                x.iter_mut().zip(self.even.iter().skip(c).step_by(WIDTH)).for_each(|(to, v)| *to = *v);
                gather.run_on(&layer.gather_bias[c * gather.outputs..(c + 1) * gather.outputs], x, y, &mut self.rounded);
                y.iter_mut().for_each(|v| *v = v.max(0.0));
                tell.run(y, x, &mut self.rounded);
                self.values.iter_mut().skip(c).step_by(WIDTH).zip(x).for_each(|(to, d)| *to += *d);
            }
            Job::Mask(b) => {
                let [x, y] = &mut self.rows;
                for (x, values) in x.as_chunks_mut::<WIDTH>().0.iter_mut().zip(self.values.as_chunks::<{ BANDS * WIDTH }>().0).take(BLOCK) {
                    network.norm.run(&values[b * WIDTH..(b + 1) * WIDTH], x);
                }
                let (y, bias) = (&mut y[..BLOCK * MASKS], &network.wide_bias[b * MASKS..(b + 1) * MASKS]);
                network.wide[b].run_on(bias, &x[..BLOCK * WIDTH], y, &mut self.rounded);
                y.as_chunks_mut::<8>().0.iter_mut().for_each(|v| *v = tanh(f32x8::new(*v)).to_array());
                let (out, bias) = &network.out[b];
                out.run_on(bias, y, &mut x[..BLOCK * out.outputs], &mut self.rounded);
                self.mask(b);
            }
        }
    }

    /// A band of the song at every step, as the network takes it: loud and quiet closer together, angles as they are.
    fn hear(&mut self, b: usize) {
        let Some((first, bins)) = bands().nth(b) else { return };
        let right = usize::from(self.frames.ch > 1);
        let scale = std::f32::consts::FRAC_1_SQRT_2 / (self.loud + 1e-5 / self.per_full);
        for i in 0..STEPS * PATCH {
            let (left, right) = (self.frames.earlier(0, self.ago(i)), self.frames.earlier(right, self.ago(i)));
            let row = &mut self.rows[0][i / PATCH * PER_BIN * bins..][..PER_BIN * bins];
            for (at, to) in row.chunks_mut(4 * PER_BIN).enumerate() {
                let mut z = [Complex32::default(); 8];
                for (k, z) in z.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let k = first + at * 4 + k;
                    if let (Some(l), Some(r)) = (left.get(k), right.get(k)) {
                        *z = [(l + r) * scale, (l - r) * scale];
                    }
                }
                let size = f32x8::new(z.map(|z| z.norm_sqr())) + 1e-10;
                let gain = (size.ln() * -0.35).exp().to_array();
                for (to, (z, gain)) in to.as_chunks_mut::<4>().0.iter_mut().zip(z.iter().zip(gain)) {
                    let at = i % PATCH * 2;
                    (to[at], to[at + 1]) = (z.re * gain, z.im * gain);
                }
            }
        }
    }

    /// Takes the voice out of a band of the block's frames, or everything else, now that the masks are known.
    fn mask(&mut self, b: usize) {
        let Some((first, bins)) = bands().nth(b) else { return };
        for i in 0..BLOCK * PATCH {
            let row = &self.rows[0][i / PATCH * PER_BIN * bins..][..PER_BIN * bins];
            let at = i % PATCH * 2;
            let keeps = self.keeps;
            let of = |x: &[f32; 4]| {
                let voice = Complex32::new(x[at], x[at + 1]);
                if keeps == Keeps::Singer { voice } else { Complex32::new(1.0, 0.0) - voice * TAKEN }
            };
            let masks = row.as_chunks::<PER_BIN>().0.iter().map(|x| [of(x.first_chunk().expect("four")), of(x.last_chunk().expect("four"))]);
            let (ago, counts) = (self.ago(i), self.keeps == Keeps::Singer);
            let power = &mut self.front.power[(self.from + i) % (LOOK + 1)];
            let mut channels = self.frames.earlier_mut(ago).map(|x| x.get_mut(first..).unwrap_or_default());
            let (Some(left), right) = (channels.next(), channels.next()) else { return };
            // One channel alone is all middle, and so is what a third one has.
            for x in channels {
                x.iter_mut().zip(masks.clone()).for_each(|(x, [middle, _])| *x *= middle);
            }
            let mut right = right.map(|x| x.iter_mut());
            for ((l, [middle, sides]), k) in left.iter_mut().zip(masks).zip(first..) {
                let mut same = *l;
                let r = right.as_mut().and_then(Iterator::next).unwrap_or(&mut same);
                let counted = |l: Complex32, r: Complex32| if counts && k >= FRONT_FROM_BIN { l.norm_sqr() + r.norm_sqr() } else { 0.0 };
                power[1] += counted(*l, *r);
                let (m, s) = ((*l + *r) * middle * 0.5, (*l - *r) * sides * 0.5);
                (*l, *r) = (m + s, m - s);
                power[0] += counted(*l, *r);
            }
        }
    }
}

/// Keeps a singer alone in front of another song's band: about as far under the song it is taken from, whatever the
/// recording, and as loud all along.
struct Front {
    /// The singer's power and the whole song's in each frame that is yet to play.
    power: Vec<[f32; 2]>,
    /// The same, followed, and the most of late.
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
/// The first bin counted, about 270 Hz: a bass says nothing of how loud a voice is.
const FRONT_FROM_BIN: usize = 13;

impl Front {
    fn new(frames_a_second: f32) -> Self {
        let step = |s: f32| 1.0 - (-1.0 / (s * frames_a_second)).exp();
        Front { power: vec![[0.0; 2]; LOOK + 1], now: [0.0; 2], most: [0.0; 2], up: 0.0, follow: step(0.3), fade: step(6.0) }
    }

    fn clear(&mut self) {
        self.power.fill([0.0; 2]);
        (self.now, self.most, self.up) = ([0.0; 2], [0.0; 2], 0.0);
    }

    fn rescale(&mut self, gain: f32) {
        self.power.iter_mut().chain([&mut self.now, &mut self.most]).flatten().for_each(|x| *x *= gain * gain);
    }

    /// What the singer is turned up by in the frame kept at `at`.
    fn gain(&mut self, at: usize) -> f32 {
        for (i, x) in self.power[at].into_iter().enumerate() {
            self.now[i] += self.follow * (x - self.now[i]);
            self.most[i] = self.now[i].max(self.most[i] + self.fade * (self.now[i] - self.most[i]));
        }
        if self.most[0] > 0.0 {
            let wanted = (FRONT_DB - 10.0 * (self.most[0] / self.most[1]).log10()).clamp(0.0, FRONT_UP_DB);
            let a_step = FRONT_DB_A_SECOND * self.follow * 0.3;
            self.up += (wanted - self.up).clamp(-a_step, a_step);
        }
        10f32.powf(self.up / 20.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The exporter's four and a half seconds of made-up music.
    fn example() -> Vec<[f64; 2]> {
        (0..198_450).map(|i| {
            let t = i as f64 / 44_100.0;
            let tones = [110.0, 221.0, 333.0, 880.0, 1770.0, 5200.0, 9100.0].iter().zip(1..);
            let x: f64 = tones.map(|(f, k)| (std::f64::consts::TAU * f * t + f).sin() / f64::from(k)).sum::<f64>() * (0.6 + 0.4 * (5.0 * t).sin());
            let hits = ((i as f64).powi(2) * 0.37).sin() * (-((t * 2.0) % 1.0) * 12.0).exp();
            [0.12 * x + 0.1 * hits, 0.1 * x - 0.07 * hits]
        }).collect()
    }

    /// What the network takes for the voice of `song`, frame by frame of the trained one's.
    fn voice(solo: &mut Solo, song: &[[f64; 2]]) -> Vec<[f64; 2]> {
        let mut out = Vec::new();
        for (i, x) in song.iter().chain(std::iter::repeat_n(&[0.0; 2], solo.delay())).enumerate() {
            let mut y = *x;
            solo.run(&mut y);
            if i + 1 == 3 * 512 {
                // The trained one starts with a whole frame.
                solo.heard = 0;
            }
            if let Some(x) = i.checked_sub(solo.delay()).map(|i| song[i]) {
                out.push([0, 1].map(|c| (x[c] - y[c]) / f64::from(TAKEN)));
            }
        }
        out
    }

    /// Let through whole, a song comes out as it went in, a delay later.
    #[test]
    fn what_is_kept_whole_is_not_changed() {
        let song = |i: usize| [0.4 * (i as f64 * 0.031).sin() + 0.2 * (i as f64 * 0.21).sin(), 0.3 * (i as f64 * 0.05).sin()];
        for ch in [1, 2] {
            let mut solo = Solo::new(44_100.0, ch, Keeps::Band).unwrap();
            let delay = solo.delay();
            assert_eq!(delay, 2048 + 278 * 512);
            let mut wrong = 0f64;
            for i in 0..2 * delay {
                let mut frame = song(i);
                if solo.frames.feed(&mut frame[..ch]) {
                    solo.frames.put();
                }
                if i >= delay + 2048 {
                    wrong = frame.iter().zip(song(i - delay)).take(ch).fold(wrong, |a, (x, y)| a.max((x - y).abs()));
                }
            }
            assert!(wrong < 1e-4, "{wrong}");
        }
    }

    /// A song that comes in after bars of silence is heard at its own loudness, as one that opens the mix is.
    #[test]
    fn silence_before_a_song_changes_nothing() {
        let held = |silence: usize| {
            let mut solo = Solo::new(44_100.0, 2, Keeps::Band).unwrap();
            let silence = silence * 2 * BLOCK * 512;
            let mut power = 0.0;
            for i in 0..silence + solo.delay() + 4 * 44_100 {
                let t = i.checked_sub(silence).map(|n| n as f64 / 44_100.0);
                // The last bit of a quiet recording's noise.
                let hiss = if i * 7_919 % 5 < 2 { 1.0 / 32_768.0 } else { 0.0 };
                let v = t.map_or(hiss, |t| [196.0, 392.0, 587.0].iter().map(|hz| 0.1 * (std::f64::consts::TAU * hz * t).sin()).sum::<f64>() * (1.0 + (std::f64::consts::TAU * 2.0 * t).sin()));
                let mut frame = [v, 0.8 * v];
                solo.run(&mut frame);
                if i > silence + solo.delay() + 44_100 { power += frame[0] * frame[0]; }
            }
            power
        };
        let apart = 10.0 * (held(3) / held(0)).log10();
        assert!(apart.abs() < 0.5, "{apart:.1} dB louder after silence");
    }

    /// Whatever its samples are at full scale and however loud it is, the same is taken out of a song.
    #[test]
    fn scale_changes_nothing() {
        let song = &example()[..160_000];
        let made = |full: f64, at: usize| {
            let mut solo = Solo::new(44_100.0, 2, Keeps::Singer).unwrap();
            solo.full_scale(full);
            let mut out = Vec::new();
            for i in 0..song.len() + solo.delay() {
                if i == at {
                    solo.rescale(0.5);
                }
                let gain = if i < at { full } else { 0.5 * full };
                let mut frame = song.get(i).map_or([0.0; 2], |x| x.map(|x| x * gain));
                solo.run(&mut frame);
                if i >= solo.delay() {
                    out.push(frame[0] / gain);
                }
            }
            out
        };
        let whole = made(1.0, usize::MAX);
        let level = (song.iter().map(|x| x[0] * x[0]).sum::<f64>() / song.len() as f64).sqrt();
        for (full, at) in [(32_768.0, usize::MAX), (1.0, 120_000)] {
            let off = whole.iter().zip(made(full, at)).skip(2048).fold(0f64, |a, (x, y)| a.max((x - y).abs()));
            assert!(off < 0.01 * level, "{off} of {level}");
        }
    }

    #[test]
    fn silence_and_nonsense_stay_finite() {
        let mut solo = Solo::new(48_000.0, 2, Keeps::Singer).unwrap();
        for i in 0..400_000 {
            let mut frame = if i % 9_001 == 0 { [f64::NAN, 1e300] } else { [0.0, 0.0] };
            solo.run(&mut frame);
            assert!(frame.iter().all(|x| x.is_finite()));
        }
    }

    /// Other rates and channels than those it learned.
    #[test]
    fn any_format_plays() {
        for (rate, ch) in [(22_050.0, 1), (96_000.0, 2), (48_000.0, 6)] {
            let mut solo = Solo::new(rate, ch, Keeps::Band).unwrap();
            let mut power = [0.0; 2];
            for i in 0..solo.delay() + rate as usize {
                let v = 0.3 * (i as f64 / rate * 60.0 * std::f64::consts::TAU).sin();
                let mut frame = [v; 6];
                solo.run(&mut frame[..ch]);
                if i > solo.delay() {
                    power = [power[0] + v * v, power[1] + frame[ch - 1] * frame[ch - 1]];
                }
            }
            let lost = 10.0 * (power[0] / power[1]).log10();
            assert!(lost.abs() < 1.0, "{rate} Hz, {ch} channels: a bass goes down by {lost:.1} dB");
        }
    }

    /// With folders of the exporter's files: `SOLO="<folder> <folder>" cargo test … solo::tests::files -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the exporter's test files"]
    fn files() {
        let begun = std::time::Instant::now();
        let quick = Network::shared().unwrap();
        println!("ready after {:?}", begun.elapsed());
        for folder in std::env::var("SOLO").unwrap().split(' ') {
            let read = |name: &str| -> Vec<f32> {
                let bytes = std::fs::read(std::path::Path::new(folder).join(name)).unwrap();
                bytes.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b)).collect()
            };
            let (input, want) = (read("solo.input.f32"), read("solo.output.f32"));
            let song: Vec<[f64; 2]> = (0..input.len() / 2).map(|i| [input[i], input[input.len() / 2 + i]].map(f64::from)).collect();
            for (kind, network) in [("bytes", quick.clone()), ("rows", Arc::new(Network::read(WEIGHTS, &SHAPE, false)))] {
                let mut solo = Solo::with(44_100.0, 2, Keeps::Band, network);
                let begun = std::time::Instant::now();
                let got = voice(&mut solo, &song);
                let took = begun.elapsed().as_secs_f64() / (song.len() + solo.delay()) as f64 * 44_100.0;
                let n = want.len() / 4;
                let (mut power, mut error) = (0.0, 0.0);
                // The trained one hears no silence behind the last block.
                for i in 2048..n - 3 * 88_200 {
                    for c in 0..2 {
                        let want = f64::from(want[c * n + i]);
                        power += want * want;
                        error += (got[i][c] - want).powi(2);
                    }
                }
                let level = (power / (2 * n) as f64).sqrt();
                println!("{folder} {kind}: {:.1} dB under a voice of {:.1} dB, {:.2} % of a core", 10.0 * (power / error).log10(), 20.0 * level.log10(), took * 100.0);
            }
        }
    }
}
