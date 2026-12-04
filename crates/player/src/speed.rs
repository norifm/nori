//! Speed and pitch processor: [`crate::sonic::Sonic`] over little-endian PCM bytes.

use crate::pcm::Encoding;
use crate::sonic::Sonic;

const CLOSE_THRESHOLD: f32 = 0.0001;

/// Whether speed or pitch differs from 1 beyond float noise (otherwise the stage is bypassed).
pub fn speed_active(speed: f32, pitch: f32) -> bool {
    (speed - 1.0).abs() >= CLOSE_THRESHOLD || (pitch - 1.0).abs() >= CLOSE_THRESHOLD
}

#[derive(Clone)]
enum Engine {
    Short(Sonic<i16>),
    Float(Sonic<f32>),
}

pub struct SpeedPitch {
    rate: u32,
    ch: usize,
    enc: Encoding,
    speed: f32,
    pitch: f32,
    engine: Engine,
}

/// `clone_from` keeps the buffers' memory (the sink copies the chain's state without allocating).
impl Clone for SpeedPitch {
    fn clone(&self) -> Self {
        SpeedPitch { engine: self.engine.clone(), ..*self }
    }

    fn clone_from(&mut self, o: &Self) {
        match (&mut self.engine, &o.engine) {
            (Engine::Short(a), Engine::Short(b)) => a.clone_from(b),
            (Engine::Float(a), Engine::Float(b)) => a.clone_from(b),
            (a, b) => *a = b.clone(),
        }
        let SpeedPitch { rate, ch, enc, speed, pitch, engine: _ } = *o;
        (self.rate, self.ch, self.enc, self.speed, self.pitch) = (rate, ch, enc, speed, pitch);
    }
}

impl SpeedPitch {
    pub fn new(rate: u32, channels: usize, enc: Encoding) -> SpeedPitch {
        let ch = channels.clamp(1, 8);
        let mut p = SpeedPitch {
            rate,
            ch,
            enc,
            speed: 1.0,
            pitch: 1.0,
            engine: Engine::Short(Sonic::new(rate, ch, 1.0, 1.0, rate)),
        };
        p.flush();
        p
    }

    /// From the next input on; what is queued plays on. Invalid values mean 1.
    pub fn set(&mut self, speed: f32, pitch: f32) {
        self.speed = if speed > 0.0 && speed.is_finite() { speed } else { 1.0 };
        self.pitch = if pitch > 0.0 && pitch.is_finite() { pitch } else { 1.0 };
        match &mut self.engine {
            Engine::Short(s) => s.set(self.speed, self.pitch),
            Engine::Float(s) => s.set(self.speed, self.pitch),
        }
    }

    pub fn active(&self) -> bool {
        speed_active(self.speed, self.pitch)
    }

    /// Starts a new stream (seek or new parameters) at the current settings.
    pub fn flush(&mut self) {
        self.engine = match self.enc {
            Encoding::Pcm16 => Engine::Short(Sonic::new(self.rate, self.ch, self.speed, self.pitch, self.rate)),
            Encoding::Float => Engine::Float(Sonic::new(self.rate, self.ch, self.speed, self.pitch, self.rate)),
        };
    }

    /// Takes interleaved bytes in the configured encoding; appends ready output to `out`.
    pub fn process(&mut self, input: &[u8], out: &mut Vec<u8>) {
        match &mut self.engine {
            Engine::Short(s) => s.queue_input_le(input),
            Engine::Float(s) => s.queue_input_le(input),
        }
        self.drain(out);
    }

    fn drain(&mut self, out: &mut Vec<u8>) {
        match &mut self.engine {
            Engine::Short(s) => s.drain_le(out),
            Engine::Float(s) => s.drain_le(out),
        }
    }

    /// Flushes the remaining output at end of input.
    pub fn end_of_stream(&mut self, out: &mut Vec<u8>) {
        match &mut self.engine {
            Engine::Short(s) => s.queue_end_of_stream(),
            Engine::Float(s) => s.queue_end_of_stream(),
        }
        self.drain(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(secs: f64, hz: f64) -> Vec<u8> {
        (0..(44100.0 * secs) as usize)
            .flat_map(|i| {
                let v = ((i as f64 / 44100.0 * hz * std::f64::consts::TAU).sin() * 12000.0) as i16;
                [v, v]
            })
            .flat_map(|v| v.to_le_bytes())
            .collect()
    }

    #[test]
    fn faster_is_shorter() {
        let mut p = SpeedPitch::new(44100, 2, Encoding::Pcm16);
        p.set(1.5, 1.0);
        p.flush();
        let mut out = Vec::new();
        for c in sine(3.0, 220.0).chunks(8192) {
            p.process(c, &mut out);
        }
        p.end_of_stream(&mut out);
        let secs = out.len() as f64 / 4.0 / 44100.0;
        assert!((secs - 2.0).abs() < 0.01, "{secs}");

        // Active only off unity.

        assert!(!speed_active(1.0, 1.0));
        assert!(!speed_active(1.00005, 0.99995), "float noise");
        assert!(speed_active(1.25, 1.0));
        assert!(speed_active(1.0, 0.9));
        assert!(speed_active(1.0001, 1.0), "the threshold itself counts");
    }
}
