//! Bit-exact ports of AndroidX `ColorUtils` and Compose's `Color.luminance`, which the tuned thresholds
//! depend on.

pub fn alpha(c: u32) -> i32 {
    (c >> 24) as i32
}
pub fn red(c: u32) -> i32 {
    ((c >> 16) & 0xFF) as i32
}
pub fn green(c: u32) -> i32 {
    ((c >> 8) & 0xFF) as i32
}
pub fn blue(c: u32) -> i32 {
    (c & 0xFF) as i32
}

pub fn argb(a: i32, r: i32, g: i32, b: i32) -> u32 {
    ((a as u32 & 0xFF) << 24) | ((r as u32 & 0xFF) << 16) | ((g as u32 & 0xFF) << 8) | (b as u32 & 0xFF)
}

pub fn rgb(r: i32, g: i32, b: i32) -> u32 {
    argb(0xFF, r, g, b)
}

pub const WHITE: u32 = 0xFFFF_FFFF;
pub const BLACK: u32 = 0xFF00_0000;

/// Java's `Math.round(float)`: half up, computed exactly.
pub fn round(x: f32) -> i32 {
    (x as f64 + 0.5).floor() as i32
}

/// `ColorUtils.RGBToHSL`: hue in degrees, saturation and lightness 0..1.
pub(crate) fn rgb_to_hsl(r: i32, g: i32, b: i32) -> [f32; 3] {
    hsl_of([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0])
}

/// [`rgb_to_hsl`] of channels 0..1.
pub(crate) fn hsl_of([rf, gf, bf]: [f32; 3]) -> [f32; 3] {
    let max = rf.max(gf.max(bf));
    let min = rf.min(gf.min(bf));
    let delta = max - min;
    let l = (max + min) / 2.0;
    let (mut h, s);
    if max == min {
        h = 0.0;
        s = 0.0;
    } else {
        h = if max == rf {
            ((gf - bf) / delta) % 6.0
        } else if max == gf {
            ((bf - rf) / delta) + 2.0
        } else {
            ((rf - gf) / delta) + 4.0
        };
        s = delta / (1.0 - (2.0 * l - 1.0).abs());
    }
    h = (h * 60.0) % 360.0;
    if h < 0.0 {
        h += 360.0;
    }
    [h.clamp(0.0, 360.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0)]
}

pub fn color_to_hsl(c: u32) -> [f32; 3] {
    rgb_to_hsl(red(c), green(c), blue(c))
}

/// `ColorUtils.HSLToColor`.
pub(crate) fn hsl_to_color(hsl: [f32; 3]) -> u32 {
    let q = |v: f32| round(255.0 * v).clamp(0, 255);
    let [r, g, b] = rgb_of(hsl);
    rgb(q(r), q(g), q(b))
}

/// [`hsl_to_color`] unrounded, channels 0..1.
pub(crate) fn rgb_of(hsl: [f32; 3]) -> [f32; 3] {
    let [h, s, l] = hsl;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let m = l - 0.5 * c;
    let x = c * (1.0 - ((h / 60.0 % 2.0) - 1.0).abs());
    match (h as i32) / 60 {
        0 => [c + m, x + m, m],
        1 => [x + m, c + m, m],
        2 => [m, c + m, x + m],
        3 => [m, x + m, c + m],
        4 => [x + m, m, c + m],
        5 | 6 => [c + m, m, x + m],
        _ => [0.0; 3],
    }
}

use std::sync::LazyLock;

static LUM_LUT: LazyLock<[f64; 256]> = LazyLock::new(|| {
    std::array::from_fn(|v| {
        let s = v as f64 / 255.0;
        if s < 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    })
});

static COMPOSE_LUM_LUT: LazyLock<[f64; 256]> = LazyLock::new(|| {
    let (a, b, cc, d, g) = (1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045, 2.4);
    std::array::from_fn(|v| {
        let x = (v as f32 / 255.0) as f64;
        if x >= d { (a * x + b).powf(g) } else { cc * x }
    })
});

static OKLAB_LINEAR: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|v| crate::compose::eotf(v as f32 / 255.0))
});

/// `ColorUtils.calculateLuminance`: relative luminance 0..1.
#[inline]
pub(crate) fn calculate_luminance(c: u32) -> f64 {
    let lut = &*LUM_LUT;
    let y = 100.0 * (lut[red(c) as usize] * 0.2126 + lut[green(c) as usize] * 0.7152 + lut[blue(c) as usize] * 0.0722);
    y / 100.0
}

fn composite_alpha(fg: i32, bg: i32) -> i32 {
    0xFF - (((0xFF - bg) * (0xFF - fg)) / 0xFF)
}

fn composite_component(fg_c: i32, fg_a: i32, bg_c: i32, bg_a: i32, a: i32) -> i32 {
    if a == 0 {
        return 0;
    }
    ((0xFF * fg_c * fg_a) + (bg_c * bg_a * (0xFF - fg_a))) / (a * 0xFF)
}

/// `ColorUtils.compositeColors`: `fg` over `bg`.
pub(crate) fn composite_colors(fg: u32, bg: u32) -> u32 {
    let (bga, fga) = (alpha(bg), alpha(fg));
    let a = composite_alpha(fga, bga);
    argb(
        a,
        composite_component(red(fg), fga, red(bg), bga, a),
        composite_component(green(fg), fga, green(bg), bga, a),
        composite_component(blue(fg), fga, blue(bg), bga, a),
    )
}

/// `ColorUtils.calculateContrast`: the WCAG contrast ratio, 1..21. `bg` must be opaque.
#[inline]
pub(crate) fn calculate_contrast(fg: u32, bg: u32) -> f64 {
    let fg = if alpha(fg) < 255 { composite_colors(fg, bg) } else { fg };
    let l1 = calculate_luminance(fg) + 0.05;
    let l2 = calculate_luminance(bg) + 0.05;
    l1.max(l2) / l1.min(l2)
}

/// [`calculate_contrast`] when `fg` is opaque with precomputed `fg_l1 = calculate_luminance(fg) + 0.05`.
#[inline]
pub(crate) fn calculate_contrast_with_l1(fg_l1: f64, bg: u32) -> f64 {
    let l2 = calculate_luminance(bg) + 0.05;
    fg_l1.max(l2) / fg_l1.min(l2)
}

/// `ColorUtils.blendARGB`: `ratio` 0 is `a`, 1 is `b`.
pub(crate) fn blend_argb(a: u32, b: u32, ratio: f32) -> u32 {
    let inv = 1.0 - ratio;
    let al = alpha(a) as f32 * inv + alpha(b) as f32 * ratio;
    let r = red(a) as f32 * inv + red(b) as f32 * ratio;
    let g = green(a) as f32 * inv + green(b) as f32 * ratio;
    let bl = blue(a) as f32 * inv + blue(b) as f32 * ratio;
    argb(al as i32, r as i32, g as i32, bl as i32)
}

/// Compose's `Color.luminance()`: like [`calculate_luminance`] but with Compose's float rounding.
#[inline]
pub fn luminance(c: u32) -> f32 {
    let lut = &*COMPOSE_LUM_LUT;
    ((0.2126 * lut[red(c) as usize]) + (0.7152 * lut[green(c) as usize]) + (0.0722 * lut[blue(c) as usize])).clamp(0.0, 1.0) as f32
}

/// Oklab lightness (0..1) and chroma (0 to about 0.32) of 8-bit colours. Unlike HSL saturation, chroma
/// stays small for a pale tint or a dark shade (E0E2F4 is 50 % saturated but 0.024 chroma).
pub(crate) struct Oklab {
    /// Linear light of each 8-bit sRGB level.
    linear: &'static [f32; 256],
}

impl Oklab {
    #[inline]
    pub(crate) fn new() -> Self {
        Oklab { linear: &OKLAB_LINEAR }
    }

    pub(crate) fn lightness_chroma(&self, c: u32) -> (f32, f32) {
        let [l, a, b] = self.lab(c);
        (l, (a * a + b * b).sqrt())
    }

    pub(crate) fn lab(&self, c: u32) -> [f32; 3] {
        let lin = |v: i32| self.linear[v as usize];
        let (l, a, b) = crate::compose::linear_to_oklab(lin(red(c)), lin(green(c)), lin(blue(c)), f32::cbrt);
        [l, a, b]
    }

    /// [`Oklab::lightness_chroma`] of channels 0..1.
    pub(crate) fn lightness_chroma_of(&self, [r, g, b]: [f32; 3]) -> (f32, f32) {
        let lin = crate::compose::eotf;
        let (l, a, b) = crate::compose::linear_to_oklab(lin(r), lin(g), lin(b), f32::cbrt);
        (l, (a * a + b * b).sqrt())
    }
}

/// Compose's opaque `Color(red, green, blue)`.
pub(crate) fn from_floats(r: f32, g: f32, b: f32) -> u32 {
    crate::compose::from_floats_a(r, g, b, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_math() {
        for (c, hue, light) in [(0xFFFF_0000, 0.0, 0.2126), (0xFF00_FF00, 120.0, 0.7152), (0xFF00_00FF, 240.0, 0.0722)] {
            assert_eq!(color_to_hsl(c), [hue, 1.0, 0.5]);
            assert!((luminance(c) - light).abs() < 1e-6);
        }
        for &c in &[0xFF12_3456u32, 0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, 0xFFFF_FFFF, 0xFF00_0000, 0xFFC0_B090, 0xFF7F_7F80] {
            assert_eq!(hsl_to_color(color_to_hsl(c)), c, "{c:08x}");
        }

        // Contrast and luminance extremes.
        assert!((calculate_contrast(WHITE, BLACK) - 21.0).abs() < 1e-9);
        assert!((calculate_contrast(0xFF77_7777, 0xFF77_7777) - 1.0).abs() < 1e-9);
        assert!((luminance(WHITE) - 1.0).abs() < 1e-6 && luminance(BLACK) == 0.0);

        // Round matches java.
        assert_eq!((round(0.5), round(1.5), round(-0.5), round(2.4999998)), (1, 2, 0, 2));
    }

}
