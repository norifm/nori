//! Sonic speed/pitch (pitch-synchronous overlap-add) in float, a port of media3's `Sonic.java`
//! (Apache-2.0, Copyright 2017 The Android Open Source Project, Copyright 2010 Bill Cox, Sonic Library;
//! https://github.com/waywardgeek/sonic). The pitch period is searched for in 16 bits, as in its 16-bit variant:
//! as good to compare by, and half the work.

const MINIMUM_PITCH: i32 = 65;
const MAXIMUM_PITCH: i32 = 400;
const AMDF_FREQUENCY: i32 = 4000;
const MINIMUM_SPEEDUP_RATE: f32 = 1.00001;
const MINIMUM_SLOWDOWN_RATE: f32 = 0.99999;

/// Fractional rate-conversion cursor and ratio for [`interpolate_frames`].
pub struct RateCursor {
    old_pos: i64,
    new_pos: i64,
    old_rate: i64,
    new_rate: i64,
}

/// Frames `from..from + count` of `out`, one slice each.
fn frames(out: &mut [f32], from: usize, count: usize, ch: usize) -> std::slice::ChunksExactMut<'_, f32> {
    out[from * ch..(from + count) * ch].chunks_exact_mut(ch)
}

/// Walks `rate` over `steps` input frames: `emit(pos, of, ratio)` makes output frame `of` from input
/// frames `pos` and `pos + 1`, weighing `pos` by `ratio` of `new_rate`.
#[inline(always)]
fn walk_rate(steps: usize, rate: &mut RateCursor, out_frames: &mut usize, mut emit: impl FnMut(usize, usize, i64)) {
    let (old_rate, new_rate) = (rate.old_rate, rate.new_rate);
    let (mut old_pos, mut new_pos, mut of) = (rate.old_pos, rate.new_pos, *out_frames);
    for pos in 0..steps {
        let right_pos = (old_pos + 1) * new_rate;
        while right_pos > new_pos * old_rate {
            emit(pos, of, right_pos - new_pos * old_rate);
            new_pos += 1;
            of += 1;
        }
        old_pos += 1;
        if old_pos == old_rate {
            old_pos = 0;
            new_pos = 0;
        }
    }
    (rate.old_pos, rate.new_pos, *out_frames) = (old_pos, new_pos, of);
}

fn overlap_add(frame_count: usize, ch: usize, out: &mut [f32], out_pos: usize, input: &[f32], down: usize, up: usize) {
    let n = frame_count as i32;
    if ch == 2 {
        let share = 1.0 / n as f32;
        let out = out[out_pos * 2..(out_pos + frame_count) * 2].as_chunks_mut::<2>().0;
        let (down, up) = (input[down * 2..].as_chunks::<2>().0, input[up * 2..].as_chunks::<2>().0);
        for (t, ((o, d), u)) in out.iter_mut().zip(down).zip(up).enumerate() {
            let (d_w, u_w) = ((n - t as i32) as f32 * share, t as i32 as f32 * share);
            *o = [d[0] * d_w + u[0] * u_w, d[1] * d_w + u[1] * u_w];
        }
        return;
    }
    for (t, ((o, d), u)) in frames(out, out_pos, frame_count, ch).zip(input[down * ch..].chunks_exact(ch)).zip(input[up * ch..].chunks_exact(ch)).enumerate() {
        let t = t as i32;
        for ((o, &d), &u) in o.iter_mut().zip(d).zip(u) {
            *o = (d * (n - t) as f32 + u * t as f32) / n as f32;
        }
    }
}

fn interpolate_frames(pitch_buf: &[f32], steps: usize, ch: usize, out: &mut [f32], out_frames: &mut usize, rate: &mut RateCursor) {
    let new_rate = rate.new_rate;
    let width_f = new_rate as f32;
    if ch == 2 {
        let (src, dst) = (pitch_buf.as_chunks::<2>().0, out.as_chunks_mut::<2>().0);
        walk_rate(steps, rate, out_frames, |pos, of, ratio| {
            let ([l0, r0], [l1, r1]) = (src[pos], src[pos + 1]);
            let (rf, wf) = (ratio as f32, (new_rate - ratio) as f32);
            dst[of] = [(rf * l0 + wf * l1) / width_f, (rf * r0 + wf * r1) / width_f];
        });
    } else {
        walk_rate(steps, rate, out_frames, |pos, of, ratio| {
            let (base, ob) = (pos * ch, of * ch);
            let (rf, wf) = (ratio as f32, (new_rate - ratio) as f32);
            for i in 0..ch {
                out[ob + i] = (rf * pitch_buf[base + i] + wf * pitch_buf[base + ch + i]) / width_f;
            }
        });
    }
}

/// The period from `min_period` to `max_period` after which `samples` are most like themselves, and how far
/// apart they are there and at the worst, a sample.
fn find_period(samples: &[i16], min_period: i32, max_period: i32) -> (i32, f64, f64) {
    let (mut best, mut worst, mut min_diff, mut max_diff) = (0i32, 255i32, 1i64, 0i64);
    for period in min_period..=max_period {
        let (a, b) = samples[..2 * period as usize].split_at(period as usize);
        let diff = i64::from(a.iter().zip(b).fold(0u32, |sum, (&x, &y)| sum.wrapping_add(x.abs_diff(y) as u32)));
        if diff * i64::from(best) < min_diff * i64::from(period) {
            min_diff = diff;
            best = period;
        }
        if diff * i64::from(worst) > max_diff * i64::from(period) {
            max_diff = diff;
            worst = period;
        }
    }
    (best, min_diff as f64 / best.max(1) as f64, max_diff as f64 / worst.max(1) as f64)
}

/// Frames of `input` in one channel, each the mean of `skip`, in 16 bits: only to compare them, twice as many
/// at a time as in float.
fn down_sample(input: &[f32], pos_frames: usize, skip: usize, frame_count: usize, ch: usize, out: &mut [i16]) {
    let per = ch * skip;
    let input = &input[pos_frames * ch..];
    let out = &mut out[..frame_count];
    match per {
        1 => out.iter_mut().zip(input).for_each(|(o, &v)| *o = (v * 32768.0) as i16),
        2 => out.iter_mut().zip(input.as_chunks::<2>().0).for_each(|(o, &[a, b])| *o = ((a + b) * 16384.0) as i16),
        _ => {
            let scale = 32768.0 / per as f32;
            for (o, group) in out.iter_mut().zip(input.chunks_exact(per)) {
                let (eights, rest) = group.as_chunks::<8>();
                let mut sums = [0f32; 8];
                for eight in eights {
                    sums.iter_mut().zip(eight).for_each(|(s, x)| *s += x);
                }
                *o = ((sums.iter().sum::<f32>() + rest.iter().sum::<f32>()) * scale) as i16;
            }
        }
    }
}

fn decode_le(bytes: &[u8], dst: &mut [f32]) {
    for (o, &b) in dst.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *o = f32::from_le_bytes(b);
    }
}

fn encode_le(src: &[f32], out: &mut Vec<u8>) {
    let at = out.len();
    out.resize(at + src.len() * 4, 0);
    for (o, &v) in out[at..].as_chunks_mut::<4>().0.iter_mut().zip(src) {
        *o = v.to_le_bytes();
    }
}

pub struct Sonic {
    input_rate: i32,
    ch: usize,
    speed: f32,
    pitch: f32,
    rate: f32,
    min_period: i32,
    max_period: i32,
    max_required: usize,

    input: Vec<f32>,
    output: Vec<f32>,
    pitch_buf: Vec<f32>,
    /// One channel of the input, to find its period in.
    down: Vec<i16>,
    input_frames: usize,
    output_frames: usize,
    pitch_frames: usize,
    old_rate_pos: i64,
    new_rate_pos: i64,
    remaining_copy: usize,
    prev_period: i32,
    accumulated_error: f64,
    min_diff: f64,
    max_diff: f64,
    prev_min_diff: f64,
}

/// Channels at most ([`crate::speed::SpeedPitch`]).
pub(crate) const MOST_CHANNELS: usize = 8;

/// Where a [`Sonic`] is between two inputs, but for the input it still holds: another one given that input
/// again goes on exactly as it would have.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Paused {
    speed: f32,
    pitch: f32,
    remaining_copy: usize,
    prev_period: i32,
    prev_min_diff: f64,
    accumulated_error: f64,
    old_rate_pos: i64,
    new_rate_pos: i64,
    /// The frame the pitch's rate conversion starts from, once it has one.
    held: Option<[f32; MOST_CHANNELS]>,
}

impl Paused {
    pub(crate) fn speed(&self) -> f32 {
        self.speed
    }

    /// At 1x and holding nothing: the music passes as it is.
    pub(crate) fn idle(&self) -> bool {
        self.speed == 1.0 && self.pitch == 1.0 && self.held.is_none()
    }
}

impl Sonic {
    /// New speed and pitch from the next input on; what is queued plays on.
    pub fn set(&mut self, speed: f32, pitch: f32) {
        if pitch != self.pitch {
            // The positions count frames at the old pair of rates. Start the new ratio at the
            // frame held for interpolation, or play it now if the resampler will be bypassed.
            self.old_rate_pos = 0;
            self.new_rate_pos = 0;
            if self.rate * pitch == 1.0 && self.pitch_frames > 0 {
                Self::ensure(&mut self.output, self.ch, self.output_frames, 1);
                let at = self.output_frames * self.ch;
                self.output[at..at + self.ch].copy_from_slice(&self.pitch_buf[..self.ch]);
                self.output_frames += 1;
                self.pitch_frames = 0;
            }
        }
        (self.speed, self.pitch) = (speed, pitch);
    }

    /// Where it is, and the input frames it holds that are to be given again.
    pub(crate) fn pause(&self) -> (Paused, usize) {
        let held = (self.pitch_frames > 0).then(|| std::array::from_fn(|c| if c < self.ch { self.pitch_buf[c] } else { 0.0 }));
        let Sonic { speed, pitch, remaining_copy, prev_period, prev_min_diff, accumulated_error, old_rate_pos, new_rate_pos, .. } = *self;
        (Paused { speed, pitch, remaining_copy, prev_period, prev_min_diff, accumulated_error, old_rate_pos, new_rate_pos, held }, self.input_frames)
    }

    /// Goes on from `at`, holding nothing else.
    pub(crate) fn resume(&mut self, at: &Paused) {
        self.flush();
        (self.speed, self.pitch) = (at.speed, at.pitch);
        (self.remaining_copy, self.prev_period, self.prev_min_diff) = (at.remaining_copy, at.prev_period, at.prev_min_diff);
        (self.accumulated_error, self.old_rate_pos, self.new_rate_pos) = (at.accumulated_error, at.old_rate_pos, at.new_rate_pos);
        if let Some(held) = &at.held {
            self.pitch_buf[..self.ch].copy_from_slice(&held[..self.ch]);
            self.pitch_frames = 1;
        }
    }

    pub fn new(input_rate: u32, channels: usize, speed: f32, pitch: f32, output_rate: u32) -> Sonic {
        let input_rate = input_rate as i32;
        let ch = channels.max(1);
        let min_period = input_rate / MAXIMUM_PITCH;
        let max_period = input_rate / MINIMUM_PITCH;
        let max_required = 2 * max_period as usize;
        Sonic {
            input_rate,
            ch,
            speed,
            pitch,
            rate: input_rate as f32 / output_rate as f32,
            min_period,
            max_period,
            max_required,
            input: vec![0.0; max_required * ch],
            output: vec![0.0; max_required * ch],
            pitch_buf: vec![0.0; max_required * ch],
            down: vec![0; max_required],
            input_frames: 0,
            output_frames: 0,
            pitch_frames: 0,
            old_rate_pos: 0,
            new_rate_pos: 0,
            remaining_copy: 0,
            prev_period: 0,
            accumulated_error: 0.0,
            min_diff: 0.0,
            max_diff: 0.0,
            prev_min_diff: 0.0,
        }
    }

    fn ensure(buf: &mut Vec<f32>, ch: usize, frames: usize, additional: usize) {
        let cap = buf.len() / ch;
        if frames + additional > cap {
            buf.resize((3 * cap / 2 + additional) * ch, 0.0);
        }
    }

    pub fn queue_input(&mut self, samples: &[f32]) {
        let frames = samples.len() / self.ch;
        Self::ensure(&mut self.input, self.ch, self.input_frames, frames);
        let at = self.input_frames * self.ch;
        self.input[at..at + frames * self.ch].copy_from_slice(&samples[..frames * self.ch]);
        self.input_frames += frames;
        self.process_stream_input();
    }

    /// Decodes little-endian sample bytes straight into the input buffer and processes them.
    pub(crate) fn queue_input_le(&mut self, bytes: &[u8]) {
        let width = size_of::<f32>();
        let frames = bytes.len() / (width * self.ch);
        Self::ensure(&mut self.input, self.ch, self.input_frames, frames);
        let at = self.input_frames * self.ch;
        decode_le(bytes, &mut self.input[at..at + frames * self.ch]);
        self.input_frames += frames;
        self.process_stream_input();
    }

    /// Appends all ready output as little-endian bytes to `out` and empties the output buffer.
    pub(crate) fn drain_le(&mut self, out: &mut Vec<u8>) {
        let n = self.output_frames * self.ch;
        if n > 0 {
            encode_le(&self.output[..n], out);
            self.output_frames = 0;
        }
    }

    /// Output ready now, in frames.
    pub fn output_frames(&self) -> usize {
        self.output_frames
    }

    /// Moves up to `out.len()` samples of output into `out`; returns frames moved.
    pub fn get_output(&mut self, out: &mut [f32]) -> usize {
        let n = (out.len() / self.ch).min(self.output_frames);
        out[..n * self.ch].copy_from_slice(&self.output[..n * self.ch]);
        self.output_frames -= n;
        self.output.copy_within(n * self.ch..(n + self.output_frames) * self.ch, 0);
        n
    }

    pub fn queue_end_of_stream(&mut self) {
        let remaining = self.input_frames;
        let s = self.speed as f64 / self.pitch as f64;
        let r = self.rate as f64 * self.pitch as f64;
        let adjusted = remaining as i64 - self.remaining_copy as i64;
        let expected = self.output_frames as i64
            + ((adjusted as f64 / s + self.remaining_copy as f64 + self.accumulated_error + self.pitch_frames as f64) / r + 0.5) as i64;
        self.accumulated_error = 0.0;
        Self::ensure(&mut self.input, self.ch, 0, remaining + 2 * self.max_required);
        let from = remaining * self.ch;
        for v in &mut self.input[from..from + 2 * self.max_required * self.ch] {
            *v = 0.0;
        }
        self.input_frames += 2 * self.max_required;
        self.process_stream_input();
        if self.output_frames as i64 > expected {
            self.output_frames = expected.max(0) as usize;
        }
        self.input_frames = 0;
        self.remaining_copy = 0;
        self.pitch_frames = 0;
    }

    pub fn flush(&mut self) {
        self.input_frames = 0;
        self.output_frames = 0;
        self.pitch_frames = 0;
        self.old_rate_pos = 0;
        self.new_rate_pos = 0;
        self.remaining_copy = 0;
        self.prev_period = 0;
        self.accumulated_error = 0.0;
        self.prev_min_diff = 0.0;
        self.min_diff = 0.0;
        self.max_diff = 0.0;
    }

    fn copy_to_output(&mut self, pos: usize, frames: usize) {
        Self::ensure(&mut self.output, self.ch, self.output_frames, frames);
        let (ch, o) = (self.ch, self.output_frames * self.ch);
        self.output[o..o + frames * ch].copy_from_slice(&self.input[pos * ch..(pos + frames) * ch]);
        self.output_frames += frames;
    }

    fn copy_input_to_output(&mut self, pos: usize) -> usize {
        let n = self.max_required.min(self.remaining_copy);
        self.copy_to_output(pos, n);
        self.remaining_copy -= n;
        n
    }

    fn find_pitch_period(&mut self, pos: usize) -> i32 {
        let skip = if self.input_rate > AMDF_FREQUENCY { self.input_rate / AMDF_FREQUENCY } else { 1 };
        let mut period = self.period_in(pos, skip, self.min_period / skip, self.max_period / skip);
        if skip != 1 {
            period *= skip;
            period = self.period_in(pos, 1, (period - skip * 4).max(self.min_period), (period + skip * 4).min(self.max_period));
        }
        let ret = if self.previous_period_better() { self.prev_period } else { period };
        self.prev_min_diff = self.min_diff;
        self.prev_period = period;
        ret
    }

    /// The period from frame `pos` on, in runs of `skip` frames.
    fn period_in(&mut self, pos: usize, skip: i32, min_p: i32, max_p: i32) -> i32 {
        down_sample(&self.input, pos, skip as usize, self.max_required / skip as usize, self.ch, &mut self.down);
        let period;
        (period, self.min_diff, self.max_diff) = find_period(&self.down, min_p, max_p);
        period
    }

    fn previous_period_better(&self) -> bool {
        if self.min_diff == 0.0 || self.prev_period == 0 {
            return false;
        }
        if self.max_diff > self.min_diff * 3.0 {
            return false;
        }
        if self.min_diff * 2.0 <= self.prev_min_diff * 3.0 {
            return false;
        }
        true
    }

    fn adjust_rate(&mut self, rate: f32, original_output_frames: usize) {
        if self.output_frames == original_output_frames {
            return;
        }
        let mut new_rate = (self.input_rate as f32 / rate) as i64;
        let mut old_rate = self.input_rate as i64;
        while new_rate != 0 && old_rate != 0 && new_rate % 2 == 0 && old_rate % 2 == 0 {
            new_rate /= 2;
            old_rate /= 2;
        }
        self.move_new_samples_to_pitch_buffer(original_output_frames);
        let steps = self.pitch_frames.saturating_sub(1);
        if steps > 0 && new_rate > 0 && old_rate > 0 {
            // Exact upper bound on output frames for `steps` input steps, so `output` grows at most once.
            let head = (((self.old_rate_pos + 1) * new_rate - self.new_rate_pos * old_rate).max(0) as u128).div_ceil(old_rate as u128) as usize;
            let tail = (steps as u128 * new_rate as u128).div_ceil(old_rate as u128) as usize;
            Self::ensure(&mut self.output, self.ch, self.output_frames, head + tail + 2);
            let mut cursor = RateCursor { old_pos: self.old_rate_pos, new_pos: self.new_rate_pos, old_rate, new_rate };
            interpolate_frames(&self.pitch_buf, steps, self.ch, &mut self.output, &mut self.output_frames, &mut cursor);
            (self.old_rate_pos, self.new_rate_pos) = (cursor.old_pos, cursor.new_pos);
        }
        self.remove_pitch_frames(steps);
    }

    fn move_new_samples_to_pitch_buffer(&mut self, original_output_frames: usize) {
        let n = self.output_frames - original_output_frames;
        let ch = self.ch;
        Self::ensure(&mut self.pitch_buf, ch, self.pitch_frames, n);
        let (src, dst) = (original_output_frames * ch, self.pitch_frames * ch);
        self.pitch_buf[dst..dst + n * ch].copy_from_slice(&self.output[src..src + n * ch]);
        self.output_frames = original_output_frames;
        self.pitch_frames += n;
    }

    fn remove_pitch_frames(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        let ch = self.ch;
        self.pitch_buf.copy_within(n * ch..self.pitch_frames * ch, 0);
        self.pitch_frames -= n;
    }

    fn skip_pitch_period(&mut self, pos: usize, speed: f64, period: i32) -> usize {
        let n;
        if speed >= 2.0 {
            let expected = period as f64 / (speed - 1.0) + self.accumulated_error;
            n = expected.round() as i64;
            self.accumulated_error = expected - n as f64;
        } else {
            n = period as i64;
            let expected = period as f64 * (2.0 - speed) / (speed - 1.0) + self.accumulated_error;
            self.remaining_copy = expected.round() as usize;
            self.accumulated_error = expected - self.remaining_copy as f64;
        }
        let n = n.max(0) as usize;
        Self::ensure(&mut self.output, self.ch, self.output_frames, n);
        overlap_add(n, self.ch, &mut self.output, self.output_frames, &self.input, pos, pos + period as usize);
        self.output_frames += n;
        n
    }

    fn insert_pitch_period(&mut self, pos: usize, speed: f64, period: i32) -> usize {
        let n;
        if speed < 0.5 {
            let expected = period as f64 * speed / (1.0 - speed) + self.accumulated_error;
            n = expected.round() as i64;
            self.accumulated_error = expected - n as f64;
        } else {
            n = period as i64;
            let expected = period as f64 * (2.0 * speed - 1.0) / (1.0 - speed) + self.accumulated_error;
            self.remaining_copy = expected.round() as usize;
            self.accumulated_error = expected - self.remaining_copy as f64;
        }
        let n = n.max(0) as usize;
        let (ch, p) = (self.ch, period as usize);
        Self::ensure(&mut self.output, ch, self.output_frames, p + n);
        let o = self.output_frames * ch;
        self.output[o..o + p * ch].copy_from_slice(&self.input[pos * ch..(pos + p) * ch]);
        overlap_add(n, ch, &mut self.output, self.output_frames + p, &self.input, pos + p, pos);
        self.output_frames += p + n;
        n
    }

    fn change_speed(&mut self, speed: f64) {
        if self.input_frames < self.max_required {
            return;
        }
        let frames = self.input_frames;
        let mut pos = 0;
        loop {
            if self.remaining_copy > 0 {
                pos += self.copy_input_to_output(pos);
            } else {
                let period = self.find_pitch_period(pos);
                if speed > 1.0 {
                    pos += period as usize + self.skip_pitch_period(pos, speed, period);
                } else {
                    pos += self.insert_pitch_period(pos, speed, period);
                }
            }
            if pos + self.max_required > frames {
                break;
            }
        }
        let ch = self.ch;
        let remaining = self.input_frames - pos;
        self.input.copy_within(pos * ch..(pos + remaining) * ch, 0);
        self.input_frames = remaining;
    }

    fn process_stream_input(&mut self) {
        let original = self.output_frames;
        let s = self.speed as f64 / self.pitch as f64;
        let r = self.rate * self.pitch;
        if s > MINIMUM_SPEEDUP_RATE as f64 || s < MINIMUM_SLOWDOWN_RATE as f64 {
            self.change_speed(s);
        } else {
            let n = self.input_frames;
            self.copy_to_output(0, n);
            self.input_frames = 0;
        }
        if r != 1.0 {
            self.adjust_rate(r, original);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, secs: f64, hz: f64) -> Vec<f32> {
        (0..(rate as f64 * secs) as usize)
            .flat_map(|i| {
                let v = ((i as f64 / rate as f64 * hz * std::f64::consts::TAU).sin() * 0.366) as f32;
                [v, v]
            })
            .collect()
    }

    fn run(s: &mut Sonic, x: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        let mut buf = vec![0f32; 1 << 16];
        for c in x.chunks(4096) {
            s.queue_input(c);
            let n = s.get_output(&mut buf);
            out.extend_from_slice(&buf[..n * 2]);
        }
        s.queue_end_of_stream();
        loop {
            let n = s.get_output(&mut buf);
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n * 2]);
        }
        out
    }

    fn hz(x: &[f32], rate: u32) -> f64 {
        let l: Vec<f32> = x.as_chunks::<2>().0.iter().map(|f| f[0]).collect();
        let m = &l[l.len() / 4..l.len() * 3 / 4];
        m.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f64 / (m.len() as f64 / rate as f64)
    }

    #[test]
    fn speed_and_pitch() {
        let x = sine(44100, 4.0, 220.0);
        let y = run(&mut Sonic::new(44100, 2, 1.25, 1.0, 44100), &x);
        let secs = y.len() as f64 / 2.0 / 44100.0;
        assert!((secs - 3.2).abs() < 0.01, "{secs}");
        assert!((hz(&y, 44100) - 220.0).abs() < 3.0, "{}", hz(&y, 44100));

        // Pitch keeps length and moves up.
        let x = sine(44100, 4.0, 200.0);
        let y = run(&mut Sonic::new(44100, 2, 1.0, 1.1, 44100), &x);
        let secs = y.len() as f64 / 2.0 / 44100.0;
        assert!((secs - 4.0).abs() < 0.01, "{secs}");
        assert!((hz(&y, 44100) - 220.0).abs() < 3.0, "{}", hz(&y, 44100));

        // Unchanged is a copy.
        let x = sine(48000, 1.0, 330.0);
        assert_eq!(run(&mut Sonic::new(48000, 2, 1.0, 1.0, 48000), &x), x);
    }

    #[test]
    fn changing_pitch_keeps_the_held_frame_and_uses_the_new_rate() {
        // Moving speed with pitch isolates the resampler from time stretching.
        for (from, to) in [(1.1, 0.9), (0.9, 1.1), (1.1, 1.0)] {
            let mut s = Sonic::new(48_000, 1, from, from, 48_000);
            let mut out = [0.0; 10_000];
            s.queue_input(&[0.5f32; 8192]);
            s.get_output(&mut out);
            s.set(to, to);
            s.queue_input(&[0.0; 4096]);
            let n = s.get_output(&mut out);
            assert!(n.abs_diff((4096.0 / to).round() as usize) <= 1, "{from} to {to}: {n} frames");
            assert_eq!(out[0], 0.5, "the held frame plays first");
            assert!(out[..n].iter().all(|&x| (0.0..=0.5).contains(&x)), "interpolation stays between the samples");
        }
    }
}
