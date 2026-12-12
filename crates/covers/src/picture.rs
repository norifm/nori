//! A picture the user picked for a profile's circle: decoded, center-cropped square, scaled to
//! [`SIDE`] px and kept as a PNG under the data directory (nori-core's `pictures`).

use std::fmt;
use std::io::Read;
use std::path::Path;

use nori_core::pictures::{keep_picture_file, picture_name};

use crate::decode::{Decoder, Error as DecodeError};
use crate::scale::Alpha;

/// The largest file taken, in bytes.
pub const MOST_BYTES: usize = 20 << 20;
/// The side of a kept picture, px.
pub const SIDE: usize = 256;

/// Why a picked picture wasn't taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error))]
pub enum PictureError {
    /// Its file is over [`MOST_BYTES`], or the picture has too many pixels to decode.
    TooLarge,
    /// It is no JPEG, PNG, WebP or GIF picture, or its file can't be read.
    Unreadable,
    /// It couldn't be written under the data directory.
    NotKept,
}

impl fmt::Display for PictureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PictureError::TooLarge => "the picture is too large",
            PictureError::Unreadable => "the file is no picture nori reads",
            PictureError::NotKept => "the picture could not be saved",
        })
    }
}

impl std::error::Error for PictureError {}

/// Picture file `bytes` as a profile's circle keeps it: center-cropped square, [`SIDE`] px, a PNG.
pub fn square_picture(bytes: &[u8]) -> Result<Vec<u8>, PictureError> {
    square_png(bytes, SIDE)
}

/// The square PNG shown in the playlist editor and sent to the server.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_picture(bytes: Vec<u8>) -> Result<Vec<u8>, PictureError> {
    square_png(&bytes, 1024)
}

fn square_png(bytes: &[u8], side: usize) -> Result<Vec<u8>, PictureError> {
    if bytes.len() > MOST_BYTES {
        return Err(PictureError::TooLarge);
    }
    let px = Decoder::new().decode(bytes, side, side, Alpha::Straight).map_err(|e| match e {
        DecodeError::TooLarge => PictureError::TooLarge,
        _ => PictureError::Unreadable,
    })?;
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, side as u32, side as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().and_then(|mut w| w.write_image_data(&px)).map_err(|_| PictureError::NotKept)?;
    Ok(png)
}

/// Picture file `bytes` made square ([`square_picture`]) and kept under `data_dir` for profile `id`: the
/// name it is kept under, for the profile to show (`profile_with_picture`).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_picture_kept(data_dir: String, id: String, bytes: Vec<u8>) -> Result<String, PictureError> {
    let png = square_picture(&bytes)?;
    let name = picture_name(&id);
    keep_picture_file(Path::new(&data_dir), &name, &png).map_err(|_| PictureError::NotKept)?;
    Ok(name)
}

/// How far a client reads a picked file: one byte past the largest taken, so a larger file is refused as too
/// large without being read whole.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn picture_read_most() -> u32 {
    MOST_BYTES as u32 + 1
}

/// [`profile_picture_kept`] of the file at `from`, read no further than [`picture_read_most`].
pub fn profile_picture_file_kept(data_dir: &Path, id: &str, from: &Path) -> Result<String, PictureError> {
    profile_picture_kept(data_dir.to_string_lossy().into(), id.into(), picked_file(from)?)
}

pub fn picked_file(from: &Path) -> Result<Vec<u8>, PictureError> {
    let mut bytes = Vec::new();
    std::fs::File::open(from).and_then(|f| f.take(picture_read_most().into()).read_to_end(&mut bytes)).map_err(|_| PictureError::Unreadable)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{header, Format};

    /// An 8 x 8 grey JPEG, as Pillow writes it.
    const GREY_JPEG: [u8; 159] = [
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01,
        0x00, 0x01, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x10, 0x0B, 0x0C, 0x0E, 0x0C, 0x0A, 0x10,
        0x0E, 0x0D, 0x0E, 0x12, 0x11, 0x10, 0x13, 0x18, 0x28, 0x1A, 0x18, 0x16, 0x16, 0x18, 0x31, 0x23,
        0x25, 0x1D, 0x28, 0x3A, 0x33, 0x3D, 0x3C, 0x39, 0x33, 0x38, 0x37, 0x40, 0x48, 0x5C, 0x4E, 0x40,
        0x44, 0x57, 0x45, 0x37, 0x38, 0x50, 0x6D, 0x51, 0x57, 0x5F, 0x62, 0x67, 0x68, 0x67, 0x3E, 0x4D,
        0x71, 0x79, 0x70, 0x64, 0x78, 0x5C, 0x65, 0x67, 0x63, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x08,
        0x00, 0x08, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xC4, 0x00, 0x14, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xC4, 0x00, 0x14,
        0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0x3F, 0xFF, 0xD9,
    ];

    /// A JPEG stating more pixels than are decoded is too large, not unreadable.
    #[test]
    fn a_jpeg_too_large_says_so() {
        assert_eq!(square_picture(&GREY_JPEG).map(|png| !png.is_empty()), Ok(true));
        let mut huge = GREY_JPEG.to_vec();
        let sof = huge.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        huge[sof + 5..sof + 9].copy_from_slice(&[0x4E, 0x20, 0x4E, 0x20]);
        assert_eq!(square_picture(&huge), Err(PictureError::TooLarge), "20000 x 20000");
    }

    /// A `width` x `height` PNG: blue in the middle square, red at the sides it has beyond it.
    fn framed(width: u32, height: u32) -> Vec<u8> {
        let side = width.min(height);
        let (x0, y0) = ((width - side) / 2, (height - side) / 2);
        let mut px = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let inside = (x0..x0 + side).contains(&x) && (y0..y0 + side).contains(&y);
                px.extend_from_slice(if inside { &[0, 0, 255, 255] } else { &[255, 0, 0, 255] });
            }
        }
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, width, height);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&px).unwrap();
        out
    }

    /// A wide or tall picture, large or small, is kept as its middle square at 256 px: none of what is
    /// beyond it shows.
    #[test]
    fn a_picture_is_kept_as_its_middle_square() {
        for (w, h) in [(600, 300), (120, 500), (64, 64)] {
            let png = square_picture(&framed(w, h)).unwrap();
            let head = header(&png).unwrap();
            assert_eq!((head.format, head.width, head.height), (Format::Png, SIDE, SIDE), "{w}x{h}");
            let px = Decoder::new().decode(&png, SIDE, SIDE, Alpha::Straight).unwrap();
            // Scaled up, an edge's pixels blend a little of the next one beyond it.
            assert!(px.chunks(4).all(|p| p[0] < p[2] / 2), "{w}x{h}: only the middle");
        }
    }

    #[test]
    fn playlist_art_keeps_the_center_at_cover_size() {
        let png = playlist_picture(framed(300, 600)).unwrap();
        let head = header(&png).unwrap();
        assert_eq!((head.format, head.width, head.height), (Format::Png, 1024, 1024));
        let px = Decoder::new().decode(&png, 32, 32, Alpha::Straight).unwrap();
        assert!(px.as_chunks::<4>().0.iter().all(|p| p[2] > p[0]));
    }

    /// A file over the cap, or one that is no picture, is refused.
    #[test]
    fn a_large_or_unreadable_file_is_refused() {
        let mut large = framed(8, 8);
        large.resize(MOST_BYTES + 1, 0);
        assert_eq!(square_picture(&large), Err(PictureError::TooLarge));
        assert_eq!(square_picture(b"plain text, no picture"), Err(PictureError::Unreadable));
        assert_eq!(square_picture(&framed(8, 8)[..40]), Err(PictureError::Unreadable), "cut short");
    }

    /// A picked file is kept under the data directory by its profile; a missing file is unreadable, one
    /// too large is refused unread past its cap.
    #[test]
    fn a_picked_file_is_kept_for_its_profile() {
        let dir = nori_testdir::TempDir::new("covers-picture");
        let from = dir.path().join("picked.png");
        std::fs::write(&from, framed(300, 200)).unwrap();
        let name = profile_picture_file_kept(dir.path(), "p1", &from).unwrap();
        assert!(name.starts_with("p1-"));
        let kept = std::fs::read(nori_core::pictures::picture_path(dir.path(), &name).unwrap()).unwrap();
        assert_eq!(header(&kept).map(|h| (h.width, h.height)), Ok((SIDE, SIDE)));
        assert_eq!(profile_picture_file_kept(dir.path(), "p1", &dir.path().join("gone.png")), Err(PictureError::Unreadable));
        std::fs::write(&from, vec![0u8; MOST_BYTES + 10]).unwrap();
        assert_eq!(profile_picture_file_kept(dir.path(), "p1", &from), Err(PictureError::TooLarge));
    }
}
