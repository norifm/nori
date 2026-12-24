//! The outgoing song down to its singer ([`SingerStays`](crate::types::SingerStays)). The player has the whole ending in
//! memory before the mix starts, so its band is taken out there, a little ahead of where the mix reads it: whatever the
//! mix then does to the song's speed needs to know nothing of it.

use super::solo::{Keeps, Solo};
use crate::pcm::Encoding;

/// How long the network hears the song before its band goes, seconds.
const WARM_S: f64 = 0.5;
/// Over how long a song that was heard whole up to there is let down to its singer, seconds.
const LET_DOWN_S: f64 = 0.2;

pub(crate) struct Alone {
    hold: Solo,
    ch: usize,
    warm: usize,
    let_down: usize,
    /// Frames of the ending: where the band starts to go, over how many, and where the ending stops.
    from: usize,
    over: usize,
    end: usize,
    /// The next frame read. The one `delay` before it is the next one done.
    fed: usize,
    on: bool,
}

impl Alone {
    /// None where there is nothing to tell the singer from the band with.
    pub fn new(rate: f64, ch: usize) -> Option<Self> {
        let hold = Solo::new(rate, ch, Keeps::Singer)?;
        Some(Alone { hold, ch, warm: (WARM_S * rate) as usize, let_down: (LET_DOWN_S * rate) as usize, from: 0, over: 1, end: 0, fed: 0, on: false })
    }

    /// For an ending of `end` frames of a new mix: its band goes from frame `from` on, `over` frames; None lets it be.
    pub fn start(&mut self, goes: Option<(usize, usize)>, end: usize) {
        self.on = goes.is_some_and(|(from, _)| from < end);
        let Some((from, over)) = goes.filter(|_| self.on) else { return };
        self.hold.clear();
        (self.from, self.over, self.end) = (from, over.max(1), end);
        self.fed = from.saturating_sub(self.warm);
    }

    /// Frames over which a song heard whole is let down to its singer.
    pub fn let_down(&self) -> usize {
        self.let_down
    }

    pub fn rescale(&mut self, gain: f32) {
        self.hold.rescale(gain);
    }

    /// Sees to it that `ending` is ready up to frame `to`.
    pub fn run(&mut self, ending: &mut [u8], enc: Encoding, to: usize) {
        if !self.on {
            return;
        }
        match enc {
            Encoding::Pcm16 => {
                self.hold.full_scale(32_768.0);
                self.take::<2>(ending, to, |b| f64::from(i16::from_le_bytes(b)), |v| (v.round().clamp(-32_768.0, 32_767.0) as i16).to_le_bytes());
            }
            Encoding::Float => {
                self.hold.full_scale(1.0);
                self.take::<4>(ending, to, |b| f64::from(f32::from_le_bytes(b)), |v| (v as f32).to_le_bytes());
            }
        }
    }

    fn take<const W: usize>(&mut self, ending: &mut [u8], to: usize, load: impl Fn([u8; W]) -> f64, store: impl Fn(f64) -> [u8; W]) {
        let (ch, delay) = (self.ch, self.hold.delay());
        let samples = ending.as_chunks_mut::<W>().0;
        let end = self.end.min(samples.len() / ch);
        let last = to.min(end) + delay;
        let mut frame = [0f64; super::mixer::MAX_CHANNELS];
        while self.fed < last {
            let frame = &mut frame[..ch];
            match samples.get(self.fed * ch..(self.fed + 1) * ch).filter(|_| self.fed < end) {
                Some(x) => frame.iter_mut().zip(x).for_each(|(y, x)| *y = load(*x)),
                None => frame.fill(0.0),
            }
            self.hold.run(frame);
            self.fed += 1;
            let Some(at) = (self.fed - 1).checked_sub(delay).filter(|&at| at >= self.from) else { continue };
            let gone = ((at - self.from) as f64 / self.over as f64).min(1.0);
            for (x, y) in samples[at * ch..(at + 1) * ch].iter_mut().zip(frame) {
                let whole = load(*x);
                *x = store(whole + gone * (*y - whole));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the pieces it is asked for, the ending comes out the same: whole up to where the band goes, and from
    /// there the singer's part in its place in time.
    #[test]
    fn the_band_goes_where_it_should_in_any_pieces() {
        let (rate, frames, from) = (44_100.0, 5 * 44_100, 2 * 44_100);
        let tone = |hz: f64, i: usize| (std::f64::consts::TAU * hz * i as f64 / rate).sin();
        let song: Vec<u8> = (0..frames).flat_map(|i| {
            let v = 0.2 * tone(55.0, i) + 0.2 * tone(440.0, i) * (0.6 + 0.4 * tone(5.0, i));
            [(v * 32_767.0) as i16, (v * 30_000.0) as i16].map(i16::to_le_bytes).concat()
        }).collect();
        let made = |pieces: &[usize]| {
            let mut ending = song.clone();
            let mut alone = Alone::new(rate, 2).unwrap();
            alone.start(Some((from, 2_000)), frames);
            let (mut to, mut i) = (0, 0);
            while to < frames {
                to += pieces[i % pieces.len()];
                i += 1;
                alone.run(&mut ending, Encoding::Pcm16, to);
            }
            ending
        };
        let whole = made(&[frames]);
        assert_eq!(whole[..from * 4], song[..from * 4]);
        assert!(whole == made(&[4_096, 17, 1_000]));
        let level = |x: &[u8], from: usize, to: usize, hz: f64| {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, s) in x.as_chunks::<4>().0[from..to].iter().enumerate() {
                let (v, a) = (f64::from(i16::from_le_bytes([s[0], s[1]])) / 32_768.0, std::f64::consts::TAU * hz * i as f64 / rate);
                (re, im) = (re + v * a.cos(), im + v * a.sin());
            }
            re.hypot(im) * 2.0 / (to - from) as f64
        };
        // Under what a voice can be, all of it is the band's.
        assert!(level(&whole, 3 * 44_100, 4 * 44_100, 55.0) < 0.1 * level(&song, 3 * 44_100, 4 * 44_100, 55.0));
        let mut untouched = song.clone();
        let mut alone = Alone::new(rate, 2).unwrap();
        alone.start(None, frames);
        alone.run(&mut untouched, Encoding::Pcm16, frames);
        assert!(untouched == song);
    }
}
