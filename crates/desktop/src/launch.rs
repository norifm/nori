//! Opening the first profile. Slint supplies its animation clock only while the mark is visible.
//! Draw the paper around the opening, so the real page can finish laying itself out underneath.

use crate::LaunchFrame;
use std::fmt::Write;

const SCALE: f32 = 220. / 332.;

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    x * x * (3. - 2. * x)
}

fn ease(t: f32, from: f32, to: f32) -> f32 {
    smooth((t - from) / (to - from))
}

// nori.fm's record, at 33⅓ rpm while the cutout is visible. The hidden arc takes 260 ms.
fn vinyl(ms: f32) -> f32 {
    let at = ms % 1335.;
    if at < 620. {
        at / 5.
    } else if at < 880. {
        124. + (at - 620.) * 145. / 260.
    } else {
        269. + (at - 880.) / 5.
    }
}

fn point((x, y): (f32, f32), dir: f32, radius: f32) -> (f32, f32) {
    let (sin, cos) = dir.to_radians().sin_cos();
    (x + radius * cos, y + radius * sin)
}

fn arc(path: &mut String, center: (f32, f32), scale: f32, start: f32, end: f32, inset: f32) {
    if end <= start { return; }
    let (outer, inner) = (51. * scale, 20. * scale);
    let (ax, ay) = point(center, start, outer);
    let (bx, by) = point(center, end, outer);
    let (cx, cy) = point(center, end - inset, inner);
    let (dx, dy) = point(center, start + inset, inner);
    write!(path, "M{ax} {ay} A{outer} {outer} 0 0 1 {bx} {by} L{cx} {cy} A{inner} {inner} 0 0 0 {dx} {dy}Z").unwrap();
}

pub fn frame(width: f32, height: f32, elapsed: f32, t: f32) -> LaunchFrame {
    let travel = ((t - 0.155) / 0.845).clamp(0., 1.);
    let p = smooth(travel);
    let ramp = if t < 0.155 { t * t / 0.31 } else { t - 0.155 / 2. };
    let spin = 144. * ramp + (108. - 144. * (1. - 0.155 / 2.)) * p;
    let offset = 1. - ease(t, 0.12, 0.52);
    let (x, y) = (width / 2. - 3. * SCALE * offset, height / 2. + 23. * SCALE * offset);
    let far = x.max(width - x).hypot(y.max(height - y));

    // Accelerate from rest, joining the expanding circle at the same radius and speed halfway through.
    let span = ((far + 40.) / (51. * 0.935 * SCALE)).ln();
    let zoom = |p| 0.935_f32.ln() + p * span;
    let log_scale = if t < 0.5 {
        let v = 0.345 / 0.845;
        let mid = zoom(smooth(v));
        let slope = span * 6. * v * (1. - v) / 0.845;
        mid * (2. * t).powf(0.5 * slope / mid)
    } else {
        zoom(p)
    };
    let scale = SCALE * log_scale.exp();
    let radius = 51. * scale;
    let (left, right) = (x - radius, x + radius);
    let paper = format!("M0 0H{width}V{height}H0Z M{left} {y} A{radius} {radius} 0 0 0 {right} {y} A{radius} {radius} 0 0 0 {left} {y}Z");
    let mut record = String::new();
    let center = |dir: f32, lag: f32| point((x, y), dir + spin, far * 0.94 * smooth((travel - lag) / 0.77).powi(2));
    arc(&mut record, center(250., 0.31), scale, 163.37 + spin, 336.63 + spin, 5.26);
    if t <= 0.29 {
        // Keep the cutout turning as its trailing edge catches up. Do not rewind it for the split.
        let phase = (vinyl(elapsed) - spin).rem_euclid(360.);
        let close = ease(t, 0.015, 0.275);
        let mut start = -16.;
        for shift in [phase - 360., phase] {
            for (a, b) in [(32., 41.), (49., 75.)] {
                let lo = shift + a + (b - a) * close;
                let hi = shift + b;
                if hi <= start || lo >= 156. || lo >= hi { continue; }
                arc(&mut record, (x, y), scale, start + spin, lo + spin, 0.);
                start = hi;
            }
        }
        arc(&mut record, (x, y), scale, start + spin, 156. + spin, 0.);
    } else {
        // The same wide sectors lead the reveal no matter when the profile was ready.
        arc(&mut record, center(10.5, 0.2), scale, spin - 16., spin + 37., 0.);
        let mid = point((x, y), spin + 45., far * 0.94 * smooth((travel - 0.04) / 0.77).powi(2) * ease(t, 0.29, 0.48));
        arc(&mut record, mid, scale, spin + 37., spin + 53., 0.);
        arc(&mut record, center(104.5, 0.26), scale, spin + 53., spin + 156. - 2.84 * ease(t, 0.345, 0.5), 0.);
    }
    LaunchFrame {
        paper: paper.into(),
        record: record.into(),
        offset: y - height / 2. - 23. * SCALE,
        shade: 1. - smooth(travel / 0.36),
        letters: 1. - smooth(t / 0.245),
        ink: smooth(elapsed / 110.),
    }
}
