//! Interleaved PCM bytes (16-bit or float) and byte-level adapters for the sample-based mixer and
//! stretcher.

use crate::dither::{dither_run, Dither};
use crate::automix::stretch::{Stretcher, BLOCK};

/// Sample encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Pcm16,
    Float,
}

impl Encoding {
    pub fn width(self) -> usize {
        match self {
            Encoding::Pcm16 => 2,
            Encoding::Float => 4,
        }
    }
}

/// Rate, channel count and encoding of a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: usize,
    pub encoding: Encoding,
}

impl Format {
    pub fn frame_bytes(&self) -> usize {
        self.channels * self.encoding.width()
    }

    /// Duration of `bytes` bytes of this format, µs.
    pub fn us(&self, bytes: usize) -> i64 {
        (bytes / self.frame_bytes().max(1)) as i64 * 1_000_000 / self.rate.max(1) as i64
    }

    /// Bytes in `us` µs of this format, whole frames.
    pub fn bytes(&self, us: i64) -> usize {
        (us.max(0) * self.rate as i64 / 1_000_000) as usize * self.frame_bytes()
    }
}

/// How finished sound is written, always little-endian.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    Bits16,
    /// Three bytes a sample (Android's `ENCODING_PCM_24BIT_PACKED`).
    Bits24,
    Float,
}

impl Depth {
    pub fn width(self) -> usize {
        match self {
            Depth::Bits16 => 2,
            Depth::Bits24 => 3,
            Depth::Float => 4,
        }
    }
}

/// What the output takes: a chain ends in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    pub rate: u32,
    pub channels: usize,
    pub depth: Depth,
}

impl Output {
    pub fn frame_bytes(&self) -> usize {
        self.channels * self.depth.width()
    }
}

/// The last step to the output, and the only one that rounds: float samples to [`Depth`], dithered where they
/// fall between its steps. The noise belongs to the output frame, so frame 1000 made twice is the same twice.
#[derive(Debug, Clone)]
pub struct Finish {
    depth: Depth,
    channels: usize,
    frame: u64,
}

impl Finish {
    /// From output frame `frame` on.
    pub fn new(depth: Depth, channels: usize, frame: u64) -> Finish {
        Finish { depth, channels: channels.max(1), frame }
    }

    /// The output frame written next.
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// `frames` more were written without this.
    pub(crate) fn skip(&mut self, frames: u64) {
        self.frame += frames;
    }

    /// Appends whole interleaved frames of `samples` to `out`.
    pub fn write(&mut self, samples: &[f32], out: &mut Vec<u8>) {
        self.round(samples, |v| v, out);
    }

    /// [`Finish::write`] from the bytes of a song (or of the chain, in float). What the output can hold
    /// exactly it gets exactly.
    pub fn write_bytes(&mut self, bytes: &[u8], enc: Encoding, out: &mut Vec<u8>) {
        let whole = bytes.len() / (self.channels * enc.width()) * self.channels * enc.width();
        let bytes = &bytes[..whole];
        match (enc, self.depth) {
            (Encoding::Pcm16, Depth::Bits16) | (Encoding::Float, Depth::Float) => out.extend_from_slice(bytes),
            (Encoding::Pcm16, Depth::Bits24) => {
                let samples = bytes.as_chunks::<2>().0;
                for (d, &[lo, hi]) in room(out, samples.len()).iter_mut().zip(samples) {
                    *d = [0, lo, hi];
                }
            }
            (Encoding::Pcm16, Depth::Float) => {
                let samples = bytes.as_chunks::<2>().0;
                for (d, &s) in room(out, samples.len()).iter_mut().zip(samples) {
                    *d = (i16::from_le_bytes(s) as f32 / 32768.0).to_le_bytes();
                }
            }
            (Encoding::Float, _) => return self.round(bytes.as_chunks::<4>().0, f32::from_le_bytes, out),
        }
        self.frame += (whole / (self.channels * enc.width())) as u64;
    }

    /// `samples`, whole frames of `channels` from output frame `frame` on, in 16 bits into `out`: for a reader
    /// that has its place. A frame whose channels are the same stays it (a mono song).
    pub fn samples_16(samples: &[f32], channels: usize, frame: u64, out: &mut [i16]) {
        dither_run::<15, _, _>(samples, |v| v, channels, frame, out, |v| v as i16);
    }

    /// [`Finish::samples_16`] in 24 bits, packed.
    pub fn samples_24(samples: &[f32], channels: usize, frame: u64, out: &mut [[u8; 3]]) {
        dither_run::<7, _, _>(samples, |v| v, channels, frame, out, packed);
    }

    /// 16-bit samples in 24 bits, packed: the same, exactly.
    pub fn widened(samples: &[i16], out: &mut [[u8; 3]]) {
        for (d, s) in out.iter_mut().zip(samples) {
            let [lo, hi] = s.to_le_bytes();
            *d = [0, lo, hi];
        }
    }

    fn round<I: Copy>(&mut self, samples: &[I], load: impl Fn(I) -> f32, out: &mut Vec<u8>) {
        let frames = samples.len() / self.channels;
        let samples = &samples[..frames * self.channels];
        let (n, ch, frame) = (samples.len(), self.channels, self.frame);
        match self.depth {
            Depth::Bits16 => dither_run::<15, _, _>(samples, load, ch, frame, room::<2>(out, n), |v| (v as i16).to_le_bytes()),
            Depth::Bits24 => dither_run::<7, _, _>(samples, load, ch, frame, room::<3>(out, n), packed),
            Depth::Float => room::<4>(out, n).iter_mut().zip(samples).for_each(|(d, &s)| *d = load(s).to_le_bytes()),
        }
        self.frame += frames as u64;
    }
}

/// The lower 24 bits.
#[inline(always)]
fn packed(v: i32) -> [u8; 3] {
    let [a, b, c, _] = v.to_le_bytes();
    [a, b, c]
}

/// Room for `n` more samples of `W` bytes at the end of `out`.
fn room<const W: usize>(out: &mut Vec<u8>, n: usize) -> &mut [[u8; W]] {
    let at = out.len();
    out.resize(at + n * W, 0);
    out[at..].as_chunks_mut::<W>().0
}

/// How loud each channel of a frame of `channels` is on the left and the right when folded to stereo: each side
/// its own fronts whole, the center and its surrounds 3 dB down, the LFE left out, all turned down so that no
/// frame clips. The channels stand in the wave order, as every decoder hands them out, laid out as FLAC does
/// for their count.
fn fold_gains(channels: usize) -> Vec<[f32; 2]> {
    const L: [f32; 2] = [1.0, 0.0];
    const R: [f32; 2] = [0.0, 1.0];
    const LOW: f32 = std::f32::consts::FRAC_1_SQRT_2;
    const C: [f32; 2] = [LOW, LOW];
    const SL: [f32; 2] = [LOW, 0.0];
    const SR: [f32; 2] = [0.0, LOW];
    const LFE: [f32; 2] = [0.0, 0.0];
    let mut gains: Vec<[f32; 2]> = match channels {
        3 => vec![L, R, C],
        4 => vec![L, R, SL, SR],
        5 => vec![L, R, C, SL, SR],
        6 => vec![L, R, C, LFE, SL, SR],
        7 => vec![L, R, C, LFE, C, SL, SR],
        // Channels past the eighth have no place known: left out.
        _ => vec![L, R, C, LFE, SL, SR, SL, SR],
    };
    let most = gains.iter().map(|g| g[0]).sum::<f32>();
    gains.iter_mut().flatten().for_each(|g| *g /= most);
    gains
}

/// Folds sound of more than two channels to stereo.
pub struct Fold {
    channels: usize,
    gains: Vec<[f32; 2]>,
}

impl Fold {
    /// For `channels`; None for mono and stereo, which need none.
    pub fn new(channels: usize) -> Option<Fold> {
        (channels > 2).then(|| Fold { channels, gains: fold_gains(channels) })
    }

    /// `input` (interleaved, `enc`) as interleaved stereo float bytes in `out`, replacing what it held.
    pub fn run(&self, input: &[u8], enc: Encoding, out: &mut Vec<u8>) {
        out.clear();
        let mut fold = |samples: &mut dyn Iterator<Item = f32>| {
            let mut side = [0f32; 2];
            for (g, v) in self.gains.iter().zip(samples) {
                side[0] += g[0] * v;
                side[1] += g[1] * v;
            }
            out.extend(side.map(f32::to_le_bytes).as_flattened());
        };
        for frame in input.chunks_exact(self.channels * enc.width()) {
            match enc {
                Encoding::Float => fold(&mut frame.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b))),
                Encoding::Pcm16 => fold(&mut frame.as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b) as f32 / 32768.0)),
            }
        }
    }
}

fn i16s(b: &[u8]) -> impl Iterator<Item = f32> + '_ {
    b.as_chunks::<2>().0.iter().map(|&c| i16::from_le_bytes(c) as f32 / 32768.0)
}

fn f32s(b: &[u8]) -> impl Iterator<Item = f32> + '_ {
    b.as_chunks::<4>().0.iter().map(|&c| f32::from_le_bytes(c))
}

/// Decodes interleaved bytes into float samples, appending to `out`.
pub(crate) fn to_f32(bytes: &[u8], enc: Encoding, out: &mut Vec<f32>) {
    match enc {
        Encoding::Pcm16 => out.extend(i16s(bytes)),
        Encoding::Float => out.extend(f32s(bytes)),
    }
}

/// Encodes float samples into `out` (which must be exactly the right length).
pub(crate) fn from_f32(samples: &[f32], enc: Encoding, out: &mut [u8]) {
    match enc {
        Encoding::Pcm16 => {
            for (d, v) in out.as_chunks_mut::<2>().0.iter_mut().zip(samples) {
                *d = ((v * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_le_bytes();
            }
        }
        Encoding::Float => {
            for (d, v) in out.as_chunks_mut::<4>().0.iter_mut().zip(samples) {
                *d = v.to_le_bytes();
            }
        }
    }
}

/// Scales samples in place by `gain` (0..1, so nothing clips), 16-bit rounded to nearest.
pub fn scale(bytes: &mut [u8], enc: Encoding, gain: f32) {
    match enc {
        Encoding::Pcm16 => {
            for d in bytes.as_chunks_mut::<2>().0 {
                let v = i16::from_le_bytes(*d) as f32 * gain;
                *d = (v.round().clamp(-32768.0, 32767.0) as i16).to_le_bytes();
            }
        }
        Encoding::Float => {
            for d in bytes.as_chunks_mut::<4>().0 {
                *d = (f32::from_le_bytes(*d) * gain).to_le_bytes();
            }
        }
    }
}

/// [`scale`] with 16-bit samples dithered instead of rounded (ReplayGain on the 16-bit path).
pub(crate) fn scale_dithered(bytes: &mut [u8], enc: Encoding, gain: f32, channels: usize, dither: &mut Dither) {
    match enc {
        Encoding::Pcm16 => {
            for frame in bytes.as_chunks_mut::<2>().0.chunks_mut(channels.max(1)) {
                for (c, d) in frame.iter_mut().enumerate() {
                    let v = i16::from_le_bytes(*d) as f64 * gain as f64 / 32768.0;
                    *d = dither.to_i16(c, v).to_le_bytes();
                }
            }
        }
        Encoding::Float => scale(bytes, enc, gain),
    }
}

/// A [`Stretcher`] over bytes, staged through fixed float blocks so it never allocates after creation.
pub struct ByteStretcher {
    s: Stretcher,
    ch: usize,
    fin: Vec<f32>,
    fout: Vec<f32>,
}

impl ByteStretcher {
    pub fn new(rate: u32, channels: usize, keep_pitch: bool) -> ByteStretcher {
        let ch = channels.clamp(1, crate::automix::stretch::MAX_CHANNELS);
        ByteStretcher { s: Stretcher::new(rate.max(1), ch, keep_pitch), ch, fin: vec![0f32; BLOCK * 4 * ch], fout: vec![0f32; BLOCK * 8 * ch] }
    }

    /// Speed `ratio` (>1 faster) for `hold_frames` output frames, then ramped to 1 over `ramp_frames`.
    pub fn configure(&mut self, ratio: f64, hold_frames: u64, ramp_frames: u64) {
        self.s.configure(ratio, hold_frames, ramp_frames);
    }

    /// From the plain signal, 1 for `hold_frames`, then glided to `to` over `ramp_frames`, never handed over
    /// ([`Stretcher::glide`]). `lead_in` is the input just before, in order, warming it.
    /// [`Stretcher::follow`].
    pub fn follow(&mut self, knots: &[(u64, f64)]) {
        self.s.follow(knots);
    }

    /// [`Stretcher::transpose`].
    pub fn transpose(&mut self, semitones: f32, hold_frames: u64, ramp_frames: u64) {
        self.s.transpose(semitones, hold_frames, ramp_frames);
    }

    pub(crate) fn limit_key_return(&mut self, input_left: u64) {
        self.s.limit_key_return(input_left);
    }

    pub fn glide(&mut self, to: f64, hold_frames: u64, ramp_frames: u64, lead_in: &[&[u8]], enc: Encoding) {
        self.s.glide(to, hold_frames, ramp_frames);
        let (w, ch, chunk) = (enc.width(), self.ch, self.fin.len() * enc.width());
        for src in lead_in.iter().flat_map(|l| l[..l.len() / w / ch * ch * w].chunks(chunk)) {
            let n = src.len() / w;
            match enc {
                Encoding::Pcm16 => self.fin[..n].iter_mut().zip(i16s(src)).for_each(|(d, v)| *d = v),
                Encoding::Float => self.fin[..n].iter_mut().zip(f32s(src)).for_each(|(d, v)| *d = v),
            }
            self.s.warm(&self.fin[..n]);
        }
    }

    /// [`Stretcher::along`].
    pub fn along(&mut self, knots: &[(u64, f64)]) {
        self.s.along(knots);
    }

    /// [`Stretcher::entry_frames`].
    pub fn entry_frames(&self) -> usize {
        self.s.entry_frames()
    }

    pub fn bypassed(&self) -> bool {
        self.s.bypassed()
    }

    pub fn latency_frames(&self) -> usize {
        self.s.latency_frames()
    }

    /// [`Stretcher::unheard_frames`].
    pub(crate) fn unheard_frames(&self) -> usize {
        self.s.unheard_frames()
    }

    /// Input frames consumed since the last call ([`Stretcher::take_content`]).
    pub fn take_content(&mut self) -> f64 {
        self.s.take_content()
    }

    /// Returns (bytes consumed, bytes produced).
    pub fn process(&mut self, input: &[u8], output: &mut [u8], enc: Encoding) -> (usize, usize) {
        let ch = self.ch;
        let w = enc.width();
        let si = input.len() / w / ch * ch;
        let so = output.len() / w / ch * ch;
        let (mut used, mut made) = (0usize, 0usize);
        loop {
            let n_in = (si - used).min(self.fin.len());
            let n_out = (so - made).min(self.fout.len());
            if n_out == 0 {
                break;
            }
            let src = &input[used * w..(used + n_in) * w];
            match enc {
                Encoding::Pcm16 => self.fin[..n_in].iter_mut().zip(i16s(src)).for_each(|(d, v)| *d = v),
                Encoding::Float => self.fin[..n_in].iter_mut().zip(f32s(src)).for_each(|(d, v)| *d = v),
            }
            let (u, m) = self.s.process(&self.fin[..n_in], &mut self.fout[..n_out]);
            from_f32(&self.fout[..m * ch], enc, &mut output[made * w..(made + m * ch) * w]);
            used += u * ch;
            made += m * ch;
            if u == 0 && m == 0 {
                break;
            }
            if used == si && m * ch < n_out {
                break;
            }
        }
        (used * w, made * w)
    }

    /// Drains the stretcher's delay line into `output` block by block, as much as fits; returns bytes
    /// written.
    pub fn drain(&mut self, output: &mut [u8], enc: Encoding) -> usize {
        let (ch, w) = (self.ch, enc.width());
        let cap = output.len() / w / ch * ch;
        let mut done = 0;
        loop {
            let n = (cap - done).min(self.fout.len());
            if n == 0 {
                break;
            }
            let m = self.s.drain(&mut self.fout[..n]) * ch;
            from_f32(&self.fout[..m], enc, &mut output[done * w..(done + m) * w]);
            done += m;
            if m < n {
                break;
            }
        }
        done * w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sample of three bytes as Android reads it.
    fn of_24(b: [u8; 3]) -> i32 {
        i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8
    }

    #[test]
    fn what_the_output_can_hold_it_gets_exactly() {
        let every: Vec<i16> = (i16::MIN..=i16::MAX).collect();
        let short: Vec<u8> = every.iter().flat_map(|v| v.to_le_bytes()).collect();
        let float: Vec<u8> = every.iter().flat_map(|&v| (v as f32 / 32768.0).to_le_bytes()).collect();
        for (bytes, enc) in [(&short, Encoding::Pcm16), (&float, Encoding::Float)] {
            let made = |depth| {
                let (mut f, mut out) = (Finish::new(depth, 2, 7), Vec::new());
                // In pieces, the last one ending in half a frame, which is left out.
                for piece in bytes.chunks(1000 * enc.width()) {
                    f.write_bytes(piece, enc, &mut out);
                }
                assert_eq!(f.frame(), 7 + 32_768);
                out
            };
            assert_eq!(made(Depth::Bits16), short);
            assert_eq!(made(Depth::Float), float);
            let wide: Vec<i32> = made(Depth::Bits24).as_chunks::<3>().0.iter().map(|&b| of_24(b)).collect();
            assert!(wide.iter().zip(&every).all(|(&w, &v)| w == v as i32 * 256), "shifted, not dithered");
        }
        // A 24-bit song, decoded to float.
        let song: Vec<i32> = (0..100_000).map(|i| (i * 7919 % 16_777_216) - 8_388_608).chain([-8_388_608, 8_388_607]).collect();
        let mut out = Vec::new();
        Finish::new(Depth::Bits24, 1, 0).write(&song.iter().map(|&v| v as f32 / 8_388_608.0).collect::<Vec<_>>(), &mut out);
        assert!(out.as_chunks::<3>().0.iter().zip(&song).all(|(&b, &v)| of_24(b) == v));
    }

    /// A frame made again (in other pieces) is the same, and so are the channels of a mono one.
    #[test]
    fn a_frame_has_its_own_noise() {
        // The last tenth is mono; one side is the other a little louder before it.
        let x: Vec<f32> = (0..20_000).map(|i| (i as f32 * 0.37).sin() * 0.3).enumerate().flat_map(|(i, v)| [v, if i < 18_000 { v + 1e-7 } else { v }]).collect();
        for depth in [Depth::Bits16, Depth::Bits24] {
            let made = |from: usize, piece: usize| {
                let (mut f, mut out) = (Finish::new(depth, 2, from as u64), Vec::new());
                x[from * 2..].chunks(piece * 2).for_each(|c| f.write(c, &mut out));
                out
            };
            let whole = made(0, 20_000);
            let w = depth.width();
            assert!(made(5_003, 777) == whole[5_003 * 2 * w..]);
            let (stereo, mono) = whole.split_at(18_000 * 2 * w);
            assert!(stereo.chunks_exact(2 * w).any(|f| f[..w] != f[w..]), "each side has its own noise");
            assert!(mono.chunks_exact(2 * w).all(|f| f[..w] == f[w..]), "but for mono");
        }
    }

    /// Every layout keeps left and right apart and alike, and its loudest frame just reaches full scale.
    #[test]
    fn a_fold_is_even_and_never_clips() {
        assert!(Fold::new(1).is_none() && Fold::new(2).is_none());
        for channels in 3..=10 {
            let gains = fold_gains(channels);
            let sum = |side: usize| gains.iter().map(|g| g[side]).sum::<f32>();
            assert!((sum(0) - 1.0).abs() < 1e-6 && (sum(1) - 1.0).abs() < 1e-6, "{channels}: {gains:?}");
            assert_eq!((gains[0][1], gains[1][0], gains[0][0]), (0.0, 0.0, gains[1][1]), "{channels}: the fronts keep their sides");
            // A frame of full scale, then one of silence.
            let bytes: Vec<u8> = vec![1.0f32; channels].into_iter().chain(vec![0.0; channels]).flat_map(f32::to_le_bytes).collect();
            let mut out = vec![7; 3];
            Fold::new(channels).unwrap().run(&bytes, Encoding::Float, &mut out);
            let got: Vec<f32> = out.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b)).collect();
            assert_eq!(got.len(), 4, "{channels}: a stereo frame each");
            // Past eight channels the rest are left out.
            assert!((got[0] - 1.0).abs() < 1e-6 && (got[1] - 1.0).abs() < 1e-6 && got[2..] == [0.0, 0.0], "{channels}: {got:?}");
            // Separate 16-bit front impulses, followed by silence. LFE and unknown channels must contribute nothing.
            let mut pcm = vec![0i16; channels * 3];
            pcm[0] = i16::MIN;
            pcm[channels + 1] = 16_384;
            if channels >= 6 {
                pcm[3] = i16::MAX;
            }
            if channels > 8 {
                pcm[8..channels].fill(i16::MAX);
            }
            let bytes: Vec<_> = pcm.into_iter().flat_map(i16::to_le_bytes).collect();
            Fold::new(channels).unwrap().run(&bytes, Encoding::Pcm16, &mut out);
            // Each side shares headroom with its center and surround channels, each 3 dB down.
            let others = match channels { 3 | 4 => 1.0, 5 | 6 => 2.0, _ => 3.0 };
            let front = 1.0 / (1.0 + others / std::f32::consts::SQRT_2);
            let got: Vec<_> = out.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b)).collect();
            assert_eq!(got.len(), 6);
            assert!((got[0] + front).abs() < 1e-6 && (got[3] - front / 2.0).abs() < 1e-6, "{channels}: {got:?}");
            assert_eq!([got[1], got[2]], [0.0; 2], "{channels}: no crosstalk");
            assert_eq!(out[16..], [0; 8], "{channels}: 16-bit silence");
        }
    }
}
