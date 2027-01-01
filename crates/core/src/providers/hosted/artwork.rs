//! Re-encodes artwork as a small JPEG before it leaves the device, stripping its metadata.

use std::io::Cursor;

use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

/// The largest picture read to be made small.
pub(super) const MAX_INPUT: u64 = 12 << 20;
const MAX_SIDE: usize = 6144;
/// Decoded pixels, and what the PNG decoder may allocate on its own.
const MAX_DECODED: usize = 64 << 20;

/// Decoded rows without padding, `channels` bytes a pixel: gray, gray and alpha, RGB or RGBA.
struct Pixels {
    data: Vec<u8>,
    width: usize,
    height: usize,
    channels: usize,
}

impl Pixels {
    /// Checks the size a header states before its pixels are allocated.
    fn new(width: usize, height: usize, channels: usize) -> Option<Pixels> {
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE { return None }
        let len = width.checked_mul(height)?.checked_mul(channels)?;
        (len <= MAX_DECODED).then(|| Pixels { data: vec![0; len], width, height, channels })
    }

    fn decode(bytes: &[u8]) -> Option<Pixels> {
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Pixels::jpeg(bytes)
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Pixels::png(bytes)
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            Pixels::webp(bytes)
        } else {
            None
        }
    }

    fn jpeg(bytes: &[u8]) -> Option<Pixels> {
        let options = DecoderOptions::default().set_strict_mode(false).set_max_width(MAX_SIDE).set_max_height(MAX_SIDE);
        let mut header = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
        header.decode_headers().ok()?;
        let (width, height) = header.dimensions()?;
        // Gray stays one byte a pixel, so a large scan fits.
        let (colors, channels) = match header.input_colorspace()? {
            ColorSpace::Luma => (ColorSpace::Luma, 1),
            _ => (ColorSpace::RGB, 3),
        };
        let mut pixels = Pixels::new(width, height, channels)?;
        // The output colors are fixed once the headers are read.
        zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options.jpeg_set_out_colorspace(colors))
            .decode_into(&mut pixels.data).ok()?;
        Some(pixels)
    }

    fn png(bytes: &[u8]) -> Option<Pixels> {
        let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: MAX_DECODED });
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().ok()?;
        let (width, height) = reader.info().size();
        let mut pixels = Pixels::new(width as usize, height as usize, reader.output_color_type().0.samples())?;
        if reader.output_buffer_size()? != pixels.data.len() { return None }
        reader.next_frame(&mut pixels.data).ok()?;
        Some(pixels)
    }

    fn webp(bytes: &[u8]) -> Option<Pixels> {
        let mut decoder = image_webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
        let (width, height) = decoder.dimensions();
        let mut pixels = Pixels::new(width as usize, height as usize, if decoder.has_alpha() { 4 } else { 3 })?;
        decoder.read_image(&mut pixels.data).ok()?;
        Some(pixels)
    }

    /// RGB with the longer side at most `side`, each pixel the mean of the ones it covers. Never grows.
    /// Alpha is left out: a transparent pixel shows the color stored under it.
    fn shrink(&self, side: usize) -> (Vec<u8>, usize, usize) {
        let ratio = (side as f64 / self.width.max(self.height) as f64).min(1.0);
        let fit = |n: usize| ((n as f64 * ratio).round() as usize).max(1);
        let (width, height) = (fit(self.width), fit(self.height));
        let columns: Vec<_> = (0..width).map(|x| covered(x, self.width, width)).collect();
        let mut out = Vec::with_capacity(width * height * 3);
        for y in 0..height {
            let (top, bottom) = covered(y, self.height, height);
            let rows = &self.data[top * self.width * self.channels..bottom * self.width * self.channels];
            for &(left, right) in &columns {
                out.extend(match self.channels {
                    1 => [mean::<1>(rows, self.width, left, right)[0]; 3],
                    2 => [mean::<2>(rows, self.width, left, right)[0]; 3],
                    3 => mean::<3>(rows, self.width, left, right),
                    _ => {
                        let [r, g, b, _] = mean::<4>(rows, self.width, left, right);
                        [r, g, b]
                    }
                });
            }
        }
        (out, width, height)
    }
}

/// The source pixels output pixel `i` of `out` covers along a side of `len`: at least one, and none twice.
fn covered(i: usize, len: usize, out: usize) -> (usize, usize) {
    ((i * len).div_ceil(out), ((i + 1) * len).div_ceil(out))
}

/// The mean of the `C`-byte pixels from `left` to `right` of every row, each `width` pixels long.
/// A thumbnail's pixel covers at most a few thousand, far from overflowing the sums.
fn mean<const C: usize>(rows: &[u8], width: usize, left: usize, right: usize) -> [u8; C] {
    let mut sums = [0u32; C];
    for row in rows.chunks_exact(width * C) {
        for pixel in row[left * C..right * C].as_chunks::<C>().0 {
            for (sum, &v) in sums.iter_mut().zip(pixel) {
                *sum += u32::from(v);
            }
        }
    }
    let n = (rows.len() / (width * C) * (right - left)) as u32;
    sums.map(|sum| ((sum + n / 2) / n) as u8)
}

/// The picture in `bytes` as a JPEG of the first of `sizes` (its longer side in pixels, and its quality)
/// that takes at most `most` bytes. Input, decoded pixels and output are bounded.
pub(super) fn small_jpeg(bytes: Vec<u8>, sizes: &[(usize, u8)], most: usize) -> Option<Vec<u8>> {
    if bytes.len() as u64 > MAX_INPUT { return None }
    let pixels = Pixels::decode(&bytes)?;
    drop(bytes);
    sizes.iter().find_map(|&(side, quality)| {
        let (rgb, width, height) = pixels.shrink(side);
        let mut out = Vec::new();
        let mut encoder = Encoder::new(&mut out, quality);
        // Full color detail: halved, it blurs the edges of saturated art this small.
        encoder.set_sampling_factor(SamplingFactor::F_1_1);
        // Optimized Huffman tables would split the channels into scans of their own, which zune-jpeg misreads.
        encoder.encode(&rgb, width as u16, height as u16, ColorType::Rgb).ok()?;
        (out.len() <= most).then_some(out)
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use png::{BitDepth, ColorType as Color};

    pub(crate) fn png(width: u32, height: u32, color: Color, depth: BitDepth, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        encoder.set_depth(depth);
        if color == Color::Indexed {
            encoder.set_palette(&[200, 30, 40, 20, 60, 210][..]);
            encoder.set_trns(&[255, 0][..]);
        }
        encoder.write_header().unwrap().write_image_data(data).unwrap();
        out
    }

    fn jpeg(width: u16, height: u16, color: ColorType, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        Encoder::new(&mut out, 90).encode(data, width, height, color).unwrap();
        out
    }

    pub(crate) fn size(jpeg: &[u8]) -> (usize, usize) {
        let pixels = Pixels::jpeg(jpeg).unwrap();
        (pixels.width, pixels.height)
    }

    fn small(bytes: &[u8]) -> Option<Vec<u8>> {
        small_jpeg(bytes.to_vec(), &[(240, 76), (144, 62)], 24 * 1024)
    }

    /// The thumbnail's first pixel, near `want`.
    fn starts(bytes: &[u8], want: [u8; 3]) {
        let pixels = Pixels::jpeg(&small(bytes).unwrap()).unwrap();
        assert!(pixels.data.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 4), "{:?} for {want:?}", &pixels.data[..3]);
    }

    /// A PNG's signature and header with no pixels: only what it states is read.
    fn stated(width: u32, height: u32) -> Vec<u8> {
        png(1, 1, Color::Rgb, BitDepth::Eight, &[0; 3]).into_iter().enumerate()
            .map(|(i, b)| match i { 16..20 => width.to_be_bytes()[i - 16], 20..24 => height.to_be_bytes()[i - 20], _ => b }).collect()
    }

    #[test]
    fn keeps_the_shape_and_never_grows() {
        for ((w, h), want) in [((700, 700), (240, 240)), ((701, 333), (240, 114)), ((301, 900), (80, 240)), ((1, 1), (1, 1)), ((7, 5), (7, 5)), ((2000, 1), (240, 1))] {
            let data = vec![90; w * h * 3];
            assert_eq!(size(&small(&png(w as u32, h as u32, Color::Rgb, BitDepth::Eight, &data)).unwrap()), want, "{w}x{h} PNG");
            assert_eq!(size(&small(&jpeg(w as u16, h as u16, ColorType::Rgb, &data)).unwrap()), want, "{w}x{h} JPEG");
        }
    }

    #[test]
    fn every_kind_of_pixel_keeps_its_color() {
        let png = |color, depth, pixel: &[u8]| png(8, 8, color, depth, &pixel.repeat(64));
        starts(&png(Color::Grayscale, BitDepth::Eight, &[90]), [90; 3]);
        starts(&png(Color::GrayscaleAlpha, BitDepth::Eight, &[90, 0]), [90; 3]);
        starts(&png(Color::Rgb, BitDepth::Sixteen, &[200, 9, 30, 9, 40, 9]), [200, 30, 40]);
        // What is under transparent pixels shows, as their alpha is left out.
        starts(&png(Color::Rgba, BitDepth::Eight, &[200, 30, 40, 0]), [200, 30, 40]);
        starts(&tests::png(8, 8, Color::Indexed, BitDepth::One, &[0xFF; 8]), [20, 60, 210]);
        starts(&jpeg(8, 8, ColorType::Luma, &[90; 64]), [90; 3]);
        for (color, pixel) in [(image_webp::ColorType::Rgb8, &[200, 30, 40][..]), (image_webp::ColorType::Rgba8, &[200, 30, 40, 9])] {
            let mut webp = Vec::new();
            image_webp::WebPEncoder::new(&mut webp).encode(&pixel.repeat(64), 8, 8, color).unwrap();
            starts(&webp, [200, 30, 40]);
        }
    }

    #[test]
    fn a_detailed_picture_takes_the_smaller_size() {
        let noise: Vec<u8> = (0..300 * 300 * 3_u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        let bytes = png(300, 300, Color::Rgb, BitDepth::Eight, &noise);
        let first = small_jpeg(bytes.clone(), &[(240, 76)], usize::MAX).unwrap().len();
        let second = small_jpeg(bytes.clone(), &[(144, 62)], usize::MAX).unwrap().len();
        assert!(second < first);
        let sizes = [(240, 76), (144, 62)];
        assert_eq!(size(&small_jpeg(bytes.clone(), &sizes, first).unwrap()), (240, 240));
        assert_eq!(size(&small_jpeg(bytes.clone(), &sizes, first - 1).unwrap()), (144, 144));
        assert!(small_jpeg(bytes, &sizes, second - 1).is_none());
    }

    #[test]
    fn a_stated_size_is_checked_before_its_pixels_are_allocated() {
        assert!(Pixels::new(6144, 3640, 3).is_some(), "past 4096 x 4096");
        assert!(Pixels::new(6144, 3641, 3).is_none(), "past 64 MiB");
        assert!(Pixels::new(6144, 6144, 1).is_some(), "a gray scan");
        for (w, h) in [(0, 1), (1, 0), (6145, 1), (1, 6145), (usize::MAX, 2)] {
            assert!(Pixels::new(w, h, 1).is_none(), "{w}x{h}");
        }
        assert!(small(&stated(6145, 1)).is_none());
        assert!(small(&stated(u32::MAX, u32::MAX)).is_none());
        assert!(small(&vec![0; MAX_INPUT as usize + 1]).is_none());
    }

    #[test]
    fn damaged_pictures_are_refused_without_a_panic() {
        let data: Vec<u8> = (0..64 * 48 * 3).map(|i| (i * 7) as u8).collect();
        let mut webp = Vec::new();
        image_webp::WebPEncoder::new(&mut webp).encode(&data, 64, 48, image_webp::ColorType::Rgb8).unwrap();
        for good in [png(64, 48, Color::Rgb, BitDepth::Eight, &data), jpeg(64, 48, ColorType::Rgb, &data), webp] {
            assert!(small(&good).is_some());
            for cut in [0, 3, 12, 20, 40] {
                assert!(small(&good[..cut]).is_none(), "cut at {cut}");
            }
            for at in (0..good.len()).step_by(5) {
                let mut bad = good.clone();
                bad[at] ^= 0xFF;
                small(&bad);
                small(&good[..at]);
            }
        }
        assert!(small(b"GIF89a\x01\0\x01\0").is_none());
    }
}
