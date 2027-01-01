//! Port of AndroidX Palette 1.0.0 (Apache-2.0, The Android Open Source Project). The
//! accent was tuned against its swatches, so its quirks are kept: unfiltered 112 px downscale, 5-bit
//! colours, and Java `PriorityQueue` array order deciding ties.

use crate::color::{blue, color_to_hsl, green, red, rgb, round};

const RESIZE_AREA: usize = 112 * 112;
const WORD: u32 = 5;
const WORD_MASK: i32 = (1 << WORD) - 1;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Swatch {
    pub rgb: u32,
    pub population: i32,
}

/// Swatches picked by Palette's default targets, in pick order.
#[derive(Debug, Clone, Default)]
pub struct Palette {
    pub dominant: Option<Swatch>,
    pub light_vibrant: Option<Swatch>,
    pub vibrant: Option<Swatch>,
    pub dark_vibrant: Option<Swatch>,
    pub light_muted: Option<Swatch>,
    pub muted: Option<Swatch>,
    pub dark_muted: Option<Swatch>,
    /// Pixels the populations are counted in (after the downscale).
    pub area: i32,
}

/// `Palette.from(bitmap).maximumColorCount(max_colors).generate()` over `w` x `h` ARGB pixels.
pub fn generate(pixels: &[u32], w: usize, h: usize, max_colors: usize) -> Palette {
    let (swatches, area) = quantize(pixels, w, h, max_colors);
    score(swatches, area)
}

/// `Palette.Builder.scaleBitmapDown`: above 112² pixels, nearest-neighbour downscale to that area, as
/// `Bitmap.createScaledBitmap(..., filter = false)` samples (centre rounded down; verified on device).
/// Feed each sample to the histogram directly and return the number of pixels sampled.
fn sample(pixels: &[u32], w: usize, h: usize, mut take: impl FnMut(u32)) -> i32 {
    let area = w * h;
    if area <= RESIZE_AREA {
        pixels.iter().copied().for_each(take);
        return pixels.len() as i32;
    }
    let ratio = (RESIZE_AREA as f64 / area as f64).sqrt();
    let (dw, dh) = ((w as f64 * ratio).ceil() as usize, (h as f64 * ratio).ceil() as usize);
    let at = |d: usize, dst: usize, src: usize| (((2 * d + 1) * src).saturating_sub(1) / (2 * dst)).min(src - 1);
    for y in 0..dh {
        let sy = at(y, dh, h);
        for x in 0..dw {
            take(pixels[sy * w + at(x, dw, w)]);
        }
    }
    (dw * dh) as i32
}

fn quantized_red(c: i32) -> i32 {
    (c >> (WORD + WORD)) & WORD_MASK
}
fn quantized_green(c: i32) -> i32 {
    (c >> WORD) & WORD_MASK
}
fn quantized_blue(c: i32) -> i32 {
    c & WORD_MASK
}

fn quantize_from_rgb888(c: u32) -> i32 {
    let narrow = |channel: i32| channel >> (8 - WORD);
    (narrow(red(c)) << (2 * WORD)) | (narrow(green(c)) << WORD) | narrow(blue(c))
}

fn approximate_to_rgb888(r: i32, g: i32, b: i32) -> u32 {
    rgb(r << (8 - WORD), g << (8 - WORD), b << (8 - WORD))
}

fn approximate(c: i32) -> u32 {
    approximate_to_rgb888(quantized_red(c), quantized_green(c), quantized_blue(c))
}

/// Palette's default filter: rejects near white, near black and the skin-tone "red I line".
fn allowed(hsl: [f32; 3]) -> bool {
    let white = hsl[2] >= 0.95;
    let black = hsl[2] <= 0.05;
    let red_i_line = hsl[0] >= 10.0 && hsl[0] <= 37.0 && hsl[1] <= 0.82;
    !white && !black && !red_i_line
}

#[derive(Clone, Copy)]
enum Channel {
    Red,
    Green,
    Blue,
}

/// A range of quantized colors. Only the volume and longest channel survive fitting.
#[derive(Clone, Copy)]
struct Vbox {
    lower: usize,
    upper: usize,
    population: i32,
    volume: i32,
    longest: Channel,
}

struct Quantizer {
    colors: Vec<i32>,
    hist: Vec<i32>,
}

impl Quantizer {
    fn fit(&self, lower: usize, upper: usize) -> Vbox {
        let (mut min, mut max) = ([WORD_MASK; 3], [0; 3]);
        let mut population = 0;
        for &c in &self.colors[lower..=upper] {
            population += self.hist[c as usize];
            for (i, v) in [quantized_red(c), quantized_green(c), quantized_blue(c)].into_iter().enumerate() {
                min[i] = min[i].min(v);
                max[i] = max[i].max(v);
            }
        }
        let [r, g, b] = std::array::from_fn(|i| max[i] - min[i]);
        let volume = (r + 1) * (g + 1) * (b + 1);
        let longest = if r >= g && r >= b { Channel::Red } else if g >= b { Channel::Green } else { Channel::Blue };
        Vbox { lower, upper, population, volume, longest }
    }

    fn split(&mut self, v: Vbox) -> (Vbox, Vbox) {
        // Sort by the longest channel by swapping it into the top bits and back.
        let swap = |colors: &mut [i32]| {
            for c in colors {
                *c = match v.longest {
                    Channel::Red => return,
                    Channel::Green => (quantized_green(*c) << (2 * WORD)) | (quantized_red(*c) << WORD) | quantized_blue(*c),
                    Channel::Blue => (quantized_blue(*c) << (2 * WORD)) | (quantized_green(*c) << WORD) | quantized_red(*c),
                };
            }
        };
        let colors = &mut self.colors[v.lower..=v.upper];
        swap(colors);
        colors.sort_unstable();
        swap(colors);
        // Keep at least one color on each side of the population median.
        let mut count = 0;
        let mut at = v.lower;
        while at < v.upper - 1 {
            count += self.hist[self.colors[at] as usize];
            if count >= v.population / 2 {
                break;
            }
            at += 1;
        }
        (self.fit(v.lower, at), self.fit(at + 1, v.upper))
    }

    fn average(&self, v: Vbox) -> Swatch {
        let (mut rs, mut gs, mut bs) = (0, 0, 0);
        for &c in &self.colors[v.lower..=v.upper] {
            let p = self.hist[c as usize];
            rs += p * quantized_red(c);
            gs += p * quantized_green(c);
            bs += p * quantized_blue(c);
        }
        let mean = |s: i32| round(s as f32 / v.population as f32);
        Swatch { rgb: approximate_to_rgb888(mean(rs), mean(gs), mean(bs)), population: v.population }
    }
}

/// Java PriorityQueue's sifts. Equal volumes stay put and the left child wins ties,
/// since the final array order decides which swatch wins a tie.
fn offer(heap: &mut Vec<Vbox>, item: Vbox) {
    let mut at = heap.len();
    heap.push(item);
    while at > 0 {
        let parent = (at - 1) / 2;
        if item.volume <= heap[parent].volume {
            break;
        }
        heap[at] = heap[parent];
        at = parent;
    }
    heap[at] = item;
}

fn poll(heap: &mut Vec<Vbox>) -> Vbox {
    let root = heap.swap_remove(0);
    let mut at = 0;
    while at < heap.len() / 2 {
        let left = at * 2 + 1;
        let right = left + 1;
        let child = if right < heap.len() && heap[right].volume > heap[left].volume { right } else { left };
        if heap[at].volume >= heap[child].volume {
            break;
        }
        heap.swap(at, child);
        at = child;
    }
    root
}

/// Occupied histogram buckets, in ascending order.
pub(crate) fn occupied(bits: &[u64]) -> impl Iterator<Item = usize> + '_ {
    bits.iter().copied().enumerate().flat_map(|(word, mut mask)| {
        std::iter::from_fn(move || {
            if mask == 0 {
                return None;
            }
            let i = word * 64 + mask.trailing_zeros() as usize;
            mask &= mask - 1;
            Some(i)
        })
    })
}

/// `ColorCutQuantizer`.
fn quantize(pixels: &[u32], w: usize, h: usize, max_colors: usize) -> (Vec<Swatch>, i32) {
    let mut hist = vec![0i32; 1 << (WORD * 3)];
    // 512 u64s cover all 32,768 5-bit buckets, letting us iterate only occupied buckets in ascending order.
    let mut present = [0u64; (1 << (WORD * 3)) / 64];
    let area = sample(pixels, w, h, |p| {
        let q = quantize_from_rgb888(p) as usize;
        hist[q] += 1;
        present[q >> 6] |= 1u64 << (q & 63);
    });
    let mut colors = Vec::new();
    for c in occupied(&present) {
        if allowed(color_to_hsl(approximate(c as i32))) {
            colors.push(c as i32);
        }
    }
    if colors.len() <= max_colors {
        return (colors.iter().map(|&c| Swatch { rgb: approximate(c), population: hist[c as usize] }).collect(), area);
    }
    let mut q = Quantizer { colors, hist };
    let mut heap = Vec::with_capacity(max_colors.max(1));
    heap.push(q.fit(0, q.colors.len() - 1));
    while heap.len() < max_colors {
        let largest = poll(&mut heap);
        if largest.lower == largest.upper {
            break;
        }
        let (left, right) = q.split(largest);
        offer(&mut heap, right);
        offer(&mut heap, left);
    }
    let swatches = heap.into_iter().map(|b| q.average(b)).filter(|s| allowed(color_to_hsl(s.rgb))).collect();
    (swatches, area)
}

const LIGHT: [f32; 3] = [0.55, 0.74, 1.0];
const NORMAL: [f32; 3] = [0.3, 0.5, 0.7];
const DARK: [f32; 3] = [0.0, 0.26, 0.45];
const VIBRANT: [f32; 3] = [0.35, 1.0, 1.0];
const MUTED: [f32; 3] = [0.0, 0.3, 0.4];

/// Scores each target in Palette's order; a picked swatch is excluded from later targets.
fn score(swatches: Vec<Swatch>, area: i32) -> Palette {
    let dominant = swatches.iter().rev().max_by_key(|s| s.population).copied();
    let max_population = dominant.map_or(1, |d| d.population);
    let mut used = Vec::new();
    let mut pick = |light: [f32; 3], sat: [f32; 3]| {
        let mut best: Option<(Swatch, f32)> = None;
        for s in &swatches {
            let [_, saturation, lightness] = color_to_hsl(s.rgb);
            if !(sat[0]..=sat[2]).contains(&saturation) || !(light[0]..=light[2]).contains(&lightness) || used.contains(&s.rgb) {
                continue;
            }
            // All six Android targets use the same normalized weights.
            let score = 0.24 * (1.0 - (saturation - sat[1]).abs())
                + 0.52 * (1.0 - (lightness - light[1]).abs())
                + 0.24 * (s.population as f32 / max_population as f32);
            if best.is_none_or(|(_, b)| score > b) {
                best = Some((*s, score));
            }
        }
        let chosen = best.map(|(s, _)| s);
        if let Some(s) = chosen {
            used.push(s.rgb);
        }
        chosen
    };
    Palette {
        dominant,
        light_vibrant: pick(LIGHT, VIBRANT),
        vibrant: pick(NORMAL, VIBRANT),
        dark_vibrant: pick(DARK, VIBRANT),
        light_muted: pick(LIGHT, MUTED),
        muted: pick(NORMAL, MUTED),
        dark_muted: pick(DARK, MUTED),
        area,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks() {
        // Red outnumbers either blue, but the two blues share one 5-bit swatch.
        let mut px = vec![0xFF21_43C5u32; 100 * 100];
        px[..4000].fill(0xFFE0_3030);
        px[4000..7000].fill(0xFF27_47C7);
        let p = generate(&px, 100, 100, 16);
        let blue = Some(Swatch { rgb: 0xFF20_40C0, population: 6000 });
        assert_eq!(p.dominant, blue);
        assert_eq!(p.vibrant, blue);

        // Ignores near white and black.
        let mut px = vec![0xFFFF_FFFFu32; 50 * 50];
        px[..1250].fill(0xFF00_0000);
        let p = generate(&px, 50, 50, 16);
        assert!(p.dominant.is_none() && p.vibrant.is_none());

        // Quantizes to at most max colors.
        let px: Vec<u32> = (0..160 * 160).map(|i| rgb(i * 7 % 256, i * 13 % 256, i * 29 % 256)).collect();
        let (swatches, _) = quantize(&px, 160, 160, 16);
        assert!((2..=16).contains(&swatches.len()), "{} swatches", swatches.len());
        let p = generate(&px, 160, 160, 16);
        assert!(p.dominant.is_some() && p.vibrant.is_some(), "{p:?}");
    }

    #[test]
    fn downscale_samples_like_android() {
        // Source columns Android's createScaledBitmap(filter = false) picked for 320 -> 112, measured on
        // device.
        let xs: Vec<u32> = (0..320).map(|x: i32| rgb(0, x / 256, x % 256)).collect();
        let row: Vec<u32> = (0..320 * 320).map(|i| xs[i % 320]).collect();
        let mut small = Vec::new();
        assert_eq!(sample(&row, 320, 320, |p| small.push(p)), 112 * 112);
        let got: Vec<u32> = small[..112].iter().map(|&p| (p & 0xFF) + ((p >> 8) & 0xFF) * 256).collect();
        assert_eq!(&got[..12], &[1, 4, 7, 9, 12, 15, 18, 21, 24, 27, 29, 32]);
        assert_eq!(&got[108..], &[309, 312, 315, 318]);
    }

}
