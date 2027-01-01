//! What the letter model (`neural`) hears of a song, for lyrics to find the time of each word (nori-lyrics place.rs).

/// What is told apart: no letter, the space before a word, a to z and the apostrophe.
pub const LETTERS: &str = "_ abcdefghijklmnopqrstuvwxyz'";
pub const KINDS: usize = 29;
/// Frames of letters in a second of song.
pub const RATE: f64 = 2. * EVENTS;
/// Frames of events in a second.
pub(crate) const EVENTS: f64 = 22050. / 512.;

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
