//! The picture a user picked for a profile's circle, as it travels with the profile: the PNG each device
//! keeps under the same name (nori-settings' `pictures`), a large one at half its size.

use serde::{Deserialize, Serialize};

use crate::keys::{b64, unb64};

/// The largest PNG sent and taken. The kept copy holds every profile's.
const MOST_BYTES: usize = 64 * 1024;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Picture {
    pub name: String,
    /// The PNG, base64; empty in what only says the sender holds it ([`Picture::held`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    png: String,
}

impl Picture {
    /// Picture `name`, whose file is `png`; None for one that can't be read or is still too large at half
    /// its size.
    pub(crate) fn new(name: &str, png: &[u8]) -> Option<Picture> {
        let smaller = if png.len() > MOST_BYTES { Some(halved(png)?) } else { None };
        let png = smaller.as_deref().unwrap_or(png);
        (png.len() <= MOST_BYTES && png.starts_with(PNG)).then(|| Picture { name: name.into(), png: b64(png) })
    }

    /// Says that this device holds the picture, without its bytes: a device that lacks it asks.
    pub(crate) fn held(&self) -> Picture {
        Picture { name: self.name.clone(), png: String::new() }
    }

    /// Whether its bytes came along.
    pub(crate) fn came(&self) -> bool {
        !self.png.is_empty()
    }

    /// How much of a message it takes.
    pub(crate) fn bytes(&self) -> usize {
        self.png.len()
    }

    /// Its PNG, unless it is no picture this nori would send.
    pub(crate) fn png(&self) -> Option<Vec<u8>> {
        (self.png.len() <= MOST_BYTES * 2).then(|| unb64(&self.png)).flatten().filter(|p| p.len() <= MOST_BYTES && p.starts_with(PNG))
    }
}

/// `png`, 8-bit RGBA as nori-covers keeps a picked picture, at half its size.
fn halved(png: &[u8]) -> Option<Vec<u8>> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().ok()?;
    let (color, depth) = reader.output_color_type();
    let (width, height) = (reader.info().width as usize, reader.info().height as usize);
    if (color, depth) != (png::ColorType::Rgba, png::BitDepth::Eight) || width > 1024 || height > 1024 {
        return None;
    }
    let mut px = vec![0; reader.output_buffer_size()?];
    reader.next_frame(&mut px).ok()?;
    let (w, h) = (width / 2, height / 2);
    let mut half = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let at = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(dx, dy)| &px[((y * 2 + dy) * width + x * 2 + dx) * 4..][..4]);
            // Weighed by alpha: a clear pixel has no color to give.
            let alpha: u32 = at.iter().map(|p| u32::from(p[3])).sum();
            half.extend((0..3).map(|c| (at.iter().map(|p| u32::from(p[c]) * u32::from(p[3])).sum::<u32>() / alpha.max(1)) as u8));
            half.push((alpha / 4) as u8);
        }
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_filter(png::Filter::Adaptive);
    encoder.write_header().and_then(|mut w| w.write_image_data(&half)).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(side: u32, mut px: impl FnMut(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, side, side);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let data: Vec<u8> = (0..side * side).flat_map(|i| px(i % side, i / side)).collect();
        encoder.write_header().unwrap().write_image_data(&data).unwrap();
        out
    }

    #[test]
    fn a_small_picture_goes_as_it_is_and_a_large_one_at_half_its_size() {
        let small = png(256, |x, _| [x as u8, 0, 0, 255]);
        assert_eq!(Picture::new("a.png", &small).unwrap().png(), Some(small));
        // As uneven as a photo: 256 px of it are over the limit.
        let mut seed = 7u32;
        let photo = png(256, |x, y| {
            // The first block has one opaque blue pixel and three transparent red ones.
            if x < 2 && y < 2 {
                return if x == 0 && y == 0 { [0, 0, 255, 255] } else { [255, 0, 0, 0] };
            }
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            [(x + (seed >> 16) % 24) as u8, (y + (seed >> 20) % 24) as u8, 90, 255]
        });
        assert!(photo.len() > MOST_BYTES);
        let sent = Picture::new("a.png", &photo).unwrap().png().unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(sent)).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (128, 128));
        assert_eq!(pixels[..4], [0, 0, 255, 63], "transparent red does not tint the blue");
    }

    #[test]
    fn what_is_no_picture_is_neither_sent_nor_taken() {
        assert_eq!(Picture::new("a.png", b"text"), None);
        assert_eq!(Picture::new("a.png", &[0; MOST_BYTES + 1]), None);
        assert_eq!(Picture { name: "a.png".into(), png: b64(b"text") }.png(), None);
        assert_eq!(Picture { name: "a.png".into(), png: b64(&[PNG, &[0; MOST_BYTES][..]].concat()) }.png(), None);
    }
}
