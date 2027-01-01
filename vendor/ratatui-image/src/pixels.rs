//! The RGBA8 picture the protocols encode, with the operations they need.
//!
//! The scaling and padding are ported from the `image` crate 0.25.10 (`imageops::resize` with its triangle
//! filter, `imageops::overlay`) and give the same bytes. Copyright the image-rs developers, MIT or Apache-2.0.

/// An RGBA8 picture with straight alpha, at least one pixel in size.
pub struct Pixels {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Pixels {
    /// `None` if the picture is empty or `rgba` does not hold exactly `width` x `height` pixels.
    pub fn from_raw(width: u32, height: u32, rgba: Vec<u8>) -> Option<Pixels> {
        let len = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        (len > 0 && rgba.len() == len).then_some(Pixels { width, height, rgba })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn as_raw(&self) -> &[u8] {
        &self.rgba
    }

    /// The largest size with this picture's proportions inside `width` x `height`.
    pub(crate) fn fit(&self, width: u32, height: u32) -> (u32, u32) {
        let (w, h) = (f64::from(self.width), f64::from(self.height));
        let ratio = f64::min(f64::from(width) / w, f64::from(height) / h);
        let side = |v: f64| ((v * ratio).round() as u32).max(1);
        (side(w), side(h))
    }

    /// Scaled to fit `width` x `height`, at the top left of a transparent picture of exactly that size.
    pub(crate) fn contained(&self, width: u32, height: u32) -> Pixels {
        let (w, h) = self.fit(width, height);
        let scaled = self.scaled(w, h);
        if (w, h) == (width, height) {
            return scaled;
        }
        let row = width as usize * 4;
        let mut rgba = vec![0; row * height as usize];
        for (to, from) in rgba.chunks_exact_mut(row).zip(scaled.rgba.chunks_exact(w as usize * 4)) {
            for (to, from) in to.as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<4>().0) {
                *to = over_transparent(*from);
            }
        }
        Pixels { width, height, rgba }
    }

    /// Scaled to exactly `width` x `height` with a triangle filter.
    pub(crate) fn scaled(&self, width: u32, height: u32) -> Pixels {
        if (width, height) == (self.width, self.height) {
            return Pixels { width, height, rgba: self.rgba.clone() };
        }
        let source_row = self.width as usize * 4;
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        let columns: Vec<_> = (0..width).map(|x| Weights::of(x, self.width, width)).collect();
        let mut row = vec![0f32; source_row];
        for y in 0..height {
            // One output row at the source's width, then its columns.
            row.fill(0.0);
            let rows = Weights::of(y, self.height, height);
            for (from, w) in self.rgba[rows.first * source_row..].chunks_exact(source_row).zip(&rows.weights) {
                for (sum, v) in row.iter_mut().zip(from) {
                    *sum += f32::from(*v) * w;
                }
            }
            for column in &columns {
                let mut sums = [0f32; 4];
                for (from, w) in row.as_chunks::<4>().0[column.first..].iter().zip(&column.weights) {
                    for (sum, v) in sums.iter_mut().zip(from) {
                        *sum += v * w;
                    }
                }
                rgba.extend(sums.map(|v| v.clamp(0.0, 255.0).round() as u8));
            }
        }
        Pixels { width, height, rgba }
    }
}

/// The source pixels one output pixel is made of, along one axis.
struct Weights {
    first: usize,
    weights: Vec<f32>,
}

impl Weights {
    fn of(at: u32, source: u32, target: u32) -> Weights {
        let ratio = source as f32 / target as f32;
        // Enlarging, the filter spans one source pixel; shrinking, one output pixel.
        let support = ratio.max(1.0);
        let center = (at as f32 + 0.5) * ratio;
        let first = ((center - support).floor() as i64).clamp(0, i64::from(source) - 1);
        let end = ((center + support).ceil() as i64).clamp(first + 1, i64::from(source));
        // A pixel's own center is its index.
        let center = center - 0.5;
        let mut weights: Vec<f32> = (first..end)
            .map(|i| {
                let x = ((i as f32 - center) / support).abs();
                if x < 1.0 { 1.0 - x } else { 0.0 }
            })
            .collect();
        let sum: f32 = weights.iter().fold(0.0, |sum, w| sum + w);
        weights.iter_mut().for_each(|w| *w /= sum);
        Weights { first: first as usize, weights }
    }
}

/// `image`'s source-over blend of `p` on transparent black, with its rounding.
fn over_transparent(p: [u8; 4]) -> [u8; 4] {
    match p[3] {
        0 => [0; 4],
        255 => p,
        a => {
            let alpha = f32::from(a) / 255.0;
            let color = |c: u8| (255.0 * (f32::from(c) / 255.0 * alpha / alpha)) as u8;
            [color(p[0]), color(p[1]), color(p[2]), (255.0 * alpha) as u8]
        }
    }
}
