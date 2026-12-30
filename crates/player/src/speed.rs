//! Speed and pitch processor: [`crate::sonic::Sonic`] over little-endian float bytes.

use crate::sonic::{Paused, Sonic};

const CLOSE_THRESHOLD: f32 = 0.0001;

/// Whether speed or pitch differs from 1 beyond float noise (otherwise the stage is bypassed).
pub fn speed_active(speed: f32, pitch: f32) -> bool {
    (speed - 1.0).abs() >= CLOSE_THRESHOLD || (pitch - 1.0).abs() >= CLOSE_THRESHOLD
}

pub struct SpeedPitch {
    rate: u32,
    ch: usize,
    speed: f32,
    pitch: f32,
    sonic: Sonic,
}

impl SpeedPitch {
    pub fn new(rate: u32, channels: usize) -> SpeedPitch {
        let ch = channels.clamp(1, 8);
        SpeedPitch { rate, ch, speed: 1.0, pitch: 1.0, sonic: Sonic::new(rate, ch, 1.0, 1.0, rate) }
    }

    /// From the next input on; what is queued plays on. Invalid values mean 1.
    pub fn set(&mut self, speed: f32, pitch: f32) {
        self.speed = if speed > 0.0 && speed.is_finite() { speed } else { 1.0 };
        self.pitch = if pitch > 0.0 && pitch.is_finite() { pitch } else { 1.0 };
        self.sonic.set(self.speed, self.pitch);
    }

    pub fn active(&self) -> bool {
        speed_active(self.speed, self.pitch)
    }

    /// Starts a new stream (seek or new parameters) at the current settings.
    pub fn flush(&mut self) {
        self.sonic = Sonic::new(self.rate, self.ch, self.speed, self.pitch, self.rate);
    }

    /// Where it is and the input frames it holds ([`Sonic::pause`]).
    pub(crate) fn pause(&self) -> (Paused, usize) {
        self.sonic.pause()
    }

    /// One that goes on from `at`, at the speed it had there.
    pub(crate) fn resumed(rate: u32, channels: usize, at: &Paused) -> SpeedPitch {
        let mut p = SpeedPitch::new(rate, channels);
        p.sonic.resume(at);
        p
    }

    /// Takes interleaved float samples; appends ready output to `out`.
    pub fn process(&mut self, input: &[u8], out: &mut Vec<u8>) {
        self.sonic.queue_input_le(input);
        self.sonic.drain_le(out);
    }

    /// Flushes the remaining output at end of input.
    pub fn end_of_stream(&mut self, out: &mut Vec<u8>) {
        self.sonic.queue_end_of_stream();
        self.sonic.drain_le(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(secs: f64, hz: f64) -> Vec<u8> {
        (0..(44100.0 * secs) as usize)
            .flat_map(|i| {
                let v = ((i as f64 / 44100.0 * hz * std::f64::consts::TAU).sin() * 0.366) as f32;
                [v, v]
            })
            .flat_map(|v| v.to_le_bytes())
            .collect()
    }

    #[test]
    fn faster_is_shorter() {
        let mut p = SpeedPitch::new(44100, 2);
        p.set(1.5, 1.0);
        p.flush();
        let mut out = Vec::new();
        for c in sine(3.0, 220.0).chunks(8192) {
            p.process(c, &mut out);
        }
        p.end_of_stream(&mut out);
        let secs = out.len() as f64 / 8.0 / 44100.0;
        assert!((secs - 2.0).abs() < 0.01, "{secs}");

        // Active only off unity.

        assert!(!speed_active(1.0, 1.0));
        assert!(!speed_active(1.00005, 0.99995), "float noise");
        assert!(speed_active(1.25, 1.0));
        assert!(speed_active(1.0, 0.9));
        assert!(speed_active(1.0001, 1.0), "the threshold itself counts");
    }
}
