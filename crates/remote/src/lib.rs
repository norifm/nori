//! Remote control. One account's devices control each other through one protocol (wire.rs):
//! octo-fiesta's relay hub with its room for the account, or straight over the LAN through a device's
//! door (lan.rs). What a controlled device admits is device.rs. No I/O but the door's sockets.
//! Without `std`, the frames, what a device admits and the LAN's proof only.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

use alloc::{format, string::{String, ToString}, vec::Vec};

#[cfg(feature = "std")]
pub mod clock;
pub mod device;
pub mod lan;
pub mod wire;

fn encode(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(v: &str) -> Option<String> {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(v.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A new random id (a device's, kept by the app).
#[cfg(feature = "std")]
pub fn new_id() -> String {
    use sha2::{Digest, Sha256};
    let t = nori_time::since_epoch().as_nanos();
    let here = &t as *const u128 as usize;
    let h = Sha256::digest(format!("{t}:{}:{here}", std::process::id()));
    h[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// A QR code's modules, row by row.
#[cfg(feature = "std")]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct QrCode {
    /// Modules per side.
    pub size: u32,
    pub dark: Vec<bool>,
}

/// `text` as a QR code (medium error correction); None when it is too long for one.
#[cfg(feature = "std")]
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn qr_code(text: String) -> Option<QrCode> {
    let code = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M).ok()?;
    let dark = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
    Some(QrCode { size: code.width() as u32, dark })
}

/// The text of the first QR code found in a greyscale picture `width` × `height`, its rows `stride` bytes
/// apart (a camera frame's luma plane); None when there is none, or it cannot be read.
#[cfg(feature = "std")]
pub fn qr_read(luma: &[u8], width: usize, height: usize, stride: usize) -> Option<String> {
    if width == 0 || height == 0 || stride < width || luma.len() < stride * (height - 1) + width {
        return None;
    }
    let mut picture = rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| luma[y * stride + x]);
    picture.detect_grids().into_iter().find_map(|grid| grid.decode().ok().map(|(_, text)| text))
}

/// Where `state`'s position is now, `elapsed_ms` after it was received, within the current song.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn position_now(state: &wire::DeviceState, elapsed_ms: i64) -> i64 {
    let duration = state.entries.iter().find(|e| Some(e.index) == state.index).map_or(0, |e| e.duration);
    run_on(state.position_ms, elapsed_ms as f64, pace(state), duration)
}

/// Where a song is `elapsed_ms` after it was at `position_ms`, at `pace`, within its length (`duration_s`; 0 unknown).
pub fn run_on(position_ms: i64, elapsed_ms: f64, pace: f64, duration_s: u32) -> i64 {
    let end = if duration_s > 0 { duration_s as i64 * 1000 } else { i64::MAX };
    (position_ms + (elapsed_ms.max(0.0) * pace) as i64).clamp(0, end)
}

/// How fast the audible playhead moves; held while paused or waiting for audio.
pub fn pace(state: &wire::DeviceState) -> f64 {
    if state.playing && !state.buffering { rate(state) } else { 0.0 }
}

/// How fast `state`'s place moves while it plays, song ms per real ms.
pub fn rate(state: &wire::DeviceState) -> f64 {
    state.rate.filter(|r| r.is_finite() && *r > 0.0).map_or(1.0, f64::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire::{DeviceState, Entry};

    #[test]
    fn ids_differ() {
        assert_ne!(new_id(), new_id());
    }

    #[test]
    fn pairing_code_fits_a_qr_code() {
        let code = lan::PairCode { invite: "ab".repeat(32), id: "d3sk".into(), name: "Ann's Mac".into(), doors: vec!["192.168.0.105:41234".parse().unwrap()] };
        let q = qr_code(lan::pairing_link(&code)).unwrap();
        assert_eq!(q.dark.len(), (q.size * q.size) as usize);
        // The three finder patterns' corners are dark.
        let at = |x: u32, y: u32| q.dark[(y * q.size + x) as usize];
        assert!(at(0, 0) && at(q.size - 1, 0) && at(0, q.size - 1));
    }

    #[test]
    fn a_pairing_code_is_read_back_from_a_camera_frame() {
        let link = lan::pairing_link(&lan::PairCode { invite: "ab".repeat(32), id: "d3sk".into(), name: "Ann's Mac".into(), doors: ["192.168.196.241:41234", "192.168.0.105:41234", "192.168.64.1:41234"].map(|d| d.parse().unwrap()).into() });
        let q = qr_code(link.clone()).unwrap();
        // Drawn 4 px a module, off-centre with a quiet zone, on grey paper in a frame whose rows are padded.
        let (width, height, stride, scale, at) = (320, 240, 336, 4, (40, 20));
        let mut luma = vec![170u8; stride * height];
        for y in 0..q.size as usize * scale {
            for x in 0..q.size as usize * scale {
                if q.dark[(y / scale) * q.size as usize + x / scale] {
                    luma[(y + at.1) * stride + x + at.0] = 20;
                }
            }
        }
        assert_eq!(qr_read(&luma, width, height, stride), Some(link));
        assert_eq!(qr_read(&vec![170u8; stride * height], width, height, stride), None, "no code");
        assert_eq!(qr_read(&luma[..stride * 10], width, height, stride), None, "a frame cut short");
    }

    #[test]
    fn position_runs_on_while_playing() {
        let entries = vec![Entry { index: 4, duration: 10, ..Default::default() }];
        let st = DeviceState { playing: true, position_ms: 2_000, index: Some(4), entries, ..Default::default() };
        assert_eq!(position_now(&st, 1_500), 3_500);
        assert_eq!(position_now(&st, 60_000), 10_000, "not past the song's end");
        assert_eq!(position_now(&DeviceState { rate: Some(1.25), ..st.clone() }, 2_000), 4_500, "at the device's speed");
        assert_eq!(position_now(&DeviceState { buffering: true, ..st.clone() }, 1_500), 2_000, "waiting for audio");
        assert_eq!(position_now(&DeviceState { playing: false, ..st.clone() }, 1_500), 2_000);
        let unknown = vec![Entry { index: 4, duration: 0, ..Default::default() }];
        assert_eq!(position_now(&DeviceState { entries: unknown, ..st }, 1_500), 3_500, "a song of unknown length runs on");
    }

    #[test]
    fn a_song_runs_on_within_its_length() {
        // (position, elapsed, pace, duration s) -> position
        for (position, elapsed, pace, duration, want) in [
            (2_000, 1_500.0, 1.0, 0, 3_500),
            (2_000, 60_000.0, 1.0, 10, 10_000),
            (-500, 100.0, 1.0, 10, 0),
            (2_000, -1_000.0, 1.0, 10, 2_000),
            (2_000, 1_500.0, 0.0, 10, 2_000),
        ] {
            assert_eq!(run_on(position, elapsed, pace, duration), want, "{position} + {elapsed} at {pace}, {duration} s");
        }
    }
}
