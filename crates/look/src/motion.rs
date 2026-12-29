//! Seek bar animation ([`SeekPace`]). [`seek_step`] is the older easing, still exposed over JNI for the
//! benchmarks.

/// Easing time constant, seconds.
const EASE_S: f32 = 0.14;
/// Below this gap the bar snaps to the target in one draw.
const SETTLED_PX: f32 = 2.0;
/// Below this gap the bar does not move (absorbs position jitter).
const STILL_PX: f32 = 0.5;
/// How far the bar moves per redraw, in dp (1/160 inch): 0.08 mm, the least an eye tells apart at a phone's
/// distance. Steps finer than this only cost redraws, the most of what an open player uses.
const DRAW_DP: f32 = 0.5;
/// The step under reduced motion.
const REDUCED_DRAW_DP: f32 = 1.0;
/// Wait bounds between draws while keeping up: one frame to one second.
const MIN_WAIT_MS: i32 = 16;
const MAX_WAIT_MS: i32 = 1000;

/// Eases `bar` towards `target` (both 0..1) after `dt_s`. `speed` is bar lengths per second (0 when
/// paused). Returns the new bar and the wait before the next step: 0 = next frame, ms once caught up
/// (one draw per pixel), -1 = paused and settled. The -1 sentinel is kept for the packed JNI return.
pub fn seek_step(bar: f32, target: f32, dt_s: f32, width_px: f32, speed: f32) -> (f32, i32) {
    let width = width_px.max(1.0);
    let gap_px = (target - bar) * width;
    let next = if gap_px.abs() < STILL_PX {
        bar
    } else if gap_px.abs() < SETTLED_PX {
        target
    } else {
        let eased = bar + (target - bar) * (1.0 - (-dt_s / EASE_S).exp());
        // Snap instead of leaving a sub-threshold remainder for another frame.
        if ((target - eased) * width).abs() < SETTLED_PX { target } else { return (eased, 0) }
    };
    if speed <= 0.0 {
        return (next, -1);
    }
    let ahead_px = ((target - next) * width).clamp(0.0, 1.0);
    let px_s = 1.0 / (width * speed);
    (next, (((1.0 - ahead_px) * px_s * 1000.0) as i32).clamp(MIN_WAIT_MS, MAX_WAIT_MS))
}

/// How far a playing seek bar moves between draws, on a screen of `density` pixels to the dp: at least a
/// pixel of the screen's.
pub fn step_px(reduced: bool, density: f32) -> f32 {
    (density * if reduced { REDUCED_DRAW_DP } else { DRAW_DP }).max(1.0)
}

/// The wait before a seek bar `width_px` wide, the song playing at `rate`, is next drawn; ms, one frame to
/// one second. A second of the song is drawn in as many even steps as moves the bar about `step_px` each,
/// so the labels' next second always falls on one of them and never takes a frame of its own.
/// A stopped or buffering clock has no next step until the player reports a new rate.
pub fn wait_ms(position_ms: i64, duration_ms: i64, width_px: f32, rate: f32, step_px: f32) -> Option<i32> {
    if rate <= 0.0 || !rate.is_finite() {
        return None;
    }
    let px_s = if duration_ms > 0 { width_px.max(1.0) * 1000.0 / duration_ms as f32 } else { 0.0 };
    let steps = (px_s / step_px).round().clamp(1.0, 1000.0 / MIN_WAIT_MS as f32);
    let step_ms = 1000.0 / steps;
    let into = position_ms.rem_euclid(1000) as f32 % step_ms;
    // Just past the step: a timer firing on the dot, a fraction of a ms short of it, would need another.
    Some((((step_ms - into) / rate) as i32).saturating_add(1).clamp(MIN_WAIT_MS, MAX_WAIT_MS))
}

/// Glide and cross-fade duration after a jump (new song, seek, crossfade handover).
pub(crate) const GLIDE_S: f32 = 0.32;
/// A move this many pixels beyond normal playback progress counts as a jump and glides.
const JUMP_PX: f32 = 3.0;
/// A position this far from the predicted one cross-fades the time labels.
const JUMP_MS: i64 = 1_500;

/// Smoothstep.
fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Seek bar position and time labels. During normal playback the bar tracks the song exactly, redrawn
/// about once per [`step_px`] ([`wait_ms`]). A jump glides the bar over [`GLIDE_S`] (chasing the moving target)
/// and cross-fades the labels. Call [`SeekPace::sync`] when a page reappears so it does not glide from a
/// stale position.
#[derive(Debug, Clone, PartialEq)]
pub struct SeekPace {
    bar: f32,
    glide: Option<Glide>,
    /// Song position at the last step, 0..1.
    target: f32,
    /// Position and duration the labels show.
    at_ms: i64,
    duration_ms: i64,
    /// The labels fading out.
    fade: Option<Fade>,
    synced: bool,
    /// How far the bar moves per redraw while it keeps up ([`step_px`]).
    step_px: f32,
}

/// The bar gliding to the song after a jump.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Glide {
    /// Bar position where it started.
    from: f32,
    s: f32,
}

/// Labels fading out after a jump.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fade {
    /// Position and duration they show.
    at_ms: i64,
    duration_ms: i64,
    s: f32,
}

/// The bar's share of a song of `duration_ms`; none of one whose length is unknown (0).
fn fraction(position_ms: i64, duration_ms: i64) -> f32 {
    if duration_ms <= 0 {
        return 0.0;
    }
    (position_ms.max(0) as f64 / duration_ms as f64).clamp(0.0, 1.0) as f32
}

/// Elapsed and remaining seconds; a song whose length is unknown (0) counts up with nothing remaining.
fn times(position_ms: i64, duration_ms: i64) -> (i64, i64) {
    let at = if duration_ms > 0 { position_ms.clamp(0, duration_ms) } else { position_ms.max(0) };
    (at / 1000, (duration_ms - at).max(0) / 1000)
}

impl SeekPace {
    /// A bar stepping `step_px` at a time while it keeps up with the song.
    pub const fn new(step_px: f32) -> Self {
        SeekPace { bar: 0.0, glide: None, target: 0.0, at_ms: 0, duration_ms: 0, fade: None, synced: false, step_px }
    }

    /// Jumps straight to the song's position with no glide or fade.
    pub fn sync(&mut self, position_ms: i64, duration_ms: i64) {
        let bar = fraction(position_ms, duration_ms);
        *self = SeekPace { bar, target: bar, at_ms: position_ms.max(0), duration_ms, synced: true, ..SeekPace::new(self.step_px) };
    }

    /// Holds the bar at `bar` (0..1), e.g. where a released scrub left it.
    pub fn hold(&mut self, bar: f32, position_ms: i64, duration_ms: i64) {
        self.sync(position_ms, duration_ms);
        self.bar = bar.clamp(0.0, 1.0);
        self.target = self.bar;
    }

    /// Advances by `dt_s` with the song at `position_ms` of `duration_ms`, playing at `rate` (0: paused).
    /// Returns the wait before the next step: 0 = next frame, ms while playing, -1 = idle until the
    /// inputs change (JNI-packed).
    pub fn step(&mut self, position_ms: i64, duration_ms: i64, dt_s: f32, width_px: f32, rate: f32) -> i32 {
        if !self.synced {
            self.sync(position_ms, duration_ms);
        }
        let width = width_px.max(1.0);
        let dt = dt_s.max(0.0);
        let rate = rate.max(0.0);
        let target = fraction(position_ms, duration_ms);
        let played_ms = (dt * 1000.0 * rate) as i64;
        let expected_px = if duration_ms > 0 { played_ms as f32 / duration_ms as f32 * width } else { 0.0 };

        // Labels: a new duration or an unexpected position starts a cross-fade.
        let predicted = self.at_ms + played_ms;
        if duration_ms != self.duration_ms || (position_ms - predicted).abs() >= JUMP_MS {
            if times(self.at_ms, self.duration_ms) != times(position_ms, duration_ms) {
                self.fade = Some(Fade { at_ms: self.at_ms, duration_ms: self.duration_ms, s: 0.0 });
            }
        } else if let Some(f) = &mut self.fade {
            f.s += dt;
        }
        self.fade = self.fade.filter(|f| f.s < GLIDE_S);
        self.at_ms = position_ms.max(0);
        self.duration_ms = duration_ms;

        // Bar: a jump starts a glide from the drawn position (restarting any glide in progress).
        let gap_px = (target - self.bar) * width;
        let gliding = self.glide.is_some();
        let jumped_again = gliding && ((target - self.target) * width).abs() > JUMP_PX + expected_px;
        if let Some(g) = self.glide.as_mut().filter(|_| !jumped_again) {
            g.s += dt;
        }
        self.target = target;
        if jumped_again || !gliding && gap_px.abs() > JUMP_PX + expected_px {
            self.glide = Some(Glide { from: self.bar, s: 0.0 });
        }
        if let Some(Glide { from, s }) = self.glide {
            let t = s / GLIDE_S;
            if t >= 1.0 {
                self.bar = target;
                self.glide = None;
            } else {
                // The glide's end follows the moving song.
                self.bar = from + (target - from) * ease(t);
                return 0;
            }
        } else if gap_px.abs() >= self.step_px / 4.0 {
            self.bar = target;
        }
        if self.fade.is_some() {
            return 0;
        }
        wait_ms(position_ms, duration_ms, width, rate, self.step_px).unwrap_or(-1)
    }

    /// Drawn bar position, 0..1.
    pub fn bar(&self) -> f32 {
        self.bar
    }

    /// Whether a glide or fade is in progress.
    pub fn moving(&self) -> bool {
        self.glide.is_some() || self.fade.is_some()
    }

    /// Label times (elapsed, remaining) in whole seconds.
    pub fn times(&self) -> (i64, i64) {
        times(self.at_ms, self.duration_ms)
    }

    /// Outgoing label times and the incoming labels' eased opacity, during a cross-fade.
    pub fn fading(&self) -> Option<((i64, i64), f32)> {
        self.fade.map(|f| (times(f.at_ms, f.duration_ms), ease(f.s / GLIDE_S)))
    }

    /// Opacity of the current labels, 0..1.
    pub fn fade(&self) -> f32 {
        self.fading().map_or(1.0, |(_, f)| f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buffering_mirror_has_no_seek_timer_until_it_advances() {
        let next = |rate| wait_ms(70_000, 95_000, 380.0, rate, 1.0);
        assert_eq!(next(0.0), None);
        assert_eq!(next(1.0), Some(251));
        assert_eq!(next(f32::MIN_POSITIVE), Some(MAX_WAIT_MS));
    }

    #[test]
    fn seek_steps() {
        // Far from the target: ease, next frame.
        let (b, w) = seek_step(0.0, 0.5, 0.016, 1000.0, 1.0 / 366.0);
        assert!(b > 0.0 && b < 0.5 && w == 0);
        // One pixel behind: snap; a 366 s song over 1000 px waits ~366 ms.
        let (b, w) = seek_step(0.5, 0.501, 0.016, 1000.0, 1.0 / 366.0);
        assert_eq!((b, w), (0.501, 366));
        assert_eq!(seek_step(0.3, 0.3, 0.016, 1000.0, 0.0), (0.3, -1));
        // Waits clamp to one frame and one second.
        assert_eq!(seek_step(0.3, 0.3, 0.016, 3000.0, 1.0).1, MIN_WAIT_MS);
        assert_eq!(seek_step(0.3, 0.3, 0.016, 10.0, 0.0001).1, MAX_WAIT_MS);

        // Seek step ignores sub pixel jitter.
        // A quarter pixel either way: stay, and wait for the rest of the pixel.
        let (b, w) = seek_step(0.5, 0.50025, 0.4, 1000.0, 1.0 / 366.0);
        assert_eq!(b, 0.5);
        assert!((270..=280).contains(&w), "{w}");
        assert_eq!(seek_step(0.5, 0.49975, 0.4, 1000.0, 1.0 / 366.0).0, 0.5);

        // Seek step draws once per pixel.
        // 366 s over 900 px, stepped with the returned waits: no sub-pixel draws.
        let (width, secs) = (900.0f32, 366.0f32);
        let speed = 1.0 / secs;
        let (mut bar, mut t, mut draws) = (0.2f32, 0.0f32, 0);
        let mut dt = 0.016;
        while t < 10.0 {
            t += dt;
            let target = 0.2 + t * speed;
            let (next, wait) = seek_step(bar, target, dt, width, speed);
            if next != bar {
                draws += 1;
                assert!((next - bar) * width >= STILL_PX, "a sub-pixel draw at {t}");
            }
            bar = next;
            dt = if wait > 0 { wait as f32 / 1000.0 } else { 0.016 };
        }
        // 10 s is ~24.6 px.
        assert!((20..=28).contains(&draws), "{draws} draws");
    }

    /// Steps `pace` at 60 fps for `secs` with the song at `pos(t)`; returns the bar after each step.
    fn frames(pace: &mut SeekPace, secs: f32, duration_ms: i64, pos: impl Fn(f32) -> i64) -> Vec<f32> {
        let mut out = Vec::new();
        let mut t = 0.0;
        while t < secs {
            t += 0.016;
            pace.step(pos(t), duration_ms, 0.016, 1000.0, 1.0);
            out.push(pace.bar());
        }
        out
    }

    /// A song of unknown length (0) still counts its elapsed time.
    #[test]
    fn unknown_length_counts_up() {
        let mut p = SeekPace::new(0.25);
        p.sync(1_000, 0);
        p.step(65_400, 0, 0.016, 1000.0, 1.0);
        assert_eq!((p.times(), p.bar()), ((65, 0), 0.0));
    }

    /// The bar steps half a dp at a time however dense the screen, a whole one under reduced motion, and never
    /// less than a pixel.
    #[test]
    fn steps_by_the_dp() {
        assert_eq!((step_px(false, 1.0), step_px(true, 1.0), step_px(false, 2.625)), (1.0, 1.0, 1.3125));
        // 100 s over 1000 px is 10 px/s: in 10 s 100 px, or 50 dp at two pixels each. The seconds' labels
        // change on those steps, never between them.
        for (step, draws) in [(0.5, 190..=210), (step_px(false, 2.0), 95..=105), (step_px(true, 2.0), 45..=55)] {
            let mut p = SeekPace::new(step);
            p.sync(10_000, 100_000);
            let (mut at, mut dt, mut draws_made) = (10_000i64, 0.0f32, 0);
            while at < 20_000 {
                let wait = p.step(at, 100_000, dt, 1000.0, 1.0);
                assert!(wait > 0, "playback at {at} ms returned a wait of {wait} ms");
                assert_eq!(p.times().0, at / 1000);
                draws_made += 1;
                at += wait as i64;
                dt = wait as f32 / 1000.0;
            }
            assert!(draws.contains(&draws_made), "{draws_made} draws");
        }
    }

    #[test]
    fn playback_moves_between_pixels() {
        let mut p = SeekPace::new(0.25);
        p.sync(60_000, 360_000);
        let mut at = 60_000;
        let mut dt = 0.0;
        for _ in 0..20 {
            let wait = p.step(at, 360_000, dt, 400.0, 1.0);
            // 1.1 px a second in four even steps, the second's own among them.
            assert!((16..=251).contains(&wait), "visible playback waited {wait}ms");
            assert!(((fraction(at, 360_000) - p.bar()) * 400.0).abs() <= 0.26);
            at += wait as i64;
            dt = wait as f32 / 1000.0;
        }
        assert!(p.bar() > fraction(60_000, 360_000));
        assert_eq!(p.step(at, 360_000, dt, 400.0, 0.0), -1);
    }

    #[test]
    fn playback_and_labels() {
        let mut p = SeekPace::new(0.25);
        p.sync(100_000, 200_000);
        // Stepped with the returned waits: never more than a pixel behind.
        let (mut t, mut dt) = (0.0f32, 0.016f32);
        while t < 20.0 {
            t += dt;
            let pos = 100_000 + (t * 1000.0) as i64;
            let wait = p.step(pos, 200_000, dt, 1000.0, 1.0);
            assert!(((fraction(pos, 200_000) - p.bar()) * 1000.0).abs() <= 1.01, "lagging at {t}");
            assert!(!p.moving(), "treated as a jump at {t}");
            assert!(wait > 0);
            dt = wait as f32 / 1000.0;
        }
        assert_eq!(p.times(), (120, 79));

        // Wait ends at next label second.
        let mut p = SeekPace::new(0.25);
        p.sync(10_000, 3_600_000);
        // An hour over 100 px is 36 s per pixel; the labels still tick each second.
        assert_eq!(p.step(10_250, 3_600_000, 0.25, 100.0, 1.0), 751);
    }

    #[test]
    fn new_song_glide() {
        let mut p = SeekPace::new(0.25);
        p.sync(150_000, 200_000);
        let bars = frames(&mut p, 0.6, 180_000, |t| (t * 1000.0) as i64);
        let mut last = 0.75f32;
        for (i, b) in bars.iter().enumerate() {
            assert!((last - b) * 1000.0 <= 80.0, "teleport at frame {i}: {last} -> {b}");
            last = *b;
        }
        assert!(bars[0] > 0.7, "first frame starts from the old position: {}", bars[0]);
        let landed = bars.iter().position(|b| *b < 0.01).unwrap();
        assert!((15..=22).contains(&landed), "landed at frame {landed}");
        assert!(!p.moving());
        assert_eq!(p.times(), (0, 179));

        // Labels fade from old times.
        let mut p = SeekPace::new(0.25);
        p.sync(63_000, 395_000);
        assert_eq!(p.step(0, 259_000, 0.016, 1000.0, 1.0), 0);
        let ((old_at, old_left), f) = p.fading().unwrap();
        assert_eq!((old_at, old_left), (63, 332));
        assert!(f < 0.05, "{f}");
        assert_eq!(p.times(), (0, 259));
        frames(&mut p, 0.4, 259_000, |t| (t * 1000.0) as i64);
        assert!(p.fading().is_none());
        assert_eq!(p.fade(), 1.0);

        // Sync skips glide.
        let mut p = SeekPace::new(0.25);
        p.sync(150_000, 200_000);
        p.sync(4_000, 180_000);
        assert_eq!(p.bar(), fraction(4_000, 180_000));
        assert!(!p.moving());
        assert!(p.step(4_016, 180_000, 0.016, 1000.0, 1.0) > 0);
        assert!(!p.moving());
    }

    #[test]
    fn seeks_glide() {
        let mut p = SeekPace::new(0.25);
        p.sync(150_000, 200_000);
        frames(&mut p, 0.1, 200_000, |_| 0);
        let mid = p.bar();
        assert!(mid > 0.1 && mid < 0.7, "{mid}");
        let bars = frames(&mut p, 0.5, 200_000, |_| 180_000);
        assert!((bars[0] - mid).abs() * 1000.0 <= 80.0, "{mid} -> {}", bars[0]);
        assert_eq!(p.bar(), 0.9);

        // Paused seek glides then stops.
        let mut p = SeekPace::new(0.25);
        p.sync(50_000, 200_000);
        assert_eq!(p.step(50_000, 200_000, 0.016, 1000.0, 0.0), -1);
        let mut waits = Vec::new();
        for _ in 0..40 {
            waits.push(p.step(100_000, 200_000, 0.016, 1000.0, 0.0));
        }
        assert_eq!(waits[0], 0);
        assert_eq!(*waits.last().unwrap(), -1);
        assert_eq!(p.bar(), 0.5);

        // Small seek does not glide.
        let mut p = SeekPace::new(0.25);
        p.sync(100_000, 200_000);
        // +0.5 s over 1000 px is 2.5 px, under the jump threshold.
        p.step(100_516, 200_000, 0.016, 1000.0, 1.0);
        assert!(!p.moving());
    }

}
