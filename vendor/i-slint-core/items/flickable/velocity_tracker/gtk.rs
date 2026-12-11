// NORI: GTK's scroll_history_finish averages the last 150 ms of motion up to lift-off.

use super::Velocity;
use super::ring_buffer::VelocityRingBuffer;
use crate::animations::Instant;
use crate::lengths::LogicalVector;
use core::time::Duration;

const HISTORY: Duration = Duration::from_millis(150);
/// More samples than a touchpad sends in [`HISTORY`].
const CAPACITY: usize = 64;

#[derive(Default, Debug)]
pub(crate) struct GtkVelocityTracker {
    buffer: VelocityRingBuffer<CAPACITY>,
}

impl GtkVelocityTracker {
    pub(crate) fn push(&mut self, time: Instant, delta: LogicalVector) {
        self.buffer.push(time, delta);
    }

    pub(crate) fn velocity(&self, release_time: Instant) -> Option<Velocity> {
        let mut recent =
            self.buffer.iter().filter(|(time, _)| release_time.duration_since(*time) <= HISTORY);
        let (first, delta) = recent.next()?;
        let distance = recent.fold(*delta, |sum, (_, delta)| sum + *delta);
        let span = release_time.duration_since(*first);
        // Wayland timestamps have millisecond resolution.
        if span < Duration::from_millis(1) {
            return None;
        }
        Some(distance / span.as_secs_f32())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn velocity(samples: &[(u64, f32)], release: u64) -> f32 {
        let start = Instant::default();
        let mut tracker = GtkVelocityTracker::default();
        for (millis, distance) in samples {
            tracker.push(start + Duration::from_millis(*millis), LogicalVector::new(0., *distance));
        }
        tracker.velocity(start + Duration::from_millis(release)).map_or(0., |velocity| velocity.y)
    }

    #[test]
    fn all_the_motion_over_the_time_to_the_release() {
        // As GTK counts it: the first sample's motion too, over the time from it to the release.
        assert_eq!(velocity(&[(0, 10.), (10, 20.), (20, 30.)], 20), 3000.);
        // Batched events, some arriving together, give the same as evenly spread ones.
        assert_eq!(velocity(&[(0, 10.), (19, 20.), (20, 30.)], 20), 3000.);
        // Fingers that rest before lifting slow the fling down.
        assert_eq!(velocity(&[(0, 10.), (10, 20.), (20, 30.)], 100), 600.);
    }

    #[test]
    fn only_the_150_ms_before_the_release_count() {
        assert_eq!(velocity(&[(0, 1000.), (200, 10.), (250, 20.), (300, 30.)], 300), 600.);
        // Fingers that rest longer before lifting don't fling.
        assert_eq!(velocity(&[(0, 10.), (10, 20.), (20, 30.)], 200), 0.);
    }

    #[test]
    fn a_single_sample_has_no_speed() {
        assert_eq!(velocity(&[(0, 10.)], 0), 0.);
    }
}
