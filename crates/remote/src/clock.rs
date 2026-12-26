//! Time between devices. A device says where its song was together with when, on its own clock
//! ([`now_us`]); a controller learns how that clock stands to its own from time exchanges, as NTP does:
//! it sends at `t1`, the device receives at `t2` and answers at `t3`, the answer arrives at `t4`. Of the
//! exchanges kept, those with the shortest round trips are the ones least delayed one way more than the
//! other: a line through their offsets, the faster weighing more, gives the offset and the clocks'
//! drift. One more exchange moves it a little, never by what one exchange's delays say.

use std::collections::VecDeque;

/// This device's clock for remote timing, µs ([`nori_time::device_us`]). A remote reads it through its
/// executor (`nori_tasks::Tasks::now_us`), which a test simulates.
pub use nori_time::device_us as now_us;

/// One time exchange, µs: sent (`t1`) and answered (`t4`) on the controller's clock, received (`t2`) and
/// answered (`t3`) on the device's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Exchange {
    pub t1: i64,
    pub t2: i64,
    pub t3: i64,
    pub t4: i64,
}

impl Exchange {
    /// The device's clock minus the controller's, exact when both ways took as long.
    fn offset(&self) -> i64 {
        ((self.t2 - self.t1) + (self.t3 - self.t4)) / 2
    }

    /// Time on the way there and back.
    fn round_trip(&self) -> i64 {
        (self.t4 - self.t1) - (self.t3 - self.t2)
    }
}

#[derive(Debug, Clone, Copy)]
struct Sample {
    /// The controller's time halfway through the exchange.
    at: i64,
    offset: i64,
    round_trip: i64,
}

/// Exchanges kept: at one every [`EVERY_US`], drift is followed over the last few minutes.
const KEPT: usize = 32;

/// Exchanges a controller makes when it starts mirroring, and then one this often while it does.
pub const BURST: usize = 8;
pub const EVERY_US: i64 = 15_000_000;

/// Drift is reckoned once the exchanges used span this long (the burst and two more); before that, the
/// clocks are taken as running at one pace.
const DRIFT_SPAN_US: i64 = 30_000_000;

/// Exchanges whose round trip took this much (or half again) more than the fastest's are not used, µs.
const NEAR_US: i64 = 2_000;

/// The way there and back of an exchange on a home network, µs.
const SURE_TRIP_US: i64 = 15_000;

/// An exchange this far off the estimate, beyond what its own round trip explains, means the device's
/// clock started again (it restarted): what was learned of the old one is dropped.
const JUMP_US: i64 = 100_000;

/// How a device's clock stands to this one's, from the time exchanges with it.
#[derive(Debug, Clone, Default)]
pub struct ClockSync {
    samples: VecDeque<Sample>,
}

impl ClockSync {
    /// The offset after the startup burst can discard delayed exchanges.
    pub fn settled_offset_at(&self, at: i64) -> Option<i64> {
        self.settled_offset_and_rate_at(at).map(|(offset, _)| offset)
    }

    /// As [`Self::settled_offset_at`], with device microseconds per local microsecond.
    pub fn settled_offset_and_rate_at(&self, at: i64) -> Option<(i64, f64)> {
        (self.samples.len() >= BURST).then(|| self.offset_and_rate_at(at)).flatten()
    }

    pub fn add(&mut self, e: Exchange) {
        let s = Sample { at: (e.t1 + e.t4) / 2, offset: e.offset(), round_trip: e.round_trip().max(0) };
        // A faster exchange can correct the delay in the old estimate without a clock restart.
        let previous_trip = self.samples.iter().map(|s| s.round_trip).min().unwrap_or(0);
        if self.offset_at(s.at).is_some_and(|o| (s.offset - o).abs() > previous_trip + s.round_trip + JUMP_US) {
            self.samples.clear();
        }
        if self.samples.len() == KEPT {
            self.samples.pop_front();
        }
        self.samples.push_back(s);
    }

    /// [`ClockSync::offset_at`] once an exchange was quick enough to place a playhead by: at most
    /// [`SURE_TRIP_US`] there and back, so the offset is off by half that at worst.
    pub fn sure_offset_at(&self, at: i64) -> Option<i64> {
        self.quick().then(|| self.offset_at(at)).flatten()
    }

    /// Whether a direct reading is preferable to going through the shared server.
    pub fn quick(&self) -> bool {
        self.samples.iter().any(|s| s.round_trip <= SURE_TRIP_US)
    }

    /// The device's clock minus this one's, at this one's time `at`; None before any exchange.
    pub fn offset_at(&self, at: i64) -> Option<i64> {
        self.offset_and_rate_at(at).map(|(offset, _)| offset)
    }

    /// As [`Self::offset_at`], with device microseconds per local microsecond.
    /// A playhead reported once can keep moving for minutes between updates.
    pub fn offset_and_rate_at(&self, at: i64) -> Option<(i64, f64)> {
        let fastest = self.samples.iter().map(|s| s.round_trip).min()?;
        // An exchange's offset is off by at most half what its round trip took beyond the fastest's:
        // the slower ones are left out, the rest weigh less the slower they were.
        let near = fastest + (fastest / 2).max(NEAR_US);
        let good = self.samples.iter().filter(|s| s.round_trip <= near).map(|s| (s.at as f64, s.offset as f64, 1.0 / ((s.round_trip - fastest + 1_000) as f64).powi(2)));
        let (mut total, mut time, mut offset) = (0.0, 0.0, 0.0);
        let (mut first, mut last) = (f64::MAX, f64::MIN);
        for (t, o, weight) in good.clone() {
            total += weight;
            time += t * weight;
            offset += o * weight;
            first = first.min(t);
            last = last.max(t);
        }
        let (mean_at, mean) = (time / total, offset / total);
        // The drift, once the exchanges span long enough to tell it from their jitter.
        let (mut num, mut den) = (0.0, 0.0);
        for g in good.filter(|_| last - first >= DRIFT_SPAN_US as f64) {
            num += g.2 * (g.0 - mean_at) * (g.1 - mean);
            den += g.2 * (g.0 - mean_at).powi(2);
        }
        let slope = if den > 0.0 { num / den } else { 0.0 };
        // A step in network delay can look like extreme drift over a short
        // interval. Never turn it into a sustained change in playback rate.
        let slope = if slope.abs() <= 0.001 { slope } else { 0.0 };
        Some(((mean + slope * (at as f64 - mean_at)).round() as i64, 1.0 + slope))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Times exchanges go out as a controller sends them: a burst from `start`, then one every
    /// [`EVERY_US`], `n` in all.
    fn sent(start: i64, n: usize) -> impl Iterator<Item = i64> {
        (0..n as i64).map(move |k| if k < BURST as i64 { start + k * 250_000 } else { start + (k - BURST as i64 + 1) * EVERY_US })
    }

    /// A controller and a device whose clock reads `skew` µs more and runs `ppm` faster, exchanging at
    /// `times`, with each way's delay picked by `delays` (there, back) for exchange `k`.
    fn exchanges(skew: i64, ppm: f64, times: impl Iterator<Item = i64>, delays: impl Fn(usize) -> (i64, i64)) -> (ClockSync, impl Fn(i64) -> i64) {
        let device = move |t: i64| t + skew + (t as f64 * ppm / 1e6) as i64;
        let mut sync = ClockSync::default();
        for (k, t1) in times.enumerate() {
            let (there, back) = delays(k);
            let t2 = device(t1 + there);
            let t3 = t2 + 300;
            let t4 = t1 + there + 300 + back;
            sync.add(Exchange { t1, t2, t3, t4 });
        }
        (sync, device)
    }

    /// A small deterministic jitter, 0 to `max` µs.
    fn jitter(k: usize, salt: u64, max: i64) -> i64 {
        let x = (k as u64 + 1).wrapping_mul(6364136223846793005).wrapping_add(salt).rotate_left(29);
        (x % (max as u64 + 1)) as i64
    }

    #[test]
    fn a_skewed_clock_is_found_through_lopsided_delays() {
        // Seven seconds ahead; the answers wait up to 400 ms longer than the commands, but for a quarter of them.
        let (sync, device) = exchanges(7_000_000, 0.0, sent(1_000_000, BURST), |k| (2_000 + jitter(k, 1, 3_000), 2_000 + if k % 4 == 1 { 0 } else { 100_000 + jitter(k, 2, 300_000) }));
        let at = 2_000_000;
        let err = sync.offset_at(at).unwrap() - (device(at) - at);
        assert!(err.abs() <= 2_000, "{err} µs off");
    }

    #[test]
    fn drift_is_followed() {
        // (ppm, exchanges, read this long after the last, most off µs). 40 ppm is 2.4 ms a minute; 400
        // ppm (an emulator's clock) is 6 ms between two exchanges.
        for (ppm, n, after, most) in [(40.0, 40, 60_000_000, 1_500), (400.0, BURST + 3, EVERY_US, 1_500), (-400.0, BURST + 20, EVERY_US, 1_500)] {
            let (sync, device) = exchanges(-3_000_000, ppm, sent(0, n), |k| (1_000 + jitter(k, 3, 2_000), 1_000 + jitter(k, 4, 2_000)));
            let at = sent(0, n).last().unwrap() + after;
            let err = sync.offset_at(at).unwrap() - (device(at) - at);
            assert!(err.abs() <= most, "{ppm} ppm, {n} exchanges: {err} µs off");
        }
    }

    #[test]
    fn each_exchange_moves_the_offset_little() {
        // Through a relay: 30 to 70 ms either way, two answers in three waiting up to 200 ms more for a
        // poll. An exchange faster than those before may move it by what it shows; the rest hardly do.
        let device = |t: i64| t + 5_000_000 + (t as f64 * 40.0 / 1e6) as i64;
        let mut sync = ClockSync::default();
        let mut moves = Vec::new();
        for (k, t1) in sent(1_000_000, 60).enumerate() {
            let there = 30_000 + jitter(k, 1, 40_000);
            let back = 30_000 + jitter(k, 2, 40_000) + if k % 3 == 0 { 0 } else { jitter(k, 3, 200_000) };
            let t2 = device(t1 + there);
            let was = sync.offset_at(t1);
            sync.add(Exchange { t1, t2, t3: t2 + 300, t4: t1 + there + 300 + back });
            let offset = sync.offset_at(t1).unwrap();
            let err = offset - (device(t1) - t1);
            assert!(err.abs() <= 20_000, "exchange {k}: {err} µs off");
            if let Some(was) = was.filter(|_| k >= BURST) {
                moves.push((offset - was).abs());
            }
        }
        let mean = moves.iter().sum::<i64>() / moves.len() as i64;
        let most = moves.iter().max().unwrap();
        assert!(mean <= 2_000 && *most <= 15_000, "moved {mean} µs on average, {most} µs at most");
    }

    #[test]
    fn a_faster_exchange_keeps_the_startup_burst() {
        for first in [(500_000, 1_000), (1_000, 500_000)] {
            let (sync, _) = exchanges(5_000_000, 0.0, sent(0, BURST), |k| {
                if k == 0 { first } else { (1_000, 1_000) }
            });
            assert_eq!(sync.settled_offset_at(2_000_000), Some(5_000_000));
        }
    }

    #[test]
    fn a_restarted_clock_is_learned_again() {
        let (mut sync, _) = exchanges(5_000_000, 0.0, sent(0, BURST), |_| (1_000, 1_000));
        let t1 = 10_000_000;
        sync.add(Exchange { t1, t2: t1 + 1_000 + 42, t3: t1 + 1_300 + 42, t4: t1 + 2_300 });
        assert_eq!(sync.offset_at(t1), Some(42));
        assert_eq!(ClockSync::default().offset_at(t1), None);
    }
}
