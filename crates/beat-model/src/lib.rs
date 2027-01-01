//! The weights of Nori's AutoMix and lyrics models. Keep each file behind a function so rustc can leave the bytes
//! out of the crate metadata and the linker can drop models the client never reads.
#![no_std]

/// The beats, bars, parts and singing at a song's ends.
#[inline(never)]
pub fn ends() -> &'static [u8; 7_596_618] {
    include_bytes!("../tracker.weights")
}

/// The singer told from the band.
#[inline(never)]
pub fn solo() -> &'static [u8] {
    include_bytes!("../solo.weights")
}

/// The letters sung in a song, for its lyrics.
#[inline(never)]
pub fn letters() -> &'static [u8; 2_468_071] {
    include_bytes!("../letters.weights")
}

/// Word onsets inferred from the letter encoder and the supplied text.
#[inline(never)]
pub fn word_starts() -> &'static [u8; 178_976] {
    include_bytes!("../word-starts.weights")
}

/// Additional syllable boundaries inside an accepted word.
#[inline(never)]
pub fn syllable_cuts() -> &'static [u8; 49_408] {
    include_bytes!("../syllable-cuts.weights")
}

/// The singing that continues past a short word ending.
#[inline(never)]
pub fn word_releases() -> &'static [u8; 9_632] {
    include_bytes!("../word-releases.weights")
}

/// Pronunciations and the network that scores syllable starts.
#[inline(never)]
pub fn syllables() -> &'static [u8; 60_538] {
    include_bytes!("../syllables.weights")
}
