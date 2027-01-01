//! The weights of the AutoMix models, in a crate of their own: rustc copies them into the library and the metadata of the
//! crate that includes them, so in nori-player every edit of the player stored them again in the compiler
//! cache and in each `target/`. Statics, since a const is also copied into each crate that names it, and one that is
//! not read is left out of the program.
#![no_std]

/// The beats, bars, parts and singing at a song's ends.
pub static ENDS: [u8; 7_596_618] = *include_bytes!("../tracker.weights");
/// The singer told from the band.
pub static SOLO: &[u8] = include_bytes!("../solo.weights");
/// The letters sung in a song, for its lyrics.
pub static LETTERS: [u8; 2_468_071] = *include_bytes!("../letters.weights");
/// Word onsets inferred from the letter encoder and the supplied text.
pub static WORD_STARTS: [u8; 178_976] = *include_bytes!("../word-starts.weights");
/// Additional syllable boundaries inside an accepted word.
pub static SYLLABLE_CUTS: [u8; 49_408] = *include_bytes!("../syllable-cuts.weights");
/// The singing that continues past a short word ending.
pub static WORD_RELEASES: [u8; 9_632] = *include_bytes!("../word-releases.weights");
