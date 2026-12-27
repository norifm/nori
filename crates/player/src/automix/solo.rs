//! A singer taken out of a passage of a song: the incoming song without its voice for as long as the outgoing one still
//! sings ([`Part::Voice`](crate::types::Part)).
//!
//! Nori's own network hears seconds of the spectrum at a time and a little of what is to come, in 41 bands of the middle
//! and of the sides, and says for every bin of every frame what of it is the singer's. Its layers follow the bands along
//! time in both directions and tell the bands of each other in turns. It is far too much work for the thread that mixes:
//! [`crate::apart`] runs it ahead of the mix, a piece at a time.

use rustfft::num_complex::Complex32;
use std::sync::{Arc, Mutex, Weak};
use wide::{f32x8, i16x8, i32x4};

use super::frames::Frames;
use super::trust::TAKEN;
#[cfg(target_arch = "aarch64")]
use super::narrow;

/// The trained network. The web fetches it once a mix would go by it (`web/src/worker.ts`), for nobody else to wait for it;
/// every other client has it in the program.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
static WEIGHTS: &[u8] = nori_beat_model::SOLO;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
static FETCHED: std::sync::OnceLock<Box<[u8]>> = std::sync::OnceLock::new();
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
static MISSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Takes the network the web has fetched; false where these are not one's bytes.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub fn fetched(bytes: Box<[u8]>) -> bool {
    Shape::current(&bytes) && { let _ = FETCHED.set(bytes); true }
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

/// Whether this processor gets a passage done while a song plays. An ARM without products of bytes takes six times as long:
/// minutes of a small core for every mix. A browser's engine without vectors is no faster.
fn fast_enough() -> bool {
    #[cfg(target_arch = "aarch64")]
    return narrow::available();
    #[cfg(not(target_arch = "aarch64"))]
    return !cfg!(any(target_arch = "arm", all(target_arch = "wasm32", not(target_feature = "simd128"))));
}

/// Whether a singer can be told from the band by now, and soon enough.
pub(crate) fn ready() -> bool {
    if !fast_enough() {
        return false;
    }
    let ready = weights().is_some();
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    if !ready {
        MISSED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    ready
}

/// The shape of the first files, which do not say it themselves.
const FIRST: Shape = Shape { width: 64, hidden: 72, inner: 64, layers: 6, masks: 96, sources: 2, block: 86, ahead: 11 };
/// What a file that does begins with; the numbers of [`Shape`] follow in their order, 32 bits each.
const MARK: &[u8] = b"SOLO";

/// Frames of the transform in one step of the network.
const PATCH: usize = 2;
/// How many bands of how many bins, from the lowest up.
const BANDS_OF: [(usize, usize); 5] = [(12, 4), (14, 10), (8, 23), (4, 92), (3, 95)];
const BANDS: usize = 41;
const BINS: usize = 1025;
/// Middle and sides, two frames, real and imaginary.
const PER_BIN: usize = 4 * PATCH;
/// A block hears the song at its own loudness, which follows the song's this much from one to the next.
const FOLLOWS: f32 = 0.2;
/// Loudness under which there is no song yet: that of a tone about 90 dB under full scale.
const QUIET: f32 = 1e-3;

/// What stays of a bin of which the network takes `voice` for the singer's. Where most of it is, what the subtraction leaves is
/// mostly the singer too, so it goes down by the voice's share once more: the music under a singer is thinner for it, not
/// what plays beside one.
fn without(voice: Complex32) -> Complex32 {
    let left = Complex32::new(1.0, 0.0) - voice * TAKEN;
    let power = left.norm_sqr();
    left * (power / (power + voice.norm_sqr() + 1e-12)).sqrt()
}

/// How large a network is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    /// Values the network keeps for a band at a step.
    width: usize,
    /// What a layer along time remembers of a band in one direction.
    hidden: usize,
    /// Values per channel that the bands meet in.
    inner: usize,
    layers: usize,
    /// Values a band's masks are made from, and how many parts of the song there are masks for: the voice's come first.
    masks: usize,
    sources: usize,
    /// Steps of a block, and those heard behind it.
    block: usize,
    ahead: usize,
}

impl Shape {
    /// During an update the web can still serve the wider voice model.
    /// Both use the same timing. The old two-source file is too large.
    #[cfg(any(test, all(target_arch = "wasm32", target_os = "unknown")))]
    fn current(bytes: &[u8]) -> bool {
        let wide = Shape { sources: 1, ..FIRST };
        Self::of(bytes).is_some_and(|(s, _)| s == Shape { masks: 64, ..wide } || s == wide)
    }

    /// That of a file, and the rest of the file; None where it is none that runs here.
    fn of(bytes: &[u8]) -> Option<(Shape, &[u8])> {
        let Some(bytes) = bytes.strip_prefix(MARK) else { return (bytes.len() == FIRST.size()).then_some((FIRST, bytes)) };
        let (numbers, rest) = bytes.split_at_checked(8 * 4)?;
        let [width, hidden, inner, layers, masks, sources, block, ahead] = std::array::from_fn(|i| u32::from_le_bytes(numbers.as_chunks().0[i]) as usize);
        let shape = Shape { width, hidden, inner, layers, masks, sources, block, ahead };
        // Bound both the file and the runner's scratch space before multiplying dimensions, even on 32-bit machines.
        let fits = [width, hidden, masks].iter().all(|n| n.is_multiple_of(8))
            && [width, hidden, inner, masks, block].iter().all(|n| (1..=256).contains(n))
            && (1..=16).contains(&layers) && (1..=8).contains(&sources) && ahead <= 256 - block;
        (fits && rest.len() == shape.size()).then_some((shape, rest))
    }

    /// Bytes of a network's file behind its shape.
    fn size(&self) -> usize {
        let &Shape { width, hidden, inner, layers, masks, sources, .. } = self;
        let matrix = |inputs: usize, outputs: usize| outputs * (inputs + 4);
        let follow = matrix(width, 3 * hidden) + matrix(hidden, 3 * hidden) + 2 * 4 * 3 * hidden;
        let tell = width * (matrix(BANDS, inner) + 4 * inner + matrix(inner, BANDS));
        let layer = 2 * follow + matrix(2 * hidden, width) + 4 * width + tell + 2 * 8 * width;
        let ends = bands().map(|(_, bins)| matrix(PER_BIN * bins, width) + matrix(masks, sources * PER_BIN * bins) + 4 * sources * PER_BIN * bins).sum::<usize>();
        ends + layers * layer + BANDS * (4 * width + matrix(width, masks) + 4 * masks) + 8 * width
    }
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

/// Round a row to signed bytes. Using a reciprocal can move an input across a rounding boundary.
fn round_row(x: &[f32], to: &mut [i16]) -> f32 {
    let (whole, rest) = x.as_chunks::<8>();
    let peak = whole.iter().fold(f32x8::ZERO, |a, v| a.max(f32x8::from_array(v.map(f32::abs))));
    let top = rest.iter().fold(peak.reduce_max().max(1e-12), |a, v| a.max(v.abs()));
    to[x.len()..].fill(0);
    for (to, v) in to.as_chunks_mut::<8>().0.iter_mut().zip(whole) {
        let rounded = (f32x8::from_array(v.map(|v| v * 127.0)) / top).round_int();
        *to = i16x8::from_i32x8_saturate(rounded).to_array();
    }
    to[whole.len() * 8..].iter_mut().zip(rest).for_each(|(to, v)| *to = (v * 127.0 / top).round_ties_even() as i16);
    top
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
                    let top = round_row(x, to);
                    let mut multiply = |input: &[i16]| {
                        for ((y, row), scale) in out.iter_mut().zip(values.chunks_exact(input.len())).zip(scale) {
                            let pairs = row.as_chunks::<8>().0.iter().zip(input.as_chunks::<8>().0)
                                .map(|(&a, &b)| (i16x8::from_array(a), i16x8::from_array(b)));
                            // NEON can accumulate the low and high halves directly. A pairwise dot needs extra shuffles.
                            let sum = if cfg!(target_arch = "aarch64") {
                                pairs.fold(wide::i32x8::ZERO, |s, (a, b)| s + a.widening_mul(b)).reduce_add()
                            } else {
                                pairs.fold(i32x4::ZERO, |s, (a, b)| s + a.dot(b)).reduce_add()
                            };
                            *y = sum as f32 * scale * (top / 127.0);
                        }
                    };
                    // Unroll the common band, recurrent and mask widths where the processor has a pairwise dot.
                    match padded {
                        _ if cfg!(target_arch = "aarch64") => multiply(to),
                        48 => multiply(&to[..48]),
                        64 => multiply(&to[..64]),
                        72 => multiply(&to[..72]),
                        96 => multiply(&to[..96]),
                        _ => multiply(to),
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

    /// One matrix as two, each over half of the inputs.
    fn halves(&mut self, inputs: usize, outputs: usize) -> [Matrix; 2] {
        let (scale, half) = (self.floats(outputs), inputs / 2);
        let rows = self.take(outputs * inputs);
        [0, half].map(|first| {
            let values: Vec<u8> = rows.chunks_exact(inputs).flat_map(|row| &row[first..first + half]).copied().collect();
            Matrix::new(&values, &scale, half, |o| o, self.narrow)
        })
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
    fn read(from: &mut Reader, width: usize) -> Self {
        Norm { gain: from.floats(width), bias: from.floats(width) }
    }

    fn run(&self, x: &[f32], out: &mut [f32]) {
        let width = self.gain.len();
        if width == FIRST.width {
            self.normalize(x, out, FIRST.width);
        } else {
            self.normalize(x, out, width);
        }
    }

    // Give the compiler the trained width so it can unroll the reductions without changing their order.
    #[inline(always)]
    fn normalize(&self, x: &[f32], out: &mut [f32], width: usize) {
        let (gain, bias) = (&self.gain[..width], &self.bias[..width]);
        for (x, out) in x.chunks_exact(width).zip(out.chunks_exact_mut(width)) {
            let eights = || x.as_chunks::<8>().0.iter().map(|x| f32x8::from_array(*x));
            let mean = eights().fold(f32x8::ZERO, |a, x| a + x).reduce_add() / width as f32;
            let spread = eights().fold(f32x8::ZERO, |a, x| a + (x - mean) * (x - mean)).reduce_add() / width as f32;
            let scale = 1.0 / (spread + 1e-5).sqrt();
            for (((y, x), gain), bias) in out.iter_mut().zip(x).zip(gain).zip(bias) {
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
    fn read(from: &mut Reader, width: usize, hidden: usize) -> Self {
        Follow {
            input: from.matrix(width, 3 * hidden),
            input_bias: from.floats(3 * hidden),
            kept: from.matrix(hidden, 3 * hidden),
            kept_bias: from.floats(3 * hidden),
        }
    }

    /// All bands one step on, with room for the gates' sums (reset, update, new) from the input and from the state.
    fn step(&self, x: &[f32], state: &mut [f32], sums: &mut [Vec<f32>; 2], rounded: &mut Rounded) {
        let [a, b] = sums;
        let gates = 3 * state.len();
        let (a, b) = (&mut a[..gates], &mut b[..gates]);
        self.input.run(x, a, rounded);
        self.kept.run(state, b, rounded);
        let hidden = self.kept.inputs;
        if hidden == FIRST.hidden {
            self.update(a, b, state, FIRST.hidden);
        } else {
            self.update(a, b, state, hidden);
        }
    }

    #[inline(always)]
    fn update(&self, a: &[f32], b: &[f32], state: &mut [f32], hidden: usize) {
        let (input_bias, kept_bias) = (&self.input_bias[..3 * hidden], &self.kept_bias[..3 * hidden]);
        for ((a, b), state) in a.chunks_exact(3 * hidden).zip(b.chunks_exact(3 * hidden)).zip(state.chunks_exact_mut(hidden)) {
            for (i, state) in state.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                // Add each bias as we read its gate, saving two passes over the sums.
                let gate = |g: usize| {
                    let at = g * (hidden / 8) + i;
                    let read = |x: &[f32]| f32x8::from_array(x.as_chunks::<8>().0[at]);
                    (read(a) + read(input_bias), read(b) + read(kept_bias))
                };
                let (x, h) = gate(0);
                let reset = sigmoid(x + h);
                let (x, h) = gate(1);
                let update = sigmoid(x + h);
                let (x, h) = gate(2);
                let new = tanh(x + reset * h);
                *state = (new + update * (f32x8::from_array(*state) - new)).to_array();
            }
        }
    }
}

/// Lambert's continued fraction, off by less than 1e-4 everywhere.
fn tanh(x: f32x8) -> f32x8 {
    // Keep these as vectors. A scalar on the right can build a new splat on every gate.
    const LIMIT: f32x8 = f32x8::splat(4.97);
    const BASE: f32x8 = f32x8::splat(135_135.);
    const P2: f32x8 = f32x8::splat(378.);
    const P1: f32x8 = f32x8::splat(17_325.);
    const Q3: f32x8 = f32x8::splat(28.);
    const Q2: f32x8 = f32x8::splat(3_150.);
    const Q1: f32x8 = f32x8::splat(62_370.);
    let x = x.fast_max(-LIMIT).fast_min(LIMIT);
    let s = x * x;
    let up = x * (((s + P2) * s + P1) * s + BASE);
    let down = ((s * Q3 + Q2) * s + Q1) * s + BASE;
    (up / down).fast_max(-f32x8::ONE).fast_min(f32x8::ONE)
}

fn sigmoid(x: f32x8) -> f32x8 {
    tanh(x * f32x8::HALF) * f32x8::HALF + f32x8::HALF
}

struct Layer {
    norm: Norm,
    /// Along time, and back.
    follow: [Follow; 2],
    /// What each direction adds to a band.
    out: [Matrix; 2],
    out_bias: Vec<f32>,
    /// Then the bands tell each other: per channel, every band's value to a few and those to every band.
    bands_norm: Norm,
    gather: Vec<Matrix>,
    gather_bias: Vec<f32>,
    tell: Vec<Matrix>,
}

struct Network {
    shape: Shape,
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
    /// None where the bytes are no network.
    fn read(bytes: &[u8], narrow: bool) -> Option<Self> {
        let (shape, bytes) = Shape::of(bytes)?;
        let Shape { width, hidden, inner, layers, masks, sources, .. } = shape;
        let from = &mut Reader { bytes, narrow };
        let network = Network {
            shape,
            into: bands().map(|(_, bins)| from.matrix(PER_BIN * bins, width)).collect(),
            level: from.floats(BANDS * width),
            layers: (0..layers).map(|_| Layer {
                norm: Norm::read(from, width),
                follow: [Follow::read(from, width, hidden), Follow::read(from, width, hidden)],
                out: from.halves(2 * hidden, width),
                out_bias: from.floats(width),
                bands_norm: Norm::read(from, width),
                gather: from.matrices(width, BANDS, inner),
                gather_bias: from.floats(width * inner),
                tell: from.matrices(width, inner, BANDS),
            }).collect(),
            norm: Norm::read(from, width),
            wide: (0..BANDS).map(|_| from.matrix(width, masks)).collect(),
            wide_bias: from.floats(BANDS * masks),
            // Those of the other parts are behind the voice at every bin.
            out: bands().map(|(_, bins)| {
                let outputs = sources * PER_BIN * bins;
                let scale = from.floats(outputs);
                let values = from.take(outputs * masks);
                let bias = from.floats(outputs);
                if sources == 1 {
                    return (Matrix::new(values, &scale, masks, |o| o, narrow), bias);
                }
                let voice = |o: usize| o / PER_BIN * sources * PER_BIN + o % PER_BIN;
                let of = |x: &[f32]| (0..PER_BIN * bins).map(|o| x[voice(o)]).collect::<Vec<_>>();
                (Matrix::new(values, &of(&scale), masks, voice, narrow), of(&bias))
            }).collect(),
        };
        debug_assert!(from.bytes.is_empty());
        Some(network)
    }

    /// The network in memory, once for all that use it; None before its bytes have come.
    fn shared() -> Option<Arc<Self>> {
        static LOADED: Mutex<Weak<Network>> = Mutex::new(Weak::new());
        let mut loaded = LOADED.lock().unwrap_or_else(|broken| broken.into_inner());
        loaded.upgrade().or_else(|| {
            let bytes = weights()?;
            #[cfg(target_arch = "aarch64")]
            let narrow = narrow::available();
            #[cfg(not(target_arch = "aarch64"))]
            let narrow = false;
            let network = Arc::new(Self::read(bytes, narrow)?);
            *loaded = Arc::downgrade(&network);
            Some(network)
        })
    }

    /// The work on a block heard as `steps`, in order.
    fn jobs(&self, steps: usize) -> impl Iterator<Item = Job> + use<> {
        let width = self.shape.width;
        let layers = (0..self.layers.len()).flat_map(move |l| {
            let ahead = (0..steps).map(move |t| Job::Ahead(l, t));
            let back = (0..steps).rev().map(move |t| Job::Back(l, t));
            ahead.chain(back).chain((0..width).map(move |c| Job::Tell(l, c)))
        });
        (0..BANDS).map(Job::Hear).chain(layers).chain((0..BANDS).map(Job::Mask))
    }

    fn matrices(&self) -> impl Iterator<Item = &Matrix> {
        let layers = self.layers.iter().flat_map(|l| {
            l.follow.iter().flat_map(|f| [&f.input, &f.kept]).chain(&l.out).chain(&l.gather).chain(&l.tell)
        });
        self.into.iter().chain(layers).chain(&self.wide).chain(self.out.iter().map(|(m, _)| m))
    }
}

/// A piece of the work on a block, in the order they run.
#[derive(Clone, Copy)]
enum Job {
    /// What a band of the song is to the network, at every step.
    Hear(usize),
    /// A layer, all bands one step on, and one step back. What each finds is added to the step.
    Ahead(usize, usize),
    Back(usize, usize),
    /// One channel from band to band, at every step.
    Tell(usize, usize),
    /// What of a band is the singer's, taken out of its frames.
    Mask(usize),
}

pub(crate) struct Solo {
    frames: Frames,
    network: Arc<Network>,
    /// Steps of a block, and of it with what is heard behind it.
    block: usize,
    steps: usize,
    jobs: Vec<Job>,
    /// The next of them; all are done while no block waits.
    next: usize,
    /// Frames heard since the start, and the first one of the block in work.
    heard: usize,
    from: usize,
    /// The loudness blocks are heard at.
    loud: f32,
    /// [step][band][channel], as it goes from layer to layer, and brought to one spread.
    values: Vec<f32>,
    even: Vec<f32>,
    /// Where a direction is, all bands; and where each layer was at the end of the block before.
    state: Vec<f32>,
    kept: Vec<Vec<f32>>,
    /// The gates' sums during a step, rows of one product between steps.
    sums: [Vec<f32>; 2],
    rounded: Rounded,
    /// What stays of a bin for what of it is the singer's.
    stays: fn(Complex32) -> Complex32,
}

impl Solo {
    /// For a passage of `len` samples, which it hears in equal blocks no longer than those the network learned with. None
    /// where the network is not [`ready`]: a mix may have been planned on another device.
    pub fn new(rate: f64, ch: usize, len: usize) -> Option<Self> {
        let network = ready().then(Network::shared).flatten()?;
        let (window, hop) = Frames::sizes(rate);
        let steps = (len + window).div_ceil(hop * PATCH);
        let block = steps.div_ceil(steps.div_ceil(network.shape.block));
        Some(Self::with(rate, ch, network, block))
    }

    fn with(rate: f64, ch: usize, network: Arc<Network>, block: usize) -> Self {
        let Shape { width, hidden, ahead, inner, masks, .. } = network.shape;
        let steps = block + ahead;
        let jobs: Vec<_> = network.jobs(steps).collect();
        let rounded = network.matrices().map(Matrix::room).fold((0, 0), |a, b| (a.0.max(b.0), a.1.max(b.1)));
        // Before the first layer and after the last, the normalized steps can hold a band's bins.
        let bins = network.into.iter().map(|m| m.inputs).max().unwrap_or(0);
        let even = steps * (BANDS * width).max(bins);
        let gates = BANDS * 3 * hidden;
        let rows = BANDS * steps.max(width);
        let projected = (steps * width.max(inner)).max(block * masks);
        Solo {
            // A block's first frame plays once the last one it hears is here.
            frames: Frames::new(rate, ch, steps * PATCH - 1),
            block,
            steps,
            next: jobs.len(),
            jobs,
            heard: 0,
            from: 0,
            loud: 0.0,
            values: vec![0.0; steps * BANDS * width],
            even: vec![0.0; even],
            state: vec![0.0; BANDS * hidden],
            kept: vec![vec![0.0; BANDS * hidden]; network.layers.len()],
            sums: [vec![0.0; gates.max(rows)], vec![0.0; gates.max(projected)]],
            rounded: Rounded {
                rows: vec![0; rounded.0],
                #[cfg(target_arch = "aarch64")]
                bytes: vec![0; rounded.1],
            },
            stays: without,
            network,
        }
    }

    pub fn delay(&self) -> usize {
        self.frames.delay()
    }

    /// Takes a frame of the song in and gives the one [`Solo::delay`] before it, without its voice. Whether a block waits to
    /// be worked on: [`Solo::step`] then comes before the next frame, until it says there is no more.
    #[inline]
    pub fn feed(&mut self, frame: &mut [f64]) -> bool {
        if !self.frames.feed(frame) {
            return false;
        }
        self.heard += 1;
        let begins = self.heard.checked_sub(self.steps * PATCH).filter(|n| n.is_multiple_of(self.block * PATCH));
        match begins {
            Some(from) => {
                (self.from, self.next) = (from, 0);
                self.settle();
            }
            None => self.frames.put(),
        }
        begins.is_some()
    }

    /// Does a piece of the work on a block, a few milliseconds at most; whether there is more.
    pub fn step(&mut self) -> bool {
        let Some(&job) = self.jobs.get(self.next) else { return false };
        self.work_on(job);
        self.next += 1;
        let more = self.next < self.jobs.len();
        if !more {
            self.frames.put();
        }
        more
    }

    /// Frames between the newest and the block's frame `i`.
    fn ago(&self, i: usize) -> usize {
        self.heard - 1 - self.from - i
    }

    /// How loud the block and what comes behind it are.
    fn settle(&mut self) {
        let right = usize::from(self.frames.ch > 1);
        let mut power = 0.0;
        for i in 0..self.steps * PATCH {
            let (left, right) = (self.frames.earlier(0, self.ago(i)), self.frames.earlier(right, self.ago(i)));
            // The same over middle and sides as over left and right.
            power += left.iter().zip(right).take(BINS).map(|(l, r)| l.norm_sqr() + r.norm_sqr()).sum::<f32>();
        }
        let now = power / (2 * BINS * self.steps * PATCH) as f32;
        let begun = self.loud > QUIET;
        self.loud = if begun { ((1.0 - FOLLOWS) * self.loud * self.loud + FOLLOWS * now).sqrt() } else { now.sqrt() };
    }

    fn work_on(&mut self, job: Job) {
        let network = &self.network;
        let Shape { width, masks, .. } = network.shape;
        let (block, steps) = (self.block, self.steps);
        let step = |t: usize, size: usize| t * BANDS * size..(t + 1) * BANDS * size;
        // The last layer reads future steps for its reverse direction, but no later layer uses their outputs.
        let outputs = |l: usize| if l + 1 == network.layers.len() { block } else { steps };
        match job {
            Job::Hear(b) => {
                self.hear(b);
                let matrix = &self.network.into[b];
                let (x, y) = (&mut self.even, &mut self.sums[1]);
                let y = &mut y[..steps * width];
                matrix.run_on(&self.network.level[b * width..(b + 1) * width], &x[..steps * matrix.inputs], y, &mut self.rounded);
                for (y, to) in y.chunks_exact(width).zip(self.values.chunks_exact_mut(BANDS * width)) {
                    to[b * width..(b + 1) * width].copy_from_slice(y);
                }
            }
            Job::Ahead(l, t) => {
                let layer = &network.layers[l];
                if t == 0 {
                    self.state.copy_from_slice(&self.kept[l]);
                }
                layer.norm.run(&self.values[step(t, width)], &mut self.even[step(t, width)]);
                if t >= outputs(l) {
                    return;
                }
                layer.follow[0].step(&self.even[step(t, width)], &mut self.state, &mut self.sums, &mut self.rounded);
                if t == block - 1 {
                    self.kept[l].copy_from_slice(&self.state);
                }
                let change = &mut self.sums[0][..BANDS * width];
                layer.out[0].run(&self.state, change, &mut self.rounded);
                self.values[step(t, width)].iter_mut().zip(change).for_each(|(x, d)| *x += *d);
            }
            Job::Back(l, t) => {
                let layer = &network.layers[l];
                if t == steps - 1 {
                    self.state.fill(0.0);
                }
                layer.follow[1].step(&self.even[step(t, width)], &mut self.state, &mut self.sums, &mut self.rounded);
                if t >= outputs(l) {
                    return;
                }
                let (values, change) = (&mut self.values[step(t, width)], &mut self.sums[0][..BANDS * width]);
                layer.out[1].run_on(&layer.out_bias, &self.state, change, &mut self.rounded);
                values.iter_mut().zip(change).for_each(|(x, d)| *x += *d);
                // Neither direction needs what this step was any more.
                layer.bands_norm.run(values, &mut self.even[step(t, width)]);
            }
            Job::Tell(l, c) => {
                let layer = &network.layers[l];
                let steps = outputs(l);
                let (gather, tell) = (&layer.gather[c], &layer.tell[c]);
                let [x, y] = &mut self.sums;
                let (first, rest) = x.split_at_mut(steps * BANDS);
                let y = &mut y[..steps * gather.outputs];
                let mut run = |x: &mut [f32]| {
                    gather.run_on(&layer.gather_bias[c * gather.outputs..(c + 1) * gather.outputs], x, y, &mut self.rounded);
                    y.iter_mut().for_each(|v| *v = v.max(0.0));
                    tell.run(y, x, &mut self.rounded);
                };
                // Adjacent channels touch the same cache lines. When two fit in the gate scratch,
                // read both on the first job and add both residuals on the second.
                match rest.get_mut(..first.len()) {
                    Some(second) if c.is_multiple_of(2) => {
                        let pairs = self.even.as_chunks::<2>().0.iter().skip(c / 2).step_by(width / 2);
                        for ((a, b), pair) in first.iter_mut().zip(second).zip(pairs) {
                            [*a, *b] = *pair;
                        }
                        run(first);
                    }
                    Some(second) => {
                        run(second);
                        let pairs = self.values.as_chunks_mut::<2>().0.iter_mut().skip(c / 2).step_by(width / 2);
                        for ((a, b), pair) in first.iter().zip(second.iter()).zip(pairs) {
                            pair[0] += a;
                            pair[1] += b;
                        }
                    }
                    None => {
                        first.iter_mut().zip(self.even.iter().skip(c).step_by(width)).for_each(|(to, v)| *to = *v);
                        run(first);
                        self.values.iter_mut().skip(c).step_by(width).zip(first).for_each(|(to, d)| *to += *d);
                    }
                }
            }
            Job::Mask(b) => {
                let (x, y) = (&mut self.even, &mut self.sums[1]);
                for (x, values) in x.chunks_exact_mut(width).zip(self.values.chunks_exact(BANDS * width)).take(block) {
                    network.norm.run(&values[b * width..(b + 1) * width], x);
                }
                let (y, bias) = (&mut y[..block * masks], &network.wide_bias[b * masks..(b + 1) * masks]);
                network.wide[b].run_on(bias, &x[..block * width], y, &mut self.rounded);
                y.as_chunks_mut::<8>().0.iter_mut().for_each(|v| *v = tanh(f32x8::from_array(*v)).to_array());
                let (out, bias) = &network.out[b];
                out.run_on(bias, y, &mut x[..block * out.outputs], &mut self.rounded);
                self.mask(b);
            }
        }
    }

    /// A band of the song at every step, as the network takes it: loud and quiet closer together, angles as they are.
    fn hear(&mut self, b: usize) {
        let Some((first, bins)) = bands().nth(b) else { return };
        const FLOOR: f32x8 = f32x8::splat(1e-10);
        const POWER: f32x8 = f32x8::splat(-0.35);
        let (right, steps) = (usize::from(self.frames.ch > 1), self.steps);
        let scale = std::f32::consts::FRAC_1_SQRT_2 / (self.loud + 1e-5);
        for i in 0..steps * PATCH {
            let (left, right) = (self.frames.earlier(0, self.ago(i)), self.frames.earlier(right, self.ago(i)));
            let row = &mut self.even[i / PATCH * PER_BIN * bins..][..PER_BIN * bins];
            for (at, to) in row.chunks_mut(4 * PER_BIN).enumerate() {
                let mut z = [Complex32::default(); 8];
                for (k, z) in z.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let k = first + at * 4 + k;
                    if let (Some(l), Some(r)) = (left.get(k), right.get(k)) {
                        *z = [(l + r) * scale, (l - r) * scale];
                    }
                }
                let size = f32x8::from_array(z.map(|z| z.norm_sqr())) + FLOOR;
                let gain = (size.ln() * POWER).exp().to_array();
                for (to, (z, gain)) in to.as_chunks_mut::<4>().0.iter_mut().zip(z.iter().zip(gain)) {
                    let at = i % PATCH * 2;
                    (to[at], to[at + 1]) = (z.re * gain, z.im * gain);
                }
            }
        }
    }

    /// Takes the voice out of a band of the block's frames, now that the masks are known.
    fn mask(&mut self, b: usize) {
        let Some((first, bins)) = bands().nth(b) else { return };
        for i in 0..self.block * PATCH {
            let row = &self.even[i / PATCH * PER_BIN * bins..][..PER_BIN * bins];
            let at = i % PATCH * 2;
            let of = |x: &[f32; 4]| (self.stays)(Complex32::new(x[at], x[at + 1]));
            let masks = row.as_chunks::<PER_BIN>().0.iter().map(|x| [of(x.first_chunk().expect("four")), of(x.last_chunk().expect("four"))]);
            let ago = self.ago(i);
            let mut channels = self.frames.earlier_mut(ago).map(|x| x.get_mut(first..).unwrap_or_default());
            let (Some(left), right) = (channels.next(), channels.next()) else { return };
            // One channel alone is all middle, and so is what a third one has.
            for x in channels {
                x.iter_mut().zip(masks.clone()).for_each(|(x, [middle, _])| *x *= middle);
            }
            let mut right = right.map(|x| x.iter_mut());
            for (l, [middle, sides]) in left.iter_mut().zip(masks) {
                let mut same = *l;
                let r = right.as_mut().and_then(Iterator::next).unwrap_or(&mut same);
                let (m, s) = ((*l + *r) * middle * 0.5, (*l - *r) * sides * 0.5);
                (*l, *r) = (m + s, m - s);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ends_of_a_row_round_ties_to_even_and_clear_padding() {
        let x = [-0.5, 1.5, -2.5, 3.5, -4.5, 5.5, -6.5, 7.5, -8.5, 9.5, -127.];
        let mut row = [127; 16];
        assert_eq!(round_row(&x, &mut row), 127.);
        assert_eq!(row, [0, 2, -2, 4, -4, 6, -6, 8, -8, 10, -127, 0, 0, 0, 0, 0]);
        assert_eq!(round_row(&[0.; 16], &mut row), 1e-12);
        assert_eq!(row, [0; 16]);
    }

    impl Solo {
        /// Of the shipped network's own blocks.
        fn trained(rate: f64, ch: usize, narrow: bool) -> Self {
            let network = Arc::new(Network::read(WEIGHTS, narrow).unwrap());
            let block = network.shape.block;
            Solo::with(rate, ch, network, block)
        }

        fn run(&mut self, frame: &mut [f64]) {
            if self.feed(frame) {
                while self.step() {}
            }
        }
    }

    /// A file says how large its network is, the first ones aside, and nothing else is taken for one.
    #[test]
    fn a_file_says_its_shape() {
        let (shape, rest) = Shape::of(WEIGHTS).unwrap();
        assert_eq!(rest.len(), shape.size());
        assert_eq!(shape, Shape { masks: 64, sources: 1, ..FIRST });
        assert!(Shape::current(WEIGHTS));
        let mut named = WEIGHTS.to_vec();
        let first = vec![0; FIRST.size()];
        assert!(!Shape::current(&first));
        assert!(Network::read(&first, false).is_some());
        // Another shape than the bytes have, one that would not run, and a file cut short.
        for (at, n) in [(0, 128), (0, 60), (1, u32::MAX), (3, 0), (5, 2), (6, 0), (7, 4096)] {
            let mut wrong = named.clone();
            wrong[4 + 4 * at..][..4].copy_from_slice(&u32::to_le_bytes(n));
            assert!(Network::read(&wrong, false).is_none(), "{at}: {n}");
        }
        named.pop();
        assert!(Network::read(&named, false).is_none());
        assert!(Network::read(b"SOLO", false).is_none() && Network::read(&[], false).is_none());
    }

    #[test]
    fn web_accepts_both_voice_exports_but_not_an_arbitrary_width() {
        for masks in [48, 64, 96] {
            let shape = Shape { masks, sources: 1, ..FIRST };
            let mut file = WEIGHTS[..36].to_vec();
            file[20..24].copy_from_slice(&(masks as u32).to_le_bytes());
            file.resize(36 + shape.size(), 0);
            assert!(Shape::of(&file).is_some());
            assert_eq!(Shape::current(&file), masks != 48);
            file.pop();
            assert!(!Shape::current(&file));
        }
    }

    /// Backward context must still reach a short block. Compare with all steps and one band channel at a time.
    #[test]
    fn the_last_layer_keeps_the_same_values_and_carry_as_a_full_pass() {
        let network = Arc::new(Network::read(WEIGHTS, false).unwrap());
        let last = network.layers.len() - 1;
        let width = network.shape.width;
        let block = 7;
        let mut short = Solo::with(44_100.0, 2, network.clone(), block);
        let mut full = Solo::with(44_100.0, 2, network.clone(), block);
        full.block = full.steps;
        for (i, v) in short.values.iter_mut().enumerate() {
            *v = (i % 157) as f32 / 78.0 - 1.0;
        }
        full.values.copy_from_slice(&short.values);
        for t in 0..block {
            full.work_on(Job::Ahead(last, t));
        }
        let carry = full.state.clone();
        for t in block..full.steps {
            full.work_on(Job::Ahead(last, t));
        }
        for t in (0..full.steps).rev() {
            full.work_on(Job::Back(last, t));
        }
        full.sums[0].truncate(full.steps * BANDS);
        for c in 0..width {
            full.work_on(Job::Tell(last, c));
        }
        for job in network.jobs(short.steps) {
            match job {
                Job::Ahead(l, _) | Job::Back(l, _) | Job::Tell(l, _) if l == last => short.work_on(job),
                _ => {}
            }
        }
        let same = |a: &[f32], b: &[f32]| a.iter().map(|x| x.to_bits()).eq(b.iter().map(|x| x.to_bits()));
        let n = block * BANDS * width;
        assert!(same(&short.kept[last], &carry));
        assert!(same(&short.values[..n], &full.values[..n]));
    }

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
        solo.stays = |voice| Complex32::new(1.0, 0.0) - voice;
        let mut out = Vec::new();
        for (i, x) in song.iter().chain(std::iter::repeat_n(&[0.0; 2], solo.delay())).enumerate() {
            let mut y = *x;
            solo.run(&mut y);
            if i + 1 == 3 * 512 {
                // The trained one starts with a whole frame.
                solo.heard = 0;
            }
            if let Some(x) = i.checked_sub(solo.delay()).map(|i| song[i]) {
                out.push([0, 1].map(|c| x[c] - y[c]));
            }
        }
        out
    }

    /// The file and its runner belong together: the voice in the made-up music is the one the exporter found there.
    #[test]
    fn it_hears_what_the_trained_one_hears() {
        /// Every 5,000th sample of it from the 10,000th on, both sides, in 1/100,000 of full scale.
        const WANT: [[i16; 2]; 32] = [
            [-95, -66], [-89, -100], [-42, -45], [30, -23], [-11, -1], [15, 13], [0, 2], [178, -65],
            [29, -17], [53, 41], [20, 29], [67, 69], [-26, -10], [9, -6], [-2, -4], [-32, -37],
            [54, -1325], [5, 181], [261, 217], [-41, -31], [-282, -240], [-452, -825], [2271, 1824], [-351, -171],
            [-110, -71], [111, 256], [546, 548], [16, 1], [-231, -196], [94, -20], [21, 56], [-44, -82],
        ];
        let song = example();
        for narrow in [true, false] {
            let mut solo = Solo::trained(44_100.0, 2, narrow);
            let got = voice(&mut solo, &song);
            let (mut power, mut error) = (0.0, 0.0);
            for (want, got) in WANT.iter().zip(got.iter().skip(10_000).step_by(5_000)) {
                for (&want, got) in want.iter().zip(got) {
                    let want = f64::from(want) / 1e5;
                    power += want * want;
                    error += (got - want).powi(2);
                }
            }
            let under = 10.0 * (power / error).log10();
            // Next to no voice is found in it, so its rounding to bytes shows: 28 to 45 dB under it in songs with a singer.
            assert!(under > 20.0, "{under:.1} dB under the voice, bytes: {narrow}");
        }
    }

    /// Music without a singer in it stays as it is; of a bin that is nearly all singer nothing worth hearing does.
    #[test]
    fn what_is_left_of_a_singer_goes_down_once_more() {
        let stays = |voice: f32| 20.0 * without(Complex32::new(voice, 0.0)).norm().log10();
        assert_eq!(stays(0.0), 0.0);
        assert!(stays(0.1) > -1.2, "{:.1} dB of a bin beside a quiet voice", stays(0.1));
        let subtracted = 20.0 * (1.0 - 0.8 * TAKEN).log10();
        assert!(stays(0.8) < subtracted - 12.0, "{:.1} dB of one under a loud voice, {subtracted:.1} by subtraction", stays(0.8));
        assert!([1.0 / TAKEN, 1.0, 1.4].into_iter().all(|v| without(Complex32::new(v, 0.0)).norm() < 0.25));
        assert!(without(Complex32::new(0.0, 0.0)).im == 0.0);
    }

    /// Let through whole, a song comes out as it went in, a delay later.
    #[test]
    fn what_is_kept_whole_is_not_changed() {
        let song = |i: usize| [0.4 * (i as f64 * 0.031).sin() + 0.2 * (i as f64 * 0.21).sin(), 0.3 * (i as f64 * 0.05).sin()];
        for ch in [1, 2] {
            let mut solo = Solo::new(44_100.0, ch, 44_100).unwrap();
            let delay = solo.delay();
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
            let mut solo = Solo::trained(44_100.0, 2, true);
            let silence = silence * 2 * solo.network.shape.block * 512;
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

    /// However loud a song is, the same is taken out of it.
    #[test]
    fn loudness_changes_nothing() {
        let song = &example()[..160_000];
        let made = |gain: f64| {
            let mut solo = Solo::trained(44_100.0, 2, true);
            let mut out = Vec::new();
            for i in 0..song.len() + solo.delay() {
                let mut frame = song.get(i).map_or([0.0; 2], |x| x.map(|x| x * gain));
                solo.run(&mut frame);
                if i >= solo.delay() {
                    out.push(frame[0] / gain);
                }
            }
            out
        };
        let power = song[2048..].iter().map(|x| x[0] * x[0]).sum::<f64>();
        // Not to the last bit: what the network adds to a loudness weighs more in a quieter song.
        let off = made(1.0).iter().zip(made(0.5)).skip(2048).map(|(x, y)| (x - y).powi(2)).sum::<f64>();
        assert!(off < 1e-4 * power, "{:.1} dB under the song", 10.0 * (power / off).log10());
    }

    #[test]
    fn silence_and_nonsense_stay_finite() {
        let mut solo = Solo::new(48_000.0, 2, 200_000).unwrap();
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
            let mut solo = Solo::new(rate, ch, rate as usize).unwrap();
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

    /// With folders of the exporter's files: `NORI_SOLO="<folder> <folder>" cargo test … solo::tests::files -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the exporter's test files"]
    fn files() {
        let begun = std::time::Instant::now();
        drop(Network::shared().unwrap());
        println!("ready after {:?}", begun.elapsed());
        for folder in std::env::var("NORI_SOLO").unwrap().split(' ') {
            let read = |name: &str| -> Vec<f32> {
                let bytes = std::fs::read(std::path::Path::new(folder).join(name)).unwrap();
                bytes.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b)).collect()
            };
            let (input, want) = (read("solo.input.f32"), read("solo.output.f32"));
            let song: Vec<[f64; 2]> = (0..input.len() / 2).map(|i| [input[i], input[input.len() / 2 + i]].map(f64::from)).collect();
            for (kind, narrow) in [("bytes", true), ("rows", false)] {
                let mut solo = Solo::trained(44_100.0, 2, narrow);
                let begun = std::time::Instant::now();
                let got = voice(&mut solo, &song);
                let took = begun.elapsed().as_secs_f64() / (song.len() + solo.delay()) as f64 * 44_100.0;
                // The exporter writes whole hops for each channel of each source, voice first. The shipped
                // network keeps just the voice. Compare only blocks whose lookahead fits in the song.
                let (window, hop) = Frames::sizes(44_100.0);
                let n = song.len() / hop * hop;
                assert!(n >= solo.delay() && want.len() >= 2 * n && want.len().is_multiple_of(2 * n));
                let stride = solo.block * PATCH * hop;
                let end = (1 + (n - solo.delay()) / stride) * stride;
                assert!(end > window);
                let (mut power, mut error) = (0.0, 0.0);
                for i in window..end {
                    for c in 0..2 {
                        let want = f64::from(want[c * n + i]);
                        power += want * want;
                        error += (got[i][c] - want).powi(2);
                    }
                }
                let level = (power / (2 * (end - window)) as f64).sqrt();
                let under = 10.0 * (power / error).log10();
                assert!(under > 20.0, "{folder} {kind}: {under:.1} dB under the voice");
                println!("{folder} {kind}: {under:.1} dB under a voice of {:.1} dB, {:.2} % of a core", 20.0 * level.log10(), took * 100.0);
            }
        }
    }
}
