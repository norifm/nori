//! Vocal measurements used by AutoMix and by lyrics timing.

/// The model distinguishes no letter, a space before a word, a to z and the apostrophe.
pub const LETTERS: &str = "_ abcdefghijklmnopqrstuvwxyz'";
pub const KINDS: usize = 29;
/// Frames of letters in a second of song.
pub const RATE: f64 = 2. * EVENTS;
/// Frames of events in a second.
pub const EVENTS: f64 = 22050. / 512.;

/// What is heard of a whole song.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Sung {
    /// At [`RATE`], how likely each of [`LETTERS`] is, as logarithms.
    pub letters: Vec<[f32; KINDS]>,
    /// At half that rate, logits for someone singing and for a syllable that starts.
    pub events: Vec<[f32; 2]>,
    /// One in eight channels before the long-context blocks, at the event rate.
    /// Used to compare performances of the same words within this song.
    pub acoustic: Vec<[i8; 24]>,
    /// Two successive frames of the final letter encoder pooled at a quarter of [`RATE`].
    /// The word aligner uses these to distinguish nearby attacks with similar letters.
    pub word_features: Vec<[i8; 192]>,
}

/// Each curve frame spans this many analysis frames, about 58 ms.
pub const CURVE_EVERY: usize = 5;
/// A curve stored with another version is measured again.
const CURVE_VERSION: u8 = 4;
/// Byte count of the version, frame rate and time of frame 0.
const HEADER: usize = 9;
/// A curve frame's movement `m` is stored as `ln(1 + m) * LEVEL_SCALE`, clamped to a byte.
const LEVEL_SCALE: f32 = 40.0;
/// Loudness is stored as `(dBFS + LOUD_FLOOR_DB) * LOUD_STEPS_PER_DB`, clamped to a byte.
const LOUD_FLOOR_DB: f32 = 120.0;
const LOUD_STEPS_PER_DB: f32 = 2.0;

/// Vocal activity and loudness, one byte each per frame. Frame `k` is at `t0 + k / fps` seconds.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VocalCurve {
    pub fps: f32,
    pub t0: f32,
    /// How far the voice moved.
    pub level: Vec<u8>,
    /// The voice band's loudness at the same frames, two steps per dB.
    pub loudness: Vec<u8>,
}

impl VocalCurve {
    /// From the raw curve and loudness (dBFS) of an analysis at `fps` frames a second, frame 0 at `t0`.
    pub fn from_raw(raw: &[f32], loudness: &[f32], fps: f64, t0: f64) -> Self {
        let e = CURVE_EVERY as f64;
        VocalCurve {
            fps: (fps / e) as f32,
            t0: (t0 + (e - 1.0) / 2.0 / fps) as f32,
            level: raw.iter().map(|m| ((1.0 + m.max(0.0)).ln() * LEVEL_SCALE).round().clamp(0.0, 255.0) as u8).collect(),
            loudness: loudness.iter().map(|db| ((db + LOUD_FLOOR_DB) * LOUD_STEPS_PER_DB).round().clamp(0.0, 255.0) as u8).collect(),
        }
    }

    /// Seconds covered.
    pub fn seconds(&self) -> f64 {
        if self.fps > 0.0 {
            self.level.len() as f64 / self.fps as f64
        } else {
            0.0
        }
    }

    /// Store the version, fps and t0 (little-endian f32), levels and loudness.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER + self.level.len() + self.loudness.len());
        out.push(CURVE_VERSION);
        out.extend_from_slice(&self.fps.to_le_bytes());
        out.extend_from_slice(&self.t0.to_le_bytes());
        out.extend_from_slice(&self.level);
        out.extend_from_slice(&self.loudness);
        out
    }

    /// None for another version or a malformed blob.
    pub fn decode(b: &[u8]) -> Option<Self> {
        let (fps, t0) = Self::header(b)?;
        let (level, loudness) = b[HEADER..].split_at((b.len() - HEADER) / 2);
        Some(VocalCurve { fps, t0, level: level.to_vec(), loudness: loudness.to_vec() })
    }

    /// Whether [`VocalCurve::decode`] reads `b`, without copying it.
    pub fn reads(b: &[u8]) -> bool {
        Self::header(b).is_some()
    }

    /// The frame rate and start of a curve this version reads.
    fn header(b: &[u8]) -> Option<(f32, f32)> {
        if b.len() < HEADER || b[0] != CURVE_VERSION || !(b.len() - HEADER).is_multiple_of(2) {
            return None;
        }
        let fps = f32::from_le_bytes(b[1..5].try_into().ok()?);
        let t0 = f32::from_le_bytes(b[5..9].try_into().ok()?);
        (fps.is_finite() && fps > 0.0 && t0.is_finite()).then_some((fps, t0))
    }
}
