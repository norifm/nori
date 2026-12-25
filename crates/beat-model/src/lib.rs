//! The weights of the AutoMix models, in a crate of their own: rustc copies them into the library and the metadata of the
//! crate that includes them, so in nori-player every edit of the player stored them again in the compiler
//! cache and in each `target/`. Statics, since a const is also copied into each crate that names it, and one that is
//! not read is left out of the program.
#![no_std]

/// The beats, bars, parts and singing at a song's ends.
pub static ENDS: [u8; 9_593_264] = *include_bytes!("../tracker.weights");
/// The singer told from the band.
pub static SOLO: [u8; 5_268_608] = *include_bytes!("../solo.weights");
/// The letters sung in a song, for its lyrics.
pub static LETTERS: [u8; 3_217_536] = *include_bytes!("../letters.weights");
